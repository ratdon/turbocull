use super::*;

fn baseline_jpeg() -> Vec<u8> {
    vec![
        0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xc0, 0, 11, 8, 0, 2, 0, 3, 1, 1, 17, 0, 0xff,
        0xda, 0, 8, 1, 1, 0, 0, 63, 0, 0xff, 0x00, 0x12, 0xff, 0xd0, 0x34, 0xff, 0xd9,
    ]
}

#[test]
fn stream_end_walks_entropy_data_and_refuses_lossless_frames() {
    let jpeg = baseline_jpeg();
    assert_eq!(jpeg_stream_end(&jpeg), StreamEnd::Complete(jpeg.len()));
    let mut followed = jpeg.clone();
    followed.extend([0xff, 0xd8, 0xff]);
    assert_eq!(jpeg_stream_end(&followed), StreamEnd::Complete(jpeg.len()));
    assert_eq!(
        jpeg_stream_end(&jpeg[..jpeg.len() - 1]),
        StreamEnd::Incomplete
    );
    let mut lossless = jpeg.clone();
    lossless[12] = 14;
    assert_eq!(jpeg_stream_end(&lossless), StreamEnd::Invalid);
    assert_eq!(jpeg_stream_end(b"not a jpeg"), StreamEnd::Invalid);
}

/// A big-endian TIFF with a non-standard magic number, one IFD pointing to a SubIFD that
/// holds a JPEG-compressed strip.
fn tiff_with_subifd_strip(jpeg_offset: u32, jpeg_length: u32) -> Vec<u8> {
    let mut bytes = b"MM\0\x55\0\0\0\x08".to_vec();
    bytes.extend(1u16.to_be_bytes());
    bytes.extend(0x014au16.to_be_bytes());
    bytes.extend(4u16.to_be_bytes());
    bytes.extend(1u32.to_be_bytes());
    bytes.extend(26u32.to_be_bytes());
    bytes.extend(0u32.to_be_bytes());
    assert_eq!(bytes.len(), 26);
    bytes.extend(3u16.to_be_bytes());
    for (tag, kind, value) in [
        (0x0103u16, 3u16, 7u32 << 16),
        (0x0111, 4, jpeg_offset),
        (0x0117, 4, jpeg_length),
    ] {
        bytes.extend(tag.to_be_bytes());
        bytes.extend(kind.to_be_bytes());
        bytes.extend(1u32.to_be_bytes());
        bytes.extend(value.to_be_bytes());
    }
    bytes.extend(0u32.to_be_bytes());
    bytes
}

#[test]
fn the_ifd_walk_finds_jpeg_strips_in_subifds_of_any_tiff_magic() {
    let header = tiff_with_subifd_strip(200, 64);
    let found = tiff_preview_locators(&header, Some(1000), u64::MAX);
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].offset, found[0].length), (200, 64));
    assert!(tiff_preview_locators(&header, Some(100), u64::MAX).is_empty());
    assert_eq!(tiff_preview_locators(&header, Some(1000), 64).len(), 1);
    assert!(tiff_preview_locators(&header, Some(1000), 63).is_empty());
    let mut cyclic = header.clone();
    cyclic[22..26].copy_from_slice(&8u32.to_be_bytes());
    assert_eq!(
        tiff_preview_locators(&cyclic, Some(1000), u64::MAX).len(),
        1
    );
    assert!(tiff_preview_locators(b"FUJIFILMCCD-RAW", None, u64::MAX).is_empty());
}

#[test]
fn soi_search_needs_a_marker_after_the_start_of_image() {
    assert_eq!(next_soi(&[0, 0xff, 0xd8, 0xff, 0xe0], 0), Some(1));
    assert_eq!(next_soi(&[0xff, 0xd8, 0x00], 0), None);
    assert_eq!(next_soi(&[0xff, 0xd8, 0xff], 1), None);
}
