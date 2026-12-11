use super::*;
use image::Rgba;

#[test]
fn cancellable_triangle_resize_matches_image_crate() {
    for source_size in [[1, 1], [3, 5], [17, 13], [64, 32], [131, 70]] {
        let source = RgbaImage::from_fn(source_size[0], source_size[1], |x, y| {
            Rgba([x as u8, y as u8, (x * 7 + y * 13) as u8, (x ^ y) as u8])
        });
        for target in [
            [1, 1],
            [source_size[0], 1],
            [1, source_size[1]],
            [source_size[0].div_ceil(2), source_size[1].div_ceil(2)],
            [source_size[0], source_size[1]],
        ] {
            let actual = resize::triangle(&source, target, &|| false).unwrap();
            let expected = imageops::resize(
                &source,
                target[0],
                target[1],
                imageops::FilterType::Triangle,
            );
            assert_eq!(actual, expected, "{source_size:?} -> {target:?}");
        }
    }
    let source = RgbaImage::from_fn(11, 9, |x, y| {
        Rgba([
            (x * 29) as u8,
            (y * 41) as u8,
            (x * 51 + y * 17) as u8,
            (x * 3 + y * 23) as u8,
        ])
    });
    for width in 1..=11 {
        for height in 1..=9 {
            let actual = resize::triangle(&source, [width, height], &|| false).unwrap();
            let expected = imageops::resize(&source, width, height, imageops::FilterType::Triangle);
            assert_eq!(actual, expected, "11 x 9 -> {width} x {height}");
        }
    }
}

#[test]
fn triangle_resize_stops_during_output() {
    let source = RgbaImage::from_pixel(100, 100, Rgba([1, 2, 3, 255]));
    let checks = std::cell::Cell::new(0);
    let result = resize::triangle(&source, [80, 80], &|| {
        checks.set(checks.get() + 1);
        checks.get() == 5
    });
    assert!(matches!(result, Err(DecodeError::Allocation)));
    assert_eq!(checks.get(), 5);
}

#[test]
fn cancellable_jpeg_decode_stops_during_resize() {
    let pixels = vec![120_u8; 64 * 64 * 3];
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: &pixels,
            width: 64,
            height: 64,
            pitch: 64 * 3,
            format: PixelFormat::RGB,
        })
        .unwrap();
    let preview = EmbeddedPreview {
        jpeg,
        width: 64,
        height: 64,
        orientation: 1,
        orientation_ignored: false,
        icc_profile: None,
        source_srgb: true,
        skipped: None,
        medium: None,
        largest: None,
        pixels: None,
    };
    let checks = std::cell::Cell::new(0);
    let result = decode_preview_exact_cancellable(&preview, [63, 63], 64 * 64 * 4, &|| {
        checks.set(checks.get() + 1);
        checks.get() >= 7
    });
    assert!(matches!(result, Err(DecodeError::Allocation)));
    assert_eq!(checks.get(), 7);
}

#[test]
fn all_exif_orientations_place_the_expected_pixel() {
    let source = RgbaImage::from_fn(3, 2, |horizontal, vertical| {
        Rgba([(horizontal + vertical * 3 + 1) as u8, 0, 0, 255])
    });
    for (orientation, dimensions, top_left) in [
        (1, (3, 2), 1),
        (2, (3, 2), 3),
        (3, (3, 2), 6),
        (4, (3, 2), 4),
        (5, (2, 3), 1),
        (6, (2, 3), 4),
        (7, (2, 3), 6),
        (8, (2, 3), 3),
    ] {
        let oriented = orient(source.clone(), orientation, &|| false).unwrap();
        assert_eq!(oriented.dimensions(), dimensions, "{orientation}");
        assert_eq!(oriented.get_pixel(0, 0)[0], top_left, "{orientation}");
    }
    assert!(matches!(
        orient(source, 9, &|| false),
        Err(DecodeError::InvalidOrientation)
    ));
}

