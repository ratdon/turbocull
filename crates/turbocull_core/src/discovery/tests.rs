use super::*;

type Entry = (u16, u16, u32, Vec<u8>);

fn write_ifd(entries: &[Entry], data_base: usize, data: &mut Vec<u8>, out: &mut Vec<u8>) {
    out.extend((entries.len() as u16).to_le_bytes());
    for (tag, format, count, value) in entries {
        out.extend(tag.to_le_bytes());
        out.extend(format.to_le_bytes());
        out.extend(count.to_le_bytes());
        if value.len() <= 4 {
            let mut inline = value.clone();
            inline.resize(4, 0);
            out.extend(inline);
        } else {
            out.extend(((data_base + data.len()) as u32).to_le_bytes());
            data.extend(value);
            if data.len() % 2 == 1 {
                data.push(0);
            }
        }
    }
    out.extend(0u32.to_le_bytes());
}

fn ascii(tag: u16, text: &str) -> Entry {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    (tag, 2, bytes.len() as u32, bytes)
}

fn rational(tag: u16, num: u32, denom: u32) -> Entry {
    (tag, 5, 1, [num.to_le_bytes(), denom.to_le_bytes()].concat())
}

fn tiff(exif: Vec<Entry>) -> Vec<u8> {
    let root_len = 2 + 12 * 2 + 4;
    let exif_start = 8 + root_len;
    let data_base = exif_start + 2 + 12 * exif.len() + 4;
    let root = [
        ascii(0x0110, "ILCE-1"),
        (0x8769, 4, 1, (exif_start as u32).to_le_bytes().to_vec()),
    ];
    let (mut root_data, mut exif_data) = (Vec::new(), Vec::new());
    let mut root_ifd = Vec::new();
    // The model is the only out-of-line root value; it goes first in the data area.
    write_ifd(&root, data_base, &mut root_data, &mut root_ifd);
    let mut exif_ifd = Vec::new();
    write_ifd(
        &exif,
        data_base + root_data.len(),
        &mut exif_data,
        &mut exif_ifd,
    );
    let mut bytes = b"II\x2a\0\x08\0\0\0".to_vec();
    bytes.extend(root_ifd);
    bytes.extend(exif_ifd);
    bytes.extend(root_data);
    bytes.extend(exif_data);
    bytes
}

fn capture() -> Entry {
    ascii(0x9003, "2026:09:30 10:00:00")
}

#[test]
fn exposure_fields_parse_without_affecting_identity() {
    let metadata = read_tiff_metadata(
        &tiff(vec![
            rational(0x829a, 1, 250),
            rational(0x829d, 28, 10),
            (0x8827, 3, 1, 400u16.to_le_bytes().to_vec()),
            capture(),
            rational(0x920a, 240, 10),
        ])[..],
    )
    .unwrap();
    assert_eq!(metadata.model.as_deref(), Some("ILCE-1"));
    assert_eq!(
        metadata.capture_time.as_deref(),
        Some("2026:09:30 10:00:00")
    );
    assert_eq!(
        metadata.exposure.summary().as_deref(),
        Some("ISO 400 · f/2.8 · 1/250 s · 24 mm")
    );
    let bare = read_tiff_metadata(&tiff(vec![capture()])[..]).unwrap();
    assert_eq!(bare.exposure, Exposure::default());
    let locator = RelativeLocator::new(vec!["A.ARW".into()]).unwrap();
    assert_eq!(
        metadata_hash(&locator, &metadata),
        metadata_hash(&locator, &bare)
    );
}

#[test]
fn malformed_exposure_fields_are_unknown_not_errors() {
    let metadata = read_tiff_metadata(
        &tiff(vec![
            rational(0x829a, 1, 0),
            (0x829d, 3, 1, 8u16.to_le_bytes().to_vec()),
            (0x8827, 3, 1, 65_535u16.to_le_bytes().to_vec()),
            (0x8832, 4, 1, 102_400u32.to_le_bytes().to_vec()),
            capture(),
            rational(0x920a, 0, 10),
        ])[..],
    )
    .unwrap();
    assert_eq!(
        metadata.capture_time.as_deref(),
        Some("2026:09:30 10:00:00")
    );
    assert_eq!(
        metadata.exposure,
        Exposure {
            iso: Some(102_400),
            ..Exposure::default()
        }
    );
    let long =
        read_tiff_metadata(&tiff(vec![rational(0x829a, 100_000, 1), capture()])[..]).unwrap();
    assert_eq!(long.exposure.exposure_time, None);
}

