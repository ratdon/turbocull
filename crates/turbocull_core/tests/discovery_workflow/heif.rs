use super::*;

use turbocull_core::discovery::{PhotoFormat, read_heif_metadata, read_photo_metadata};

/// A big-endian TIFF with the camera model in IFD0 and the capture time in the EXIF IFD.
fn tiff() -> Vec<u8> {
    let mut bytes = b"MM\0\x2a\0\0\0\x08".to_vec();
    let entry = |tag: u16, kind: u16, count: u32, value: u32| {
        [
            &tag.to_be_bytes()[..],
            &kind.to_be_bytes(),
            &count.to_be_bytes(),
            &value.to_be_bytes(),
        ]
        .concat()
    };
    bytes.extend(2u16.to_be_bytes());
    bytes.extend(entry(0x0110, 2, 7, 56));
    bytes.extend(entry(0x8769, 4, 1, 38));
    bytes.extend(0u32.to_be_bytes());
    bytes.extend(1u16.to_be_bytes());
    bytes.extend(entry(0x9003, 2, 20, 64));
    bytes.extend(0u32.to_be_bytes());
    bytes.extend(b"ILCE-1\0\0");
    bytes.extend(b"2026:10:21 09:00:00\0");
    bytes
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&((body.len() + 8) as u32).to_be_bytes()[..], kind, body].concat()
}

fn full_box(kind: &[u8; 4], version: u8, body: &[u8]) -> Vec<u8> {
    boxed(kind, &[&[version, 0, 0, 0][..], body].concat())
}

fn infe(id: u16, item_type: &[u8; 4]) -> Vec<u8> {
    full_box(
        b"infe",
        2,
        &[&id.to_be_bytes()[..], &[0, 0], item_type].concat(),
    )
}

struct Layout {
    exif: Option<Vec<u8>>,
    /// Zero bytes between the `meta` box and the `mdat` box holding the EXIF item.
    gap: usize,
    brand: [u8; 4],
    method: u16,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            exif: Some([&6u32.to_be_bytes()[..], b"Exif\0\0", &tiff()].concat()),
            gap: 0,
            brand: *b"heic",
            method: 0,
        }
    }
}

/// `ftyp`, `meta` (`hdlr`, `iinf`, `iloc` version 1), padding, then `mdat` with the EXIF item
/// first. The image item has no data: only its location entry matters here.
fn heif(layout: Layout) -> Vec<u8> {
    let ftyp = boxed(
        b"ftyp",
        &[&layout.brand[..], &[0; 4], &layout.brand].concat(),
    );
    let mut items = infe(1, b"hvc1");
    if layout.exif.is_some() {
        items.extend(infe(2, b"Exif"));
    }
    let count = 1 + u16::from(layout.exif.is_some());
    let iinf = full_box(b"iinf", 0, &[&count.to_be_bytes()[..], &items].concat());
    let iloc_len = 16 + count as usize * 16;
    let meta_len = 12 + boxed(b"hdlr", &[0; 24]).len() + iinf.len() + iloc_len;
    let exif = layout.exif.clone().unwrap_or_default();
    let exif_offset = (ftyp.len() + meta_len + layout.gap + 8) as u32;
    let location = |id: u16, method: u16, offset: u32, length: u32| {
        [
            &id.to_be_bytes()[..],
            &method.to_be_bytes(),
            &[0, 0],
            &1u16.to_be_bytes(),
            &offset.to_be_bytes(),
            &length.to_be_bytes(),
        ]
        .concat()
    };
    let mut entries = location(1, 0, exif_offset, 1);
    if layout.exif.is_some() {
        entries.extend(location(2, layout.method, exif_offset, exif.len() as u32));
    }
    let iloc = full_box(
        b"iloc",
        1,
        &[&[0x44, 0x00][..], &count.to_be_bytes(), &entries].concat(),
    );
    assert_eq!(iloc.len(), iloc_len);
    let meta = full_box(
        b"meta",
        0,
        &[full_box(b"hdlr", 0, &[0; 20]), iinf, iloc].concat(),
    );
    assert_eq!(meta.len(), meta_len);
    let mut bytes = [ftyp, meta].concat();
    bytes.resize(bytes.len() + layout.gap, 0);
    bytes.extend(boxed(b"mdat", &exif));
    bytes
}