#[test]
fn tiled_orientation_matches_the_image_crate_across_tile_edges() {
    let source = RgbaImage::from_fn(131, 70, |x, y| {
        Rgba([x as u8, y as u8, (x * 7 + y * 13) as u8, (x ^ y) as u8])
    });
    let expected = |orientation| match orientation {
        2 => imageops::flip_horizontal(&source),
        3 => imageops::rotate180(&source),
        4 => imageops::flip_vertical(&source),
        5 => imageops::rotate270(&imageops::flip_horizontal(&source)),
        6 => imageops::rotate90(&source),
        7 => imageops::rotate90(&imageops::flip_horizontal(&source)),
        _ => imageops::rotate270(&source),
    };
    for orientation in 2..=8 {
        assert_eq!(
            orient(source.clone(), orientation, &|| false).unwrap(),
            expected(orientation),
            "{orientation}"
        );
    }
}

#[test]
fn zeroed_buffers_are_zero_and_may_be_empty() {
    assert!(zeroed_buffer(0).unwrap().is_empty());
    let buffer = zeroed_buffer(3 * 1024 * 1024 + 5).unwrap();
    assert_eq!(buffer.len(), 3 * 1024 * 1024 + 5);
    assert!(buffer.iter().all(|byte| *byte == 0));
}

/// Measures optimize.md §4.1-4.2 at the largest inspection size; run with `--release`.
#[test]
#[ignore = "timing only; run with --release -- --ignored --nocapture"]
fn orientation_and_buffer_costs_at_the_largest_inspection_size() {
    let (width, height) = (8640, 5760);
    let bytes = width * height * 4;
    let fill = |buffer: &mut [u8]| buffer.iter_mut().for_each(|byte| *byte = 7);
    let started = Instant::now();
    let mut zeroed = zeroed_buffer(bytes).unwrap();
    fill(&mut zeroed);
    let resized = started.elapsed();
    drop(zeroed);
    let started = Instant::now();
    let mut untouched: Vec<u8> = Vec::with_capacity(bytes);
    untouched.extend(std::iter::repeat_n(7, bytes));
    let lazy = started.elapsed();
    let image = RgbaImage::from_raw(width as u32, height as u32, untouched).unwrap();
    let started = Instant::now();
    let old = imageops::rotate90(&image);
    let crate_rotation = started.elapsed();
    drop(old);
    let started = Instant::now();
    let new = orient(image, 6, &|| false).unwrap();
    let tiled_rotation = started.elapsed();
    let raw = new.into_raw();
    let started = Instant::now();
    let copied: Arc<[u8]> = raw.as_slice().into();
    let slice_copy = started.elapsed();
    drop(copied);
    let started = Instant::now();
    let shared: Arc<Vec<u8>> = raw.into();
    let arc_wrap = started.elapsed();
    drop(shared);
    println!(
        "{width}x{height} RGBA ({} MB): zero-fill+write {resized:?}, write only {lazy:?}, \
         imageops::rotate90 {crate_rotation:?}, tiled rotate {tiled_rotation:?}, \
         Arc<[u8]> copy {slice_copy:?}, Arc<Vec<u8>> wrap {arc_wrap:?}",
        bytes / 1_000_000
    );
}

#[test]
fn skim_uses_fractional_dct_to_avoid_resizing_smaller_raw_preview() {
    let (width, height) = (5616, 3744);
    let source = vec![96_u8; width * height * 3];
    let jpeg = Compressor::new()
        .unwrap()
        .compress_to_vec(Image {
            pixels: source.as_slice(),
            width,
            height,
            pitch: width * 3,
            format: PixelFormat::RGB,
        })
        .unwrap();
    drop(source);
    let preview = EmbeddedPreview {
        jpeg,
        width: width as u16,
        height: height as u16,
        orientation: 6,
        orientation_ignored: false,
        icc_profile: None,
        source_srgb: true,
        skipped: None,
        medium: None,
        largest: None,
        pixels: None,
    };
    let (decoded, stages) = decode_skim_timed(&preview, 2048, 8192);
    let decoded = decoded.unwrap();
    assert_eq!(decoded.oriented_source_size(), [height, width]);
    assert_eq!((decoded.width, decoded.height), (1404, 2106));
    assert_eq!(stages.scale_eighths, 3);
}

