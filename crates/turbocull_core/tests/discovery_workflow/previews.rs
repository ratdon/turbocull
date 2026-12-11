//! Sample capture evidence, embedded-preview choice and provider scans.

use super::*;

#[test]
#[ignore = "requires the owner's private Sony ARW samples"]
fn all_six_ilce1_arws_have_capture_evidence() {
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples");
    for filename in [
        "2026-02-26_14-59-40_DSC08971.ARW",
        "2026-02-26_14-59-40_DSC08972.ARW",
        "2026-02-26_15-06-02_DSC09124.ARW",
        "2026-02-26_15-09-50_DSC09246.ARW",
        "DSC08991.ARW",
        "DSC09006.ARW",
    ] {
        let source = File::open(samples.join(filename)).unwrap();
        let metadata = read_tiff_metadata(source).unwrap_or_else(|error| {
            panic!("{filename}: {error:?}");
        });
        assert_eq!(metadata.make.as_deref(), Some("SONY"), "{filename}");
        assert_eq!(metadata.model.as_deref(), Some("ILCE-1"), "{filename}");
        assert!(metadata.capture_time.is_some(), "{filename}");
        assert!(metadata.capture_subsec.is_some(), "{filename}");
        let exposure = metadata.exposure;
        assert!(
            exposure.iso.is_some()
                && exposure.f_number.is_some()
                && exposure.exposure_time.is_some()
                && exposure.focal_length.is_some(),
            "{filename}: {exposure:?}"
        );
        eprintln!("{filename}: {}", exposure.summary().unwrap());

        let mut prefix = Vec::new();
        File::open(samples.join(filename))
            .unwrap()
            .take(512 * 1024 + 1)
            .read_to_end(&mut prefix)
            .unwrap();
        let provider = MockProvider::new(vec![(filename, prefix.as_slice())]);
        let locator = RelativeLocator::new(vec![filename.into()]).unwrap();
        let cancellation = CancellationToken::default();
        let file = provider
            .resolve_file(&provider.folder, &locator, &cancellation)
            .unwrap();
        assert_eq!(
            read_provider_metadata(&provider, &file, &cancellation).unwrap(),
            metadata,
            "{filename}"
        );
        assert!(metadata_hash(&locator, &metadata).is_some(), "{filename}");
    }
}