fn read(bytes: &[u8], range_read: bool) -> Result<CameraMetadata, DiscoveryError> {
    let mut provider = MockProvider::new(vec![("A.HIF", bytes)]);
    provider.capabilities.range_read = range_read;
    let locator = RelativeLocator::new(vec!["A.HIF".into()]).unwrap();
    let cancellation = CancellationToken::default();
    let file = provider
        .resolve_file(&provider.folder, &locator, &cancellation)
        .unwrap();
    read_heif_metadata(&provider, &file, &cancellation)
}

#[test]
fn heif_exif_item_is_found_in_the_head_or_far_after_it() {
    for gap in [0, 3 * 1024 * 1024] {
        for range_read in [false, true] {
            let metadata = read(
                &heif(Layout {
                    gap,
                    ..Layout::default()
                }),
                range_read,
            )
            .unwrap();
            assert_eq!(metadata.model.as_deref(), Some("ILCE-1"), "{gap}");
            assert_eq!(
                metadata.capture_time.as_deref(),
                Some("2026:10:21 09:00:00")
            );
        }
    }
    let provider = MockProvider::new(vec![("B.heic", &heif(Layout::default())[..])]);
    let locator = RelativeLocator::new(vec!["B.heic".into()]).unwrap();
    let cancellation = CancellationToken::default();
    let file = provider
        .resolve_file(&provider.folder, &locator, &cancellation)
        .unwrap();
    let (format, _) = PhotoFormat::of("B.heic").unwrap();
    let metadata = read_photo_metadata(&provider, &file, format, &cancellation).unwrap();
    assert!(metadata_hash(&locator, &metadata).is_some());
}

#[test]
fn heif_without_exif_is_unknown_and_malformed_containers_are_errors() {
    let bare = read(
        &heif(Layout {
            exif: None,
            ..Layout::default()
        }),
        false,
    )
    .unwrap();
    assert_eq!(bare, CameraMetadata::default());
    let invalid = |bytes: &[u8]| {
        matches!(
            read(bytes, false),
            Err(DiscoveryError::Metadata(MetadataError::InvalidContainer(_)))
        )
    };
    assert!(invalid(&heif(Layout {
        brand: *b"isom",
        ..Layout::default()
    })));
    // Construction method 1 (data inside the meta box) is refused, not guessed.
    assert!(invalid(&heif(Layout {
        method: 1,
        ..Layout::default()
    })));
    assert!(invalid(b"not a heif file"));
    let mut cut = heif(Layout::default());
    cut.truncate(cut.len() - 10);
    assert!(invalid(&cut));
    // An EXIF item whose TIFF offset points past its end.
    let mut payload = Layout::default().exif.unwrap();
    payload[..4].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(invalid(&heif(Layout {
        exif: Some(payload),
        ..Layout::default()
    })));
}

#[test]
fn heif_metadata_is_bounded() {
    // A meta box that does not end within the 512 KiB head is not read further.
    let mut bytes = boxed(b"ftyp", b"heic\0\0\0\0mif1");
    bytes.extend(((1024 * 1024) as u32).to_be_bytes());
    bytes.extend(b"meta");
    bytes.resize(1024 * 1024 + 20, 0);
    assert!(matches!(
        read(&bytes, true),
        Err(DiscoveryError::Metadata(MetadataError::LimitExceeded))
    ));
    // An EXIF item larger than the metadata bound is refused before it is read.
    let large = [&6u32.to_be_bytes()[..], b"Exif\0\0", &vec![0; 600 * 1024]].concat();
    assert!(matches!(
        read(
            &heif(Layout {
                exif: Some(large),
                ..Layout::default()
            }),
            true
        ),
        Err(DiscoveryError::Metadata(MetadataError::LimitExceeded))
    ));
    let cancellation = CancellationToken::default();
    cancellation.cancel();
    let provider = MockProvider::new(vec![("A.HIF", &heif(Layout::default())[..])]);
    let file = provider
        .resolve_file(
            &provider.folder,
            &RelativeLocator::new(vec!["A.HIF".into()]).unwrap(),
            &CancellationToken::default(),
        )
        .unwrap();
    assert!(matches!(
        read_heif_metadata(&provider, &file, &cancellation),
        Err(DiscoveryError::Provider(ProviderError::Cancelled))
    ));
}