#[test]
fn skim_decodes_keep_a_slightly_larger_dct_size_instead_of_resizing() {
    let source = vec![96_u8; 64 * 32 * 3];
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: source.as_slice(),
            width: 64,
            height: 32,
            pitch: 64 * 3,
            format: PixelFormat::RGB,
        })
        .unwrap();
    let preview = |orientation| EmbeddedPreview {
        jpeg: jpeg.clone(),
        width: 64,
        height: 32,
        orientation,
        orientation_ignored: false,
        icc_profile: None,
        source_srgb: true,
        skipped: None,
        medium: None,
        largest: None,
        pixels: None,
    };
    // 1/2 scale gives 32 x 16: within 125% of a 28-edge fit (28 x 14), beyond a 25-edge one.
    for (orientation, max_edge, skim, exact) in [
        (1, 28, (32, 16), (28, 14)),
        (1, 25, (25, 13), (25, 13)),
        (6, 28, (16, 32), (14, 28)),
        (1, 64, (64, 32), (64, 32)),
    ] {
        let decoded = decode_skim(&preview(orientation), max_edge, 4096).unwrap();
        assert_eq!(
            (decoded.width, decoded.height),
            skim,
            "{orientation} {max_edge}"
        );
        assert_eq!(
            decoded.oriented_source_size()[0],
            if orientation == 6 { 32 } else { 64 }
        );
        let decoded = decode_preview(&preview(orientation), max_edge).unwrap();
        assert_eq!(
            (decoded.width, decoded.height),
            exact,
            "{orientation} {max_edge}"
        );
    }
    // The display's texture limit bounds both the kept size and the fitted edge.
    let decoded = decode_skim(&preview(1), 28, 30).unwrap();
    assert_eq!((decoded.width, decoded.height), (28, 14));
    let decoded = decode_skim(&preview(1), 64, 30).unwrap();
    assert_eq!((decoded.width, decoded.height), (30, 15));
    let decoded = decode_skim(&preview(1), 22, 4096).unwrap();
    assert_eq!((decoded.width, decoded.height), (24, 12));
    let decoded = decode_skim(&preview(1), 22, 22).unwrap();
    assert_eq!((decoded.width, decoded.height), (22, 11));
    let (decoded, stages) = decode_skim_timed(&preview(1), 15, 4096);
    let decoded = decoded.unwrap();
    assert_eq!((decoded.width, decoded.height), (16, 8));
    assert_eq!(stages.scale_eighths, 2);
    let (decoded, stages) = decode_skim_timed(&preview(1), 28, 4096);
    assert!(decoded.is_ok());
    assert_eq!(stages.scale_eighths, 4);
    assert!(matches!(
        decode_skim(&preview(1), 0, 4096),
        Err(DecodeError::TooLarge)
    ));
    assert!(matches!(
        decode_skim(&preview(1), 28, 0),
        Err(DecodeError::TooLarge)
    ));
    assert!(matches!(
        decode_preview_exact_cancellable(&preview(1), [64, 32], 8192, &|| true),
        Err(DecodeError::Allocation)
    ));
}

