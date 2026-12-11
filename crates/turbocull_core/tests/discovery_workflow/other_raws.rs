//! RAW formats other than ARW and phone JPEGs (owner decision 2026-11-18): any RAW
//! extension is listed; previews come from TIFF IFDs or a head scan; missing or unreadable
//! metadata never stops a photo from loading.

use turbocull_core::discovery::{PhotoFormat, read_photo_metadata, try_read_photo_metadata};
use turbocull_core::preview::read_source_jpeg;

use super::*;

fn jpeg() -> Vec<u8> {
    vec![
        0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xc0, 0, 11, 8, 0, 2, 0, 3, 1, 1, 17, 0, 0xff,
        0xda, 0, 8, 1, 1, 0, 0, 63, 0, 0, 0xff, 0xd9,
    ]
}

fn resolve(provider: &MockProvider, name: &str) -> FileRef {
    let locator = RelativeLocator::new(vec![name.into()]).unwrap();
    provider
        .resolve_file(&provider.folder, &locator, &CancellationToken::default())
        .unwrap()
}

#[test]
fn every_common_raw_extension_is_a_raw_photo() {
    for name in [
        "a.NEF",
        "a.cr2",
        "a.CR3",
        "a.dng",
        "a.RAF",
        "a.orf",
        "a.RW2",
        "a.pef",
        "a.srw",
        "a.3FR",
        "a.iiq",
        "a.x3f.raw",
    ] {
        assert_eq!(
            PhotoFormat::of(name).map(|(format, _)| format),
            Some(PhotoFormat::Raw),
            "{name}"
        );
    }
    assert_eq!(PhotoFormat::of("a.CR3"), Some((PhotoFormat::Raw, 4)));
    for name in ["a.txt", "a.xmp", "a.tif", ".nef", "._a.NEF", "a.NEF.xmp"] {
        assert_eq!(PhotoFormat::of(name), None, "{name}");
    }
}

#[test]
fn a_raw_container_without_tiff_tags_shows_its_embedded_jpeg() {
    // A RAF-like head: a vendor header, then a complete JPEG and other data.
    let mut bytes = b"FUJIFILMCCD-RAW 0201FF383501".to_vec();
    bytes.resize(100, 0);
    bytes.extend(jpeg());
    bytes.extend([0x5a; 300]);
    let provider = MockProvider::new(vec![("photo.RAF", &bytes)]);
    let file = resolve(&provider, "photo.RAF");
    let cancellation = CancellationToken::default();
    let preview = extract_embedded_jpeg(&provider, &file, &cancellation).unwrap();
    assert_eq!((preview.width, preview.height), (3, 2));
    assert_eq!(preview.jpeg, jpeg());
    assert!(preview.source_srgb, "untagged previews are assumed sRGB");

    // No readable metadata: the lenient reader gives Unknown fields, so a name key.
    assert!(matches!(
        try_read_photo_metadata(&provider, &file, PhotoFormat::Raw, &cancellation),
        Err(DiscoveryError::Metadata(_))
    ));
    let metadata = read_photo_metadata(&provider, &file, PhotoFormat::Raw, &cancellation).unwrap();
    assert!(metadata.is_name_keyed());

    let empty = b"FUJIFILMCCD-RAW no preview here".to_vec();
    let provider = MockProvider::new(vec![("photo.RAF", &empty)]);
    let file = resolve(&provider, "photo.RAF");
    assert!(matches!(
        extract_embedded_jpeg(&provider, &file, &cancellation),
        Err(PreviewError::Unavailable)
    ));
}

#[test]
fn a_phone_jpeg_with_data_after_its_end_marker_loads() {
    let mut bytes = jpeg();
    bytes.extend(b"SEFHdepth-map-and-other-trailer-data");
    let provider = MockProvider::new(vec![("phone.jpg", &bytes)]);
    let file = resolve(&provider, "phone.jpg");
    let source = read_source_jpeg(
        &provider,
        &file,
        DecodeLimits::FIXED,
        &CancellationToken::default(),
    )
    .unwrap();
    assert_eq!(source.preview.jpeg, jpeg());
    assert_eq!((source.preview.width, source.preview.height), (3, 2));
    assert!(source.assumed_srgb);
    assert!(
        !source.bare,
        "the trailer is metadata that conversion would drop"
    );
}

#[test]
fn a_jpeg_over_the_fixed_size_loads_when_free_memory_is_unknown() {
    let fixed = DecodeLimits::FIXED.jpeg_bytes as usize;
    let mut at_bound = jpeg();
    at_bound.resize(fixed, 0);
    let mut over = at_bound.clone();
    over.push(0);
    let provider = MockProvider::new(vec![("at.jpg", &at_bound), ("over.jpg", &over)]);
    let cancellation = CancellationToken::default();
    let at = resolve(&provider, "at.jpg");
    let over = resolve(&provider, "over.jpg");
    assert!(read_source_jpeg(&provider, &at, DecodeLimits::FIXED, &cancellation).is_ok());
    assert!(matches!(
        read_source_jpeg(&provider, &over, DecodeLimits::FIXED, &cancellation),
        Err(PreviewError::TooLarge)
    ));
    let lifted = read_source_jpeg(
        &provider,
        &over,
        DecodeLimits::for_probe(None),
        &cancellation,
    )
    .unwrap();
    assert_eq!(
        lifted.preview.jpeg,
        jpeg(),
        "the trailer is cut at the end marker"
    );
    let mut small = DecodeLimits::MEMORY;
    small.jpeg_pixels = 5;
    assert!(matches!(
        read_source_jpeg(&provider, &at, small, &cancellation),
        Err(PreviewError::TooLarge)
    ));
    small.jpeg_pixels = 6;
    assert!(read_source_jpeg(&provider, &at, small, &cancellation).is_ok());
}

#[test]
fn a_large_tagged_raw_preview_loads_when_free_memory_is_unknown() {
    let size = DecodeLimits::FIXED.jpeg_bytes as usize + 1;
    let offset = size as u32;
    let mut raw = b"II\x2a\0\x08\0\0\0".to_vec();
    raw.extend(2u16.to_le_bytes());
    for (tag, value) in [(0x0201u16, offset), (0x0202, size as u32)] {
        raw.extend(tag.to_le_bytes());
        raw.extend(4u16.to_le_bytes());
        raw.extend(1u32.to_le_bytes());
        raw.extend(value.to_le_bytes());
    }
    raw.extend(0u32.to_le_bytes());
    raw.resize(size, 0);
    raw.extend(jpeg());
    raw.resize(size * 2, 0);
    let mut provider = MockProvider::new(vec![("photo.ARW", &raw)]);
    provider.capabilities.range_read = true;
    let file = resolve(&provider, "photo.ARW");
    let cancellation = CancellationToken::default();
    assert!(matches!(
        turbocull_core::preview::extract_embedded_jpeg(
            &provider,
            &file,
            DecodeLimits::FIXED,
            &cancellation,
        ),
        Err(PreviewError::TooLarge)
    ));
    let preview = turbocull_core::preview::extract_embedded_jpeg(
        &provider,
        &file,
        DecodeLimits::for_probe(None),
        &cancellation,
    )
    .unwrap();
    assert_eq!(preview.jpeg, jpeg());
}
