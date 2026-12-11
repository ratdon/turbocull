use super::*;

fn tiff_locator(offset: u32, length: u32) -> Vec<u8> {
    let mut bytes = b"II\x2a\0\x08\0\0\0".to_vec();
    bytes.extend(2u16.to_le_bytes());
    for (tag, value) in [(0x0201u16, offset), (0x0202, length)] {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(4u16.to_le_bytes());
        bytes.extend(1u32.to_le_bytes());
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend(0u32.to_le_bytes());
    bytes
}

fn grayscale_jpeg() -> Vec<u8> {
    vec![
        0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xc0, 0, 11, 8, 0, 2, 0, 3, 1, 1, 17, 0, 0xff,
        0xda, 0, 8, 1, 1, 0, 0, 63, 0, 0, 0xff, 0xd9,
    ]
}

#[test]
fn jpeg_header_requires_dimensions_and_valid_segments() {
    let jpeg = grayscale_jpeg();
    assert_eq!(jpeg_dimensions(&jpeg), Some((3, 2)));
    let mut truncated = jpeg.clone();
    truncated.pop();
    assert_eq!(jpeg_dimensions(&truncated), None);
    let mut missing_dimensions = jpeg.clone();
    missing_dimensions[16] = 0;
    assert_eq!(jpeg_dimensions(&missing_dimensions), None);
    let mut bad_segment = jpeg.clone();
    bad_segment[11] = 4;
    assert_eq!(jpeg_dimensions(&bad_segment), None);
    let mut bad_scan = jpeg;
    bad_scan[24] = 2;
    assert_eq!(jpeg_dimensions(&bad_scan), None);
}

#[test]
fn jpeg_icc_chunks_are_ordered_and_invalid_profiles_fail_closed() {
    fn chunk(sequence: u8, total: u8, data: &[u8]) -> Vec<u8> {
        let mut segment = vec![0xff, 0xe2];
        segment.extend(((data.len() + 16) as u16).to_be_bytes());
        segment.extend(b"ICC_PROFILE\0");
        segment.extend([sequence, total]);
        segment.extend(data);
        segment
    }
    let mut jpeg = grayscale_jpeg();
    assert_eq!(jpeg_icc_profile(&jpeg).unwrap(), None);
    jpeg.splice(8..8, [chunk(2, 2, b"last"), chunk(1, 2, b"first")].concat());
    assert_eq!(
        jpeg_icc_profile(&jpeg).unwrap(),
        Some(b"firstlast".to_vec())
    );

    let mut duplicate = grayscale_jpeg();
    duplicate.splice(8..8, [chunk(1, 2, b"a"), chunk(1, 2, b"b")].concat());
    assert!(matches!(
        jpeg_icc_profile(&duplicate),
        Err(PreviewError::InvalidProfile)
    ));
    let mut missing = grayscale_jpeg();
    missing.splice(8..8, chunk(2, 2, b"b"));
    assert!(matches!(
        jpeg_icc_profile(&missing),
        Err(PreviewError::InvalidProfile)
    ));
    let mut excessive = grayscale_jpeg();
    excessive.splice(8..8, chunk(1, (MAX_ICC_CHUNKS + 1) as u8, b"b"));
    assert!(matches!(
        jpeg_icc_profile(&excessive),
        Err(PreviewError::InvalidProfile)
    ));
}

#[test]
fn bare_jpegs_carry_no_metadata_segments() {
    assert!(jpeg_is_bare(&grayscale_jpeg()));
    for marker in [0xe1, 0xe2, 0xed, 0xfe] {
        let mut tagged = grayscale_jpeg();
        tagged.splice(8..8, [0xff, marker, 0, 4, 0, 0]);
        assert!(!jpeg_is_bare(&tagged), "{marker:x}");
    }
    let mut truncated = grayscale_jpeg();
    truncated.truncate(12);
    assert!(!jpeg_is_bare(&truncated));
}

#[test]
fn orientation_requires_a_single_valid_exif_value() {
    let mut tiff = b"II\x2a\0\x08\0\0\0".to_vec();
    tiff.extend(1_u16.to_le_bytes());
    tiff.extend(0x0112_u16.to_le_bytes());
    tiff.extend(3_u16.to_le_bytes());
    tiff.extend(1_u32.to_le_bytes());
    tiff.extend([6, 0, 0, 0]);
    tiff.extend(0_u32.to_le_bytes());
    let parsed = Reader::new().read_raw(tiff.clone()).unwrap();
    assert_eq!(exif_orientation(&parsed).unwrap(), Some(6));
    tiff[18] = 9;
    let parsed = Reader::new().read_raw(tiff.clone()).unwrap();
    assert!(matches!(
        exif_orientation(&parsed),
        Err(PreviewError::InvalidOrientation)
    ));
    assert_eq!(orientation_evidence(&parsed), (None, true));
    // Owner decision 2026-11-24 (b) (3): the same tag in a JPEG's own EXIF is ignored and
    // marked, not silently dropped.
    let mut segment = vec![0xff, 0xe1];
    segment.extend(((tiff.len() + 8) as u16).to_be_bytes());
    segment.extend(b"Exif\0\0");
    segment.extend(&tiff);
    let mut jpeg = grayscale_jpeg();
    jpeg.splice(2..2, segment);
    let exif = jpeg_exif(&jpeg);
    assert_eq!((exif.orientation, exif.orientation_invalid), (None, true));
}

#[test]
fn a_raw_header_with_an_out_of_range_orientation_keeps_its_previews_and_is_marked() {
    let mut tiff = b"II\x2a\0\x08\0\0\0".to_vec();
    tiff.extend(3u16.to_le_bytes());
    for (tag, kind, value) in [(0x0112u16, 3u16, 9u32), (0x0201, 4, 64), (0x0202, 4, 34)] {
        tiff.extend(tag.to_le_bytes());
        tiff.extend(kind.to_le_bytes());
        tiff.extend(1u32.to_le_bytes());
        tiff.extend(value.to_le_bytes());
    }
    tiff.extend(0u32.to_le_bytes());
    let metadata = preview_locators(tiff, Some(98), u64::MAX).unwrap();
    assert_eq!(metadata.candidates.len(), 1);
    assert_eq!(metadata.orientation, None);
    assert!(metadata.orientation_invalid);
}

#[test]
fn preview_locators_reject_unbounded_and_outside_offsets() {
    let fixed = DecodeLimits::FIXED.jpeg_bytes;
    assert!(matches!(
        preview_locators(tiff_locator(64, 4), Some(66), fixed),
        Err(PreviewError::InvalidCandidate)
    ));
    assert!(matches!(
        preview_locators(tiff_locator(64, fixed as u32 + 1), None, fixed),
        Err(PreviewError::TooLarge)
    ));
    let at_bound = preview_locators(tiff_locator(64, fixed as u32), None, fixed).unwrap();
    assert_eq!(at_bound.candidates[0].length, fixed as usize);
    let lifted = preview_locators(tiff_locator(64, fixed as u32 + 1), None, u64::MAX).unwrap();
    assert_eq!(lifted.candidates[0].length, fixed as usize + 1);
    assert!(matches!(
        preview_locators(tiff_locator(0, 4), None, fixed),
        Err(PreviewError::InvalidCandidate)
    ));
    let missing = b"II\x2a\0\x08\0\0\0\0\0\0\0\0\0".to_vec();
    assert!(matches!(
        preview_locators(missing, None, fixed),
        Err(PreviewError::Unavailable)
    ));
}

#[test]
fn the_pixel_bound_is_inclusive_and_lifted_without_a_fixed_limit() {
    let fixed = DecodeLimits::FIXED.jpeg_pixels;
    assert!(within_pixels(20_000, 10_000, fixed));
    assert!(!within_pixels(20_000, 10_001, fixed));
    assert!(within_pixels(
        u16::MAX,
        u16::MAX,
        DecodeLimits::MEMORY.jpeg_pixels
    ));
    // The frame parser itself no longer refuses a large frame.
    let mut jpeg = grayscale_jpeg();
    jpeg[13..15].copy_from_slice(&u16::MAX.to_be_bytes());
    jpeg[15..17].copy_from_slice(&u16::MAX.to_be_bytes());
    assert_eq!(jpeg_dimensions(&jpeg), Some((u16::MAX, u16::MAX)));
}

#[test]
fn the_purpose_decides_which_candidate_edge_must_be_covered() {
    assert_eq!(
        PreviewPurpose::Thumbnail { min_long_edge: 120 }.min_long_edge(),
        Some(120)
    );
    assert_eq!(
        PreviewPurpose::Display {
            min_long_edge: 2048
        }
        .min_long_edge(),
        Some(2048)
    );
    assert_eq!(PreviewPurpose::Inspection.min_long_edge(), None);
}

#[test]
fn an_orientation_that_transposes_is_applied_to_the_source_size() {
    assert_eq!(oriented_size(3, 2, 1), (3, 2));
    assert_eq!(oriented_size(3, 2, 6), (2, 3));
    assert_eq!(oriented_size(3, 2, 8), (2, 3));
    assert_eq!(oriented_size(3, 2, 3), (3, 2));
}

#[test]
fn a_viewer_source_must_frame_the_same_picture_as_the_largest_embedded_image() {
    let tolerance = MAX_VIEWER_ASPECT_DIFFERENCE;
    let same = |width, height, reference_width, reference_height| {
        !aspect_differs_more_than(width, height, reference_width, reference_height, tolerance)
    };
    // The ILCE-1 medium and full previews differ by 0.25 %.
    assert!(same(1616, 1080, 8640, 5760));
    assert!(same(80, 120, 5760, 8640));
    // A maker-note image cropped to 4:3 is not the same framing.
    assert!(!same(160, 120, 8640, 5760));
    assert!(!same(0, 120, 8640, 5760));
    assert!(!same(1616, 1080, 0, 5760));
    // Only the viewer checks framing; a tile fits whatever shape it is given, and
    // inspection is the largest image by definition.
    assert_eq!(
        PreviewPurpose::Thumbnail { min_long_edge: 120 }.max_aspect_difference(),
        None
    );
    assert_eq!(PreviewPurpose::Inspection.max_aspect_difference(), None);
    assert_eq!(
        PreviewPurpose::Display { min_long_edge: 120 }.max_aspect_difference(),
        Some(MAX_VIEWER_ASPECT_DIFFERENCE)
    );
}

#[test]
fn a_head_read_finds_dimensions_without_the_end_of_the_image() {
    let jpeg = grayscale_jpeg();
    assert_eq!(jpeg_scan_size(&jpeg, true), Some((3, 2)));
    assert_eq!(jpeg_scan_size(&jpeg[..jpeg.len() - 2], false), Some((3, 2)));
    // The scan header and the image data are not needed to size a candidate.
    assert_eq!(jpeg_scan_size(&jpeg[..20], false), Some((3, 2)));
    // A head that ends inside the frame header cannot be sized.
    assert_eq!(jpeg_scan_size(&jpeg[..6], false), None);
}

#[test]
fn file_evidence_changes_invalidate_the_extraction() {
    let before = FileMetadata {
        size_bytes: Some(100),
        version: Some(vec![1]),
        ..FileMetadata::default()
    };
    let after = FileMetadata {
        size_bytes: Some(100),
        version: Some(vec![2]),
        ..FileMetadata::default()
    };
    assert!(changed(&before, &after));
    assert!(!changed(&before, &before));
    assert!(changed(
        &before,
        &FileMetadata {
            size_bytes: Some(101),
            ..before.clone()
        }
    ));
}