#[test]
fn rotated_previews_encode_at_oriented_size_without_upscaling() {
    let source = vec![96_u8; 8 * 4 * 3];
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: source.as_slice(),
            width: 8,
            height: 4,
            pitch: 24,
            format: PixelFormat::RGB,
        })
        .unwrap();
    let preview = EmbeddedPreview {
        jpeg,
        width: 8,
        height: 4,
        orientation: 6,
        orientation_ignored: false,
        icc_profile: None,
        source_srgb: true,
        skipped: None,
        medium: None,
        largest: None,
        pixels: None,
    };
    for (max_edge, expected) in [(4, (2, 4)), (2048, (4, 8))] {
        let decoded = decode_preview(&preview, max_edge).unwrap();
        assert_eq!((decoded.width, decoded.height), expected);
        let encoded = encode_jpeg(&decoded, 85).unwrap();
        let header = turbojpeg::read_header(&encoded).unwrap();
        assert_eq!((header.width, header.height), expected);
        assert!(!encoded.windows(4).any(|window| window == b"Exif"));
    }
    for (size, expected) in [
        (OutputSize::Width(2), (2, 4)),
        (OutputSize::Height(2), (1, 2)),
        (OutputSize::Percent(50), (2, 4)),
        (OutputSize::KeepPreview, (4, 8)),
        (OutputSize::Width(100), (4, 8)),
    ] {
        let decoded = decode_preview_sized(&preview, size).unwrap();
        assert_eq!((decoded.width, decoded.height), expected, "{size:?}");
    }
    assert!(!is_output_compliant(&preview, OutputSize::KeepPreview));
    let full = decode_preview_exact(&preview, [4, 8], 128).unwrap();
    assert_eq!((full.width, full.height), (4, 8));
    assert_eq!(full.oriented_source_size(), [4, 8]);
    let reduced = decode_preview_exact(&preview, [2, 4], 128).unwrap();
    assert_eq!((reduced.width, reduced.height), (2, 4));
    let capped = decode_preview_exact(&preview, [40, 80], 128).unwrap();
    assert_eq!(
        (capped.width, capped.height),
        (4, 8),
        "never above the preview"
    );
    assert!(matches!(
        decode_preview_exact(&preview, [4, 8], 127),
        Err(DecodeError::TooLarge)
    ));
    // Thumbnails fit the oriented 4 x 8 preview inside the tile and never enlarge.
    for (tile, expected) in [([3, 2], (1, 2)), ([2, 8], (2, 4)), ([120, 90], (4, 8))] {
        let thumbnail = decode_thumbnail(&preview, tile).unwrap();
        assert_eq!((thumbnail.width, thumbnail.height), expected, "{tile:?}");
    }
    assert!(matches!(
        decode_thumbnail(&preview, [0, 90]),
        Err(DecodeError::TooLarge)
    ));
    let mut upright = EmbeddedPreview {
        orientation: 1,
        ..preview
    };
    assert!(is_output_compliant(&upright, OutputSize::KeepPreview));
    assert!(is_output_compliant(&upright, OutputSize::LongestEdge(64)));
    assert!(!is_output_compliant(&upright, OutputSize::Width(4)));
    let mut codecs = JpegCodecs::default();
    for size in [OutputSize::Width(4), OutputSize::KeepPreview] {
        let decoded = codecs.decode(&upright, size).unwrap();
        let encoded = codecs.encode(&decoded, 80).unwrap();
        assert_eq!(
            turbojpeg::read_header(&encoded).unwrap().width,
            decoded.width
        );
    }
    upright.source_srgb = false;
    assert!(!is_output_compliant(&upright, OutputSize::KeepPreview));
    upright.source_srgb = true;
    upright.icc_profile = Some(vec![0; 16]);
    assert!(!is_output_compliant(&upright, OutputSize::KeepPreview));
}

#[test]
fn thumbnails_derived_from_viewer_images_fit_the_tile_and_average_pixels() {
    // Left half black, right half white, rotated preview of 400 x 200.
    let pixels: Vec<u8> = (0..200)
        .flat_map(|_| (0..400).flat_map(|x| if x < 200 { [0, 0, 0, 255] } else { [255; 4] }))
        .collect();
    let viewer = DecodedPreview {
        pixels: pixels.into(),
        width: 400,
        height: 200,
        source_width: 200,
        source_height: 400,
        rotated: true,
        caveats: ImageCaveats::default(),
    };
    let tile = thumbnail_from(&viewer, [120, 90]).unwrap();
    assert_eq!((tile.width, tile.height), (120, 60));
    assert_eq!(tile.pixels.len(), 120 * 60 * 4);
    assert_eq!(&tile.pixels[..4], &[0, 0, 0, 255]);
    assert_eq!(&tile.pixels[tile.pixels.len() - 4..], &[255; 4]);
    assert_eq!(tile.oriented_source_size(), [400, 200]);
    // Never enlarged; a tile without area gives nothing.
    let small = thumbnail_from(&tile, [400, 400]).unwrap();
    assert_eq!((small.width, small.height), (120, 60));
    assert!(thumbnail_from(&viewer, [0, 90]).is_none());
}

