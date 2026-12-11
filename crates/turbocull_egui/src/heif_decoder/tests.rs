use super::*;

#[test]
fn a_missing_library_is_unavailable_and_never_a_panic() {
    let missing = std::env::temp_dir()
        .join("turbocull-no-such-folder")
        .join(NAMES[0]);
    let reason = Libheif::load(&[missing.clone(), PathBuf::from("turbocull-no-such-libheif")])
        .err()
        .unwrap();
    assert!(reason.contains(&missing.display().to_string()), "{reason}");
    assert!(Libheif::load(&[]).is_err());
}

#[test]
fn nclx_colour_converts_sdr_marks_hdr_and_refuses_the_rest() {
    assert_eq!(nclx_colour(1, 13), PixelColour::Srgb);
    assert_eq!(nclx_colour(1, 1), PixelColour::Srgb);
    assert_eq!(nclx_colour(2, 2), PixelColour::AssumedSrgb);
    assert_eq!(nclx_colour(12, 13), PixelColour::DisplayP3);
    assert_eq!(nclx_colour(9, 14), PixelColour::Bt2020);
    assert_eq!(nclx_colour(9, 18), PixelColour::HdrUnmapped);
    assert_eq!(nclx_colour(9, 16), PixelColour::HdrUnmapped);
    assert_eq!(nclx_colour(1, 8), PixelColour::Unsupported, "linear");
    assert_eq!(nclx_colour(11, 13), PixelColour::Unsupported, "DCI-P3");
}

#[test]
fn image_sizes_are_bounded_before_decoding() {
    assert_eq!(bounded(4, 3, 12).unwrap(), (4, 3));
    assert!(matches!(bounded(4, 4, 12), Err(PreviewError::TooLarge)));
    let fixed = DecodeLimits::FIXED.heif_pixels;
    assert!(bounded(12_000, 10_000, fixed).is_ok());
    assert!(matches!(
        bounded(12_000, 10_001, fixed),
        Err(PreviewError::TooLarge)
    ));
    let memory = DecodeLimits::for_probe(None).heif_pixels;
    assert!(bounded(65_535, 65_535, memory).is_ok());
    assert!(matches!(
        bounded(70_000, 1, memory),
        Err(PreviewError::TooLarge)
    ));
    assert!(matches!(
        bounded(0, 3, 12),
        Err(PreviewError::Undecodable(_))
    ));
    assert!(matches!(
        bounded(-1, 3, 12),
        Err(PreviewError::Undecodable(_))
    ));
}

#[test]
#[ignore = "needs libheif: set TURBOCULL_LIBHEIF to heif.dll (steps.md)"]
fn the_installed_library_reports_its_version_and_refuses_files_that_are_not_heif() {
    let decoder = Libheif::load(&candidates()).unwrap();
    assert!(decoder.version().starts_with("1."), "{}", decoder.version());
    for bytes in [&b"not a heif file"[..], &[], &[0; 64]] {
        assert!(matches!(
            decoder.decode(bytes, DecodeLimits::MEMORY.heif_pixels, &|| false),
            Err(PreviewError::Undecodable(_))
        ));
    }
}

#[test]
#[ignore = "needs libheif: set TURBOCULL_LIBHEIF to heif.dll (steps.md)"]
fn the_installed_library_does_not_parse_a_cancelled_request() {
    let decoder = Libheif::load(&candidates()).unwrap();
    assert!(matches!(
        decoder.decode(
            b"not a heif file",
            DecodeLimits::MEMORY.heif_pixels,
            &|| true
        ),
        Err(PreviewError::Provider(ProviderError::Cancelled))
    ));
}

/// Owner-supplied camera files (steps.md item 21); no HEIF file is synthesised.
#[test]
#[ignore = "needs libheif and owner HEIF samples: set TURBOCULL_LIBHEIF and TURBOCULL_HEIF_SAMPLES"]
fn owner_heif_samples_decode_to_bounded_upright_pixels() {
    let decoder = Libheif::load(&candidates()).unwrap();
    let folder = PathBuf::from(std::env::var_os("TURBOCULL_HEIF_SAMPLES").unwrap());
    let mut decoded = 0;
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let heif = path.extension().is_some_and(|extension| {
            ["hif", "heic", "heif"].contains(&extension.to_string_lossy().to_lowercase().as_str())
        });
        if !heif {
            continue;
        }
        let pixels = decoder
            .decode(
                &std::fs::read(&path).unwrap(),
                DecodeLimits::MEMORY.heif_pixels,
                &|| false,
            )
            .unwrap();
        assert_eq!(
            pixels.rgb.len(),
            pixels.width as usize * pixels.height as usize * 3
        );
        assert_ne!(
            pixels.colour,
            PixelColour::Unsupported,
            "{}",
            path.display()
        );
        println!(
            "{}: {} x {}, {:?}",
            path.display(),
            pixels.width,
            pixels.height,
            pixels.colour
        );
        decoded += 1;
    }
    assert!(decoded > 0, "no HEIF file in TURBOCULL_HEIF_SAMPLES");
}