#[test]
fn jpeg_exif_is_read_from_header_segments_even_when_the_head_is_truncated() {
    let header = |exif: Option<Vec<u8>>| {
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0];
        if let Some(tiff) = exif {
            bytes.extend([0xff, 0xe1]);
            bytes.extend(((tiff.len() + 8) as u16).to_be_bytes());
            bytes.extend(b"Exif\0\0");
            bytes.extend(tiff);
        }
        // SOS, then entropy data cut off by the 512 KiB head without an EOI.
        bytes.extend([0xff, 0xda, 0, 2]);
        bytes.resize(MAX_METADATA_BYTES, 0x5a);
        bytes
    };
    assert_eq!(
        parse_jpeg_metadata(header(None)).unwrap(),
        CameraMetadata::default()
    );
    let metadata = parse_jpeg_metadata(header(Some(tiff(vec![capture()])))).unwrap();
    assert_eq!(metadata.model.as_deref(), Some("ILCE-1"));
    assert_eq!(
        metadata.capture_time.as_deref(),
        Some("2026:09:30 10:00:00")
    );
    assert!(parse_jpeg_metadata(b"not a jpeg".to_vec()).is_err());
}

#[test]
fn an_empty_or_non_text_tag_is_unknown_and_the_rest_still_reads() {
    let metadata = read_tiff_metadata(
        &tiff(vec![
            capture(),
            ascii(0x9011, ""),
            (0xa431, 3, 1, 7u16.to_le_bytes().to_vec()),
        ])[..],
    )
    .unwrap();
    assert_eq!(
        metadata.capture_time.as_deref(),
        Some("2026:09:30 10:00:00")
    );
    assert_eq!(metadata.capture_offset, None);
    assert_eq!(metadata.camera_serial, None);
    assert!(!metadata.is_name_keyed());
}

#[test]
fn primary_formats_are_raw_jpeg_and_heif_by_extension_only() {
    assert_eq!(PhotoFormat::of("A.ARW"), Some((PhotoFormat::Raw, 4)));
    assert_eq!(PhotoFormat::of("a.arw"), Some((PhotoFormat::Raw, 4)));
    assert_eq!(PhotoFormat::of("B.JPG"), Some((PhotoFormat::Jpeg, 4)));
    assert_eq!(PhotoFormat::of("c.Jpeg"), Some((PhotoFormat::Jpeg, 5)));
    assert_eq!(PhotoFormat::of("D.HIF"), Some((PhotoFormat::Heif, 4)));
    assert_eq!(PhotoFormat::of("e.heic"), Some((PhotoFormat::Heif, 5)));
    assert_eq!(PhotoFormat::of("F.Heif"), Some((PhotoFormat::Heif, 5)));
    assert!(!PhotoFormat::Raw.is_rendered());
    assert!(PhotoFormat::Jpeg.is_rendered() && PhotoFormat::Heif.is_rendered());
    for name in [
        ".jpg",
        ".hif",
        "A.xmp",
        "A.ARW.xmp",
        "A.HIF.xmp",
        "._A.JPG",
        "._A.HIF",
        "A.tif",
        "A.avif",
        "Ä",
        "A.jpe",
    ] {
        assert_eq!(PhotoFormat::of(name), None, "{name}");
    }
}

#[test]
fn stored_exposure_values_round_trip_for_display() {
    let exposure = Exposure::from_stored(Some(100), Some(5.6), Some(1.0 / 8000.0), Some(70.0));
    assert_eq!(
        exposure.summary().as_deref(),
        Some("ISO 100 · f/5.6 · 1/8000 s · 70 mm")
    );
    let unknown = Exposure::from_stored(Some(0), Some(-1.0), Some(f64::NAN), Some(1e12));
    assert_eq!(unknown, Exposure::default());
    assert_eq!(unknown.summary(), None);
    assert_eq!(
        Exposure::from_stored(None, None, Some(30.0), None).shutter_text(),
        Some("30".into())
    );
}