#[test]
fn unverified_colour_and_ignored_orientation_decode_with_caveats_and_headers_are_checked() {
    let source = vec![96_u8; 4 * 2 * 3];
    let mut compressor = turbojpeg::Compressor::new().unwrap();
    let jpeg = compressor
        .compress_to_vec(turbojpeg::Image {
            pixels: source.as_slice(),
            width: 4,
            height: 2,
            pitch: 12,
            format: PixelFormat::RGB,
        })
        .unwrap();
    let mut preview = EmbeddedPreview {
        jpeg,
        width: 4,
        height: 2,
        orientation: 1,
        orientation_ignored: false,
        icc_profile: None,
        source_srgb: false,
        skipped: None,
        medium: None,
        largest: None,
        pixels: None,
    };
    // Owner decision 2026-11-24 (b) (3): another colour tag without a profile shows as sRGB
    // and is marked, instead of being refused; so does an ignored orientation tag.
    let unverified = decode_preview(&preview, 3).unwrap();
    assert_eq!(
        unverified.caveats,
        ImageCaveats {
            colour_unverified: true,
            ..Default::default()
        }
    );
    assert_eq!(
        thumbnail_from(&unverified, [2, 2]).unwrap().caveats,
        unverified.caveats
    );
    preview.source_srgb = true;
    preview.orientation_ignored = true;
    let unrotated = decode_thumbnail(&preview, [4, 4]).unwrap();
    assert_eq!((unrotated.width, unrotated.height), (4, 2));
    assert_eq!(
        unrotated.caveats.warnings(),
        [crate::constants::ORIENTATION_IGNORED_WARNING]
    );
    preview.orientation_ignored = false;
    let result = decode_preview(&preview, 3).unwrap();
    assert!(!result.caveats.any());
    assert_eq!((result.source_width, result.source_height), (4, 2));
    assert_eq!(result.width, 3);
    assert!(result.height <= 2);
    assert_eq!(result.pixels.len(), result.width * result.height * 4);
    preview.width = 5;
    assert!(matches!(
        decode_preview(&preview, 3),
        Err(DecodeError::InvalidHeader)
    ));
    preview.width = 4;
    preview.icc_profile = Some(vec![0; 128]);
    assert!(matches!(
        decode_preview(&preview, 3),
        Err(DecodeError::InvalidProfile)
    ));
    assert!(matches!(
        decode_preview(&preview, 0),
        Err(DecodeError::TooLarge)
    ));
}

fn heif_preview(colour: turbocull_core::preview::PixelColour, rgb: [u8; 3]) -> EmbeddedPreview {
    let (width, height) = (8_u32, 4_u32);
    EmbeddedPreview {
        jpeg: Vec::new(),
        width: width as u16,
        height: height as u16,
        orientation: 1,
        orientation_ignored: false,
        icc_profile: None,
        source_srgb: false,
        skipped: None,
        medium: None,
        largest: None,
        pixels: Some(turbocull_core::preview::DecodedPixels {
            rgb: rgb.repeat((width * height) as usize),
            width,
            height,
            colour,
        }),
    }
}