#[test]
fn the_smallest_embedded_image_that_serves_the_purpose_is_decoded() {
    // A minimal baseline JPEG whose frame header carries the size; only headers are parsed.
    fn synthetic_jpeg(width: u16, height: u16, pad: usize) -> Vec<u8> {
        let mut jpeg = vec![0xff, 0xd8, 0xff, 0xc0, 0, 11, 8];
        jpeg.extend(height.to_be_bytes());
        jpeg.extend(width.to_be_bytes());
        jpeg.extend([1, 1, 17, 0]);
        jpeg.extend([0xff, 0xfe]);
        jpeg.extend(((pad + 2) as u16).to_be_bytes());
        jpeg.extend(std::iter::repeat_n(0u8, pad));
        jpeg.extend([0xff, 0xda, 0, 8, 1, 1, 0, 0, 63, 0, 0xff, 0xd9]);
        jpeg
    }
    // One IFD per embedded image, linked in order, each naming the bytes that follow.
    fn container(images: &[Vec<u8>]) -> Vec<u8> {
        let mut tiff = b"II\x2a\0\x08\0\0\0".to_vec();
        for (index, image) in images.iter().enumerate() {
            let offset = tiff.len() + 30;
            tiff.extend(2u16.to_le_bytes());
            for (tag, value) in [(0x0201u16, offset as u32), (0x0202, image.len() as u32)] {
                tiff.extend(tag.to_le_bytes());
                tiff.extend(4u16.to_le_bytes());
                tiff.extend(1u32.to_le_bytes());
                tiff.extend(value.to_le_bytes());
            }
            let next = if index + 1 == images.len() {
                0
            } else {
                offset as u32 + image.len() as u32
            };
            tiff.extend(next.to_le_bytes());
            tiff.extend_from_slice(image);
        }
        tiff
    }
    let thumbnail = synthetic_jpeg(160, 120, 8);
    let medium = synthetic_jpeg(1616, 1080, 512);
    let full = synthetic_jpeg(8640, 5760, 4096);
    let tiff = container(&[thumbnail.clone(), medium.clone(), full.clone()]);
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let cancellation = CancellationToken::default();
    let provider = MockProvider::new(vec![("photo.ARW", tiff.as_slice())]);
    let file = provider
        .resolve_file(&provider.folder, &locator, &cancellation)
        .unwrap();
    let decoded =
        |purpose| extract_embedded_jpeg_for(&provider, &file, purpose, &cancellation).unwrap();

    // A 120 px tile takes the camera's own 160 x 120 image at its own shape, not the
    // 1616 x 1080 preview: each purpose uses the framing that suits it.
    let tile = decoded(PreviewPurpose::Thumbnail { min_long_edge: 120 });
    assert_eq!((tile.width, tile.height), (160, 120));
    assert_eq!(tile.jpeg, thumbnail);
    // A 1600 x 1000 viewer fit takes the 1616 x 1080 preview, not the 8640 x 5760 one.
    let viewer = decoded(PreviewPurpose::Display {
        min_long_edge: 1600,
    });
    assert_eq!((viewer.width, viewer.height), (1616, 1080));
    assert_eq!(viewer.medium, None, "an intermediate image covered the fit");
    // The largest image's size travels with it, so zoom can still reach 8640 x 5760.
    assert_eq!(viewer.largest, Some((8640, 5760)));
    // A 2048 px fit is beyond every intermediate image: the largest is decoded, and the
    // largest intermediate with the same framing is reported as the medium preview
    // (design Section 5.5). The 4:3 maker-note image is never the medium preview.
    let large = decoded(PreviewPurpose::Display {
        min_long_edge: 2048,
    });
    assert_eq!((large.width, large.height), (8640, 5760));
    assert_eq!(large.medium, Some((1616, 1080)));
    assert_eq!(large.largest, None, "the largest image itself was decoded");
    // The viewer is the tier that must frame the same picture as the image it zooms into, so
    // the 4:3 maker-note image is refused there even when it covers the fit.
    let framed = decoded(PreviewPurpose::Display { min_long_edge: 120 });
    assert_eq!(
        (framed.width, framed.height),
        (1616, 1080),
        "a 4:3 maker-note image is not the framing of the full preview"
    );
    // Inspection, and the call with no purpose, always take the largest embedded image.
    for largest in [
        decoded(PreviewPurpose::Inspection),
        extract_embedded_jpeg(&provider, &file, &cancellation).unwrap(),
    ] {
        assert_eq!((largest.width, largest.height), (8640, 5760));
        assert_eq!(largest.medium, None);
    }
    // Compressed length does not establish image resolution.
    let detailed = synthetic_jpeg(8640, 5760, 8);
    let larger_file = synthetic_jpeg(1616, 1080, 4096);
    let tiff = container(&[detailed.clone(), larger_file]);
    let provider = MockProvider::new(vec![("photo.ARW", tiff.as_slice())]);
    let file = provider
        .resolve_file(&provider.folder, &locator, &cancellation)
        .unwrap();
    let pinned =
        extract_embedded_jpeg_for(&provider, &file, PreviewPurpose::LargestOnly, &cancellation)
            .unwrap();
    assert_eq!((pinned.width, pinned.height), (8640, 5760));
    assert_eq!(pinned.jpeg, detailed);
    let tiff = container(&[
        synthetic_jpeg(1616, 1080, 8),
        synthetic_jpeg(8640, 5760, 4096),
    ]);
    let provider = MockProvider::new(vec![("photo.ARW", tiff.as_slice())]);
    let file = provider
        .resolve_file(&provider.folder, &locator, &cancellation)
        .unwrap();
    let limits = DecodeLimits {
        jpeg_bytes: 512,
        ..DecodeLimits::FIXED
    };
    assert!(matches!(
        turbocull_core::preview::extract_embedded_jpeg_for(
            &provider,
            &file,
            PreviewPurpose::LargestOnly,
            limits,
            &cancellation,
        ),
        Err(PreviewError::TooLarge)
    ));
    let tiff = container(&[detailed, vec![0xff, 0xd8, 0xff, 0xd9]]);
    let provider = MockProvider::new(vec![("photo.ARW", tiff.as_slice())]);
    let file = provider
        .resolve_file(&provider.folder, &locator, &cancellation)
        .unwrap();
    assert!(matches!(
        extract_embedded_jpeg_for(&provider, &file, PreviewPurpose::LargestOnly, &cancellation),
        Err(PreviewError::InvalidCandidate)
    ));
    // A tile larger than every candidate falls back to the largest instead of failing.
    let huge = decoded(PreviewPurpose::Thumbnail {
        min_long_edge: 20_000,
    });
    assert_eq!((huge.width, huge.height), (8640, 5760));
    assert_eq!(
        huge.medium, None,
        "only a viewer decode reports a medium preview"
    );
}