#[test]
fn pinned_decode_stops_if_cancelled_after_admission() {
    use std::cell::Cell;
    use turbocull_core::preview::PixelColour;

    let source = vec![96_u8; 8 * 4 * 3];
    let jpeg = turbojpeg::Compressor::new()
        .unwrap()
        .compress_to_vec(turbojpeg::Image {
            pixels: &source,
            width: 8,
            height: 4,
            pitch: 24,
            format: PixelFormat::RGB,
        })
        .unwrap();
    let mut jpeg_preview = heif_preview(PixelColour::Srgb, [96; 3]);
    jpeg_preview.jpeg = jpeg;
    jpeg_preview.pixels = None;
    jpeg_preview.orientation = 6;

    for (preview, size) in [
        (jpeg_preview, [4, 8]),
        (heif_preview(PixelColour::DisplayP3, [96; 3]), [8, 4]),
    ] {
        let checks = Cell::new(0);
        let result = decode_preview_exact_cancellable(&preview, size, 128, &|| {
            checks.set(checks.get() + 1);
            checks.get() > 2
        });
        assert!(matches!(result, Err(DecodeError::Allocation)));
        assert!(checks.get() > 2);
    }
}

#[test]
fn pinned_transforms_stop_between_bands() {
    use std::cell::Cell;

    let checks = Cell::new(0);
    let image = RgbaImage::from_pixel(2, 130, Rgba([20, 40, 60, 255]));
    assert!(matches!(
        orient(image, 6, &|| {
            checks.set(checks.get() + 1);
            checks.get() > 1
        }),
        Err(DecodeError::Allocation)
    ));
    assert_eq!(checks.get(), 2);

    checks.set(0);
    let mut pixels = vec![40; 2 * 130 * 4];
    assert!(matches!(
        pixels::convert_to_srgb(&ColorProfile::new_srgb(), &mut pixels, 8, &|| {
            checks.set(checks.get() + 1);
            checks.get() > 1
        }),
        Err(DecodeError::Allocation)
    ));
    assert_eq!(checks.get(), 2);
}

#[test]
fn decoded_heif_pixels_are_resized_converted_to_srgb_or_marked_hdr() {
    use turbocull_core::preview::PixelColour;
    let colour = [200, 100, 50];
    let first = |image: &DecodedPreview| {
        [
            image.pixels[0],
            image.pixels[1],
            image.pixels[2],
            image.pixels[3],
        ]
    };

    let srgb = heif_preview(PixelColour::Srgb, colour);
    assert!(!is_output_compliant(&srgb, OutputSize::LongestEdge(8)));
    let skim = decode_preview(&srgb, 4).unwrap();
    assert_eq!((skim.width, skim.height), (4, 2));
    assert_eq!(skim.oriented_source_size(), [8, 4]);
    assert_eq!(first(&skim), [200, 100, 50, 255]);
    assert!(!skim.caveats.any());
    let tile = decode_thumbnail(&srgb, [2, 2]).unwrap();
    assert_eq!((tile.width, tile.height), (2, 1));
    let full = decode_preview_exact(&srgb, [8, 4], 8 * 4 * 4).unwrap();
    assert_eq!(full.pixels.len(), 8 * 4 * 4);
    assert!(matches!(
        decode_preview_exact(&srgb, [8, 4], 8 * 4 * 4 - 1),
        Err(DecodeError::TooLarge)
    ));

    let p3 = decode_preview(&heif_preview(PixelColour::DisplayP3, colour), 8).unwrap();
    assert_ne!(
        first(&p3),
        [200, 100, 50, 255],
        "Display P3 is converted to sRGB"
    );
    assert!(p3.pixels[0] > 200, "a P3 orange is more saturated in sRGB");

    let hdr = decode_preview(&heif_preview(PixelColour::HdrUnmapped, colour), 8).unwrap();
    assert!(hdr.caveats.hdr_unmapped);
    assert_eq!(first(&hdr), [200, 100, 50, 255], "HDR is shown unconverted");
    let thumbnail = thumbnail_from(&hdr, [4, 4]).unwrap();
    assert!(thumbnail.caveats.hdr_unmapped);

    assert!(matches!(
        decode_preview(&heif_preview(PixelColour::Unsupported, colour), 8),
        Err(DecodeError::UnsupportedColor)
    ));
    let mut short = heif_preview(PixelColour::Srgb, colour);
    short.pixels.as_mut().unwrap().rgb.pop();
    assert!(matches!(
        decode_preview(&short, 8),
        Err(DecodeError::InvalidHeader)
    ));
}