#[test]
fn an_unsizeable_candidate_still_serves_the_largest_image() {
    // The smallest embedded image past the sequential-offset cap on a provider that cannot
    // seek or range-read: sizing it must not fail the request (owner decision 2026-10-03).
    fn synthetic_jpeg(width: u16, height: u16) -> Vec<u8> {
        let mut jpeg = vec![0xff, 0xd8, 0xff, 0xc0, 0, 11, 8];
        jpeg.extend(height.to_be_bytes());
        jpeg.extend(width.to_be_bytes());
        jpeg.extend([1, 1, 17, 0]);
        jpeg.extend([0xff, 0xda, 0, 8, 1, 1, 0, 0, 63, 0, 0xff, 0xd9]);
        jpeg
    }
    // Two IFDs: the first (at 8) names an image at the far end of the file, the second (at 38)
    // names one at 68, which is where its own bytes start.
    let small = synthetic_jpeg(160, 120);
    let full = synthetic_jpeg(8640, 5760);
    let small_offset = 17 * 1024 * 1024u32;
    let mut tiff = b"II\x2a\0\x08\0\0\0".to_vec();
    tiff.extend(2u16.to_le_bytes());
    for (tag, value) in [(0x0201u16, small_offset), (0x0202, small.len() as u32)] {
        tiff.extend(tag.to_le_bytes());
        tiff.extend(4u16.to_le_bytes());
        tiff.extend(1u32.to_le_bytes());
        tiff.extend(value.to_le_bytes());
    }
    tiff.extend(38u32.to_le_bytes());
    tiff.extend(2u16.to_le_bytes());
    for (tag, value) in [(0x0201u16, 68u32), (0x0202, full.len() as u32)] {
        tiff.extend(tag.to_le_bytes());
        tiff.extend(4u16.to_le_bytes());
        tiff.extend(1u32.to_le_bytes());
        tiff.extend(value.to_le_bytes());
    }
    tiff.extend(0u32.to_le_bytes());
    assert_eq!(tiff.len(), 68, "the second IFD ends where its image starts");
    tiff.extend_from_slice(&full);
    tiff.resize(small_offset as usize + small.len(), 0);
    tiff.extend_from_slice(&small);

    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let cancellation = CancellationToken::default();
    let mut provider = MockProvider::new(vec![("photo.ARW", tiff.as_slice())]);
    provider.capabilities.range_read = false;
    provider.capabilities.seek = false;
    // The size is unknown, so the locators are not filtered against it.
    provider.report_size = false;
    let file = provider
        .resolve_file(&provider.folder, &locator, &cancellation)
        .unwrap();

    let tile = extract_embedded_jpeg_for(
        &provider,
        &file,
        PreviewPurpose::Thumbnail { min_long_edge: 120 },
        &cancellation,
    )
    .expect("a candidate that cannot be sized must not fail the request");
    assert_eq!(
        (tile.width, tile.height),
        (8640, 5760),
        "the largest embedded image still serves the tile"
    );
    assert_eq!(tile.skipped, Some(CandidateSkip::Unreadable));
    let viewer = extract_embedded_jpeg_for(
        &provider,
        &file,
        PreviewPurpose::Display {
            min_long_edge: 1600,
        },
        &cancellation,
    )
    .expect("the viewer degrades the same way");
    assert_eq!((viewer.width, viewer.height), (8640, 5760));
    assert_eq!(viewer.skipped, Some(CandidateSkip::Unreadable));
    // Inspection reads the largest image without probing anything, so nothing is skipped.
    assert_eq!(
        extract_embedded_jpeg(&provider, &file, &cancellation)
            .unwrap()
            .skipped,
        None
    );
}
#[test]
fn embedded_preview_reads_non_seekable_and_range_providers() {
    let jpeg = [
        0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xc0, 0, 11, 8, 0, 2, 0, 3, 1, 1, 17, 0, 0xff,
        0xda, 0, 8, 1, 1, 0, 0, 63, 0, 0, 0xff, 0xd9,
    ];
    let synthetic_tiff = |offset: u32, length: u32, jpeg: &[u8]| {
        let mut bytes = b"II\x2a\0\x08\0\0\0".to_vec();
        bytes.extend(2u16.to_le_bytes());
        for (tag, value) in [(0x0201u16, offset), (0x0202, length)] {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(4u16.to_le_bytes());
            bytes.extend(1u32.to_le_bytes());
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend(0u32.to_le_bytes());
        bytes.resize(64, 0);
        bytes.extend_from_slice(jpeg);
        bytes
    };
    let bytes = synthetic_tiff(64, jpeg.len() as u32, &jpeg);
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let cancellation = CancellationToken::default();
    for range_read in [false, true] {
        let mut provider = MockProvider::new(vec![("photo.ARW", &bytes)]);
        provider.capabilities.range_read = range_read;
        let file = provider
            .resolve_file(&provider.folder, &locator, &cancellation)
            .unwrap();
        let preview = extract_embedded_jpeg(&provider, &file, &cancellation).unwrap();
        assert_eq!((preview.width, preview.height), (3, 2));
        assert_eq!(preview.jpeg, jpeg);
    }

    // A length tag past the end of the file is refused, but the complete JPEG stream that is
    // really there is found by the head scan (owner decision 2026-11-18).
    let overlong = synthetic_tiff(64, jpeg.len() as u32 + 1, &jpeg);
    let provider = MockProvider::new(vec![("photo.ARW", &overlong)]);
    let file = provider
        .resolve_file(&provider.folder, &locator, &cancellation)
        .unwrap();
    assert_eq!(
        extract_embedded_jpeg(&provider, &file, &cancellation)
            .unwrap()
            .jpeg,
        jpeg
    );
    let not_a_jpeg = synthetic_tiff(
        64,
        jpeg.len() as u32,
        b"not a JPEG payload with enough bytes",
    );
    let provider = MockProvider::new(vec![("photo.ARW", &not_a_jpeg)]);
    let file = provider
        .resolve_file(&provider.folder, &locator, &cancellation)
        .unwrap();
    assert!(matches!(
        extract_embedded_jpeg(&provider, &file, &cancellation),
        Err(PreviewError::InvalidCandidate)
    ));
    // The tag points past what a non-seekable provider may skip to, but the bounded head
    // scan reads sequentially and still finds the complete JPEG (owner decision 2026-11-18).
    let oversized_offset = synthetic_tiff(17 * 1024 * 1024, jpeg.len() as u32, &jpeg);
    let mut provider = MockProvider::new(vec![("photo.ARW", &oversized_offset)]);
    provider.report_size = false;
    let file = provider
        .resolve_file(&provider.folder, &locator, &cancellation)
        .unwrap();
    assert_eq!(
        extract_embedded_jpeg(&provider, &file, &cancellation)
            .unwrap()
            .jpeg,
        jpeg
    );
    let truncated = synthetic_tiff(64, jpeg.len() as u32 + 1, &jpeg);
    let mut provider = MockProvider::new(vec![("photo.ARW", &truncated)]);
    provider.report_size = false;
    let file = provider
        .resolve_file(&provider.folder, &locator, &cancellation)
        .unwrap();
    assert!(matches!(
        extract_embedded_jpeg(&provider, &file, &cancellation),
        Err(PreviewError::Truncated)
    ));
    let mut two_candidates = b"II\x2a\0\x08\0\0\0".to_vec();
    for (offset, length, next_ifd) in [(200u32, 60u32, 38u32), (96, jpeg.len() as u32, 0)] {
        two_candidates.extend(2u16.to_le_bytes());
        for (tag, value) in [(0x0201u16, offset), (0x0202, length)] {
            two_candidates.extend(tag.to_le_bytes());
            two_candidates.extend(4u16.to_le_bytes());
            two_candidates.extend(1u32.to_le_bytes());
            two_candidates.extend(value.to_le_bytes());
        }
        two_candidates.extend(next_ifd.to_le_bytes());
    }
    two_candidates.resize(96, 0);
    two_candidates.extend(jpeg);
    let mut provider = MockProvider::new(vec![("photo.ARW", &two_candidates)]);
    provider.report_size = false;
    let file = provider
        .resolve_file(&provider.folder, &locator, &cancellation)
        .unwrap();
    assert_eq!(
        extract_embedded_jpeg(&provider, &file, &cancellation)
            .unwrap()
            .jpeg,
        jpeg
    );
    assert!(
        extract_embedded_jpeg_for(&provider, &file, PreviewPurpose::LargestOnly, &cancellation)
            .is_err(),
        "the unreadable largest image must not be replaced by the smaller JPEG"
    );
    let provider = MockProvider::new(vec![("photo.ARW", &bytes)]);
    let file = provider
        .resolve_file(&provider.folder, &locator, &cancellation)
        .unwrap();
    cancellation.cancel();
    assert!(matches!(
        extract_embedded_jpeg(&provider, &file, &cancellation),
        Err(PreviewError::Provider(ProviderError::Cancelled))
    ));
    provider.revoke_permissions();
    assert!(matches!(
        extract_embedded_jpeg(&provider, &file, &CancellationToken::default()),
        Err(PreviewError::Provider(ProviderError::PermissionDenied))
    ));
}

#[test]
#[ignore = "requires the owner's private Sony ARW samples"]
fn provider_scan_registers_six_arws_and_preserves_a_decision_after_restart() {
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples");
    let filenames = [
        "2026-02-26_14-59-40_DSC08971.ARW",
        "2026-02-26_14-59-40_DSC08972.ARW",
        "2026-02-26_15-06-02_DSC09124.ARW",
        "2026-02-26_15-09-50_DSC09246.ARW",
        "DSC08991.ARW",
        "DSC09006.ARW",
    ];
    let prefixes: Vec<_> = filenames
        .iter()
        .map(|filename| {
            let mut prefix = Vec::new();
            File::open(samples.join(filename))
                .unwrap()
                .take(512 * 1024 + 1)
                .read_to_end(&mut prefix)
                .unwrap();
            (*filename, prefix)
        })
        .collect();
    let provider = MockProvider::new(
        prefixes
            .iter()
            .map(|(filename, prefix)| (*filename, prefix.as_slice()))
            .collect(),
    );
    let directory = ScratchDirectory::new();
    let path = directory.0.join("local.db");
    let mut database = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    database.bind_folder(b"fixture-folder").unwrap();
    let cancellation = CancellationToken::default();
    let mut scan = FolderScan::new(&provider, &provider.folder);
    let mut first_key = None;
    let mut count = 0;
    loop {
        let page = scan.next_page(&cancellation).unwrap();
        for entry in page.entries {
            let EntryRef::File(file) = entry.reference else {
                panic!("expected only ARW files");
            };
            let metadata = read_provider_metadata(&provider, &file, &cancellation).unwrap();
            let outcome = database
                .observe_photo(&entry.locator, &metadata, None)
                .unwrap();
            let ObservationOutcome::Inserted {
                metadata_hash,
                ambiguous: false,
            } = outcome
            else {
                panic!("unexpected registration: {outcome:?}");
            };
            if count == 0 {
                database
                    .edit_photo(&metadata_hash, &entry.locator, PhotoDecision::Rating(4))
                    .unwrap();
                first_key = Some(metadata_hash);
            }
            count += 1;
        }
        if page.complete {
            break;
        }
    }
    assert_eq!(count, 6);
    drop(database);

    let mut reopened = LocalDatabase::open(&path, SqliteDurability::Full).unwrap();
    reopened.bind_folder(b"fixture-folder").unwrap();
    assert_eq!(
        reopened
            .edit_photo(
                &first_key.unwrap(),
                &RelativeLocator::new(vec![filenames[0].into()]).unwrap(),
                PhotoDecision::Rating(4),
            )
            .unwrap(),
        EditOutcome::Unchanged
    );
    let mut scan = FolderScan::new(&provider, &provider.folder);
    let page = scan.next_page(&cancellation).unwrap();
    assert!(page.complete);
    for entry in page.entries {
        let EntryRef::File(file) = entry.reference else {
            panic!("expected only ARW files");
        };
        let metadata = read_provider_metadata(&provider, &file, &cancellation).unwrap();
        assert!(matches!(
            reopened
                .observe_photo(&entry.locator, &metadata, None)
                .unwrap(),
            ObservationOutcome::Existing {
                ambiguous: false,
                ..
            }
        ));
    }
}
