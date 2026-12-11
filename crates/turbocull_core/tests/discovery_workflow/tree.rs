//! Folder-tree scans, metadata keys and limits, and provider read errors.

use super::*;

#[test]
fn folder_tree_scan_pages_nested_refs_and_keeps_root_cursor() {
    let provider = NestedProvider::new();
    let cancellation = CancellationToken::default();
    let mut scan = FolderTreeScan::new(&provider, &provider.root);
    let first = scan.next_page(&cancellation).unwrap();
    assert!(!first.complete);
    assert!(matches!(first.entries[0].reference, EntryRef::Folder(_)));
    let nested = scan.next_page(&cancellation).unwrap();
    assert!(!nested.complete);
    assert_eq!(nested.entries[0].locator.segments(), ["roll", "nested.ARW"]);
    let last = scan.next_page(&cancellation).unwrap();
    assert!(last.complete);
    assert_eq!(last.entries[0].locator.segments(), ["root.ARW"]);
    assert!(scan.next_page(&cancellation).unwrap().complete);

    let mut cancelled = FolderTreeScan::new(&provider, &provider.root);
    cancelled.next_page(&cancellation).unwrap();
    let cancellation = CancellationToken::default();
    cancellation.cancel();
    assert!(matches!(
        cancelled.next_page(&cancellation),
        Err(ProviderError::Cancelled)
    ));
}

#[test]
fn folder_tree_scan_rejects_invalid_child_paths_and_reference_cycles() {
    let cancellation = CancellationToken::default();
    let mut invalid = NestedProvider::new();
    invalid.invalid_child_path = true;
    let mut scan = FolderTreeScan::new(&invalid, &invalid.root);
    assert!(!scan.next_page(&cancellation).unwrap().complete);
    assert!(matches!(
        scan.next_page(&cancellation),
        Err(ProviderError::Partial(_))
    ));

    let mut cyclic = NestedProvider::new();
    cyclic.cycle_to_root = true;
    let mut scan = FolderTreeScan::new(&cyclic, &cyclic.root);
    assert!(!scan.next_page(&cancellation).unwrap().complete);
    assert!(!scan.next_page(&cancellation).unwrap().complete);
    assert!(matches!(
        scan.next_page(&cancellation),
        Err(ProviderError::Partial(_))
    ));
}

#[test]
fn valid_tiff_without_capture_tags_keeps_metadata_unknown() {
    let empty_tiff = [b'I', b'I', 42, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(
        read_tiff_metadata(empty_tiff.as_slice()).unwrap(),
        CameraMetadata::default()
    );
}

#[test]
fn metadata_keys_preserve_filename_field_boundaries_and_missing_evidence() {
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let other = RelativeLocator::new(vec!["other.ARW".into()]).unwrap();
    let mut metadata = CameraMetadata {
        model: Some("ILCE-1".into()),
        capture_time: Some("12".into()),
        capture_subsec: Some("3".into()),
        ..CameraMetadata::default()
    };
    let original = metadata_hash(&locator, &metadata).unwrap();
    assert_eq!(original.len(), 64);
    assert_eq!(metadata_hash(&locator, &metadata).unwrap(), original);
    assert_ne!(metadata_hash(&other, &metadata).unwrap(), original);

    metadata.capture_time = Some("1".into());
    metadata.capture_subsec = Some("23".into());
    assert_ne!(metadata_hash(&locator, &metadata).unwrap(), original);
    metadata.capture_time = Some("12".into());
    metadata.capture_subsec = None;
    assert_ne!(metadata_hash(&locator, &metadata).unwrap(), original);
    // Without a model or a capture time the key is a name key (owner decision 2026-11-18),
    // never equal to a full metadata key.
    metadata.model = None;
    let no_model = metadata_hash(&locator, &metadata).unwrap();
    assert_ne!(no_model, original);
    assert_ne!(metadata_hash(&other, &metadata).unwrap(), no_model);
    metadata.model = Some("ILCE-1".into());
    metadata.capture_time = None;
    let no_time = metadata_hash(&locator, &metadata).unwrap();
    assert_ne!(no_time, no_model);
    assert_ne!(
        metadata_hash(&locator, &CameraMetadata::default()).unwrap(),
        no_time
    );
    assert!(metadata.is_name_keyed());
}

#[test]
fn metadata_limit_distinguishes_truncated_input_from_invalid_input() {
    let bytes = vec![0; 512 * 1024 + 1];
    assert!(matches!(
        read_tiff_metadata(&bytes[..512 * 1024]),
        Err(MetadataError::Invalid(_))
    ));
    assert!(matches!(
        read_tiff_metadata(bytes.as_slice()),
        Err(MetadataError::LimitExceeded)
    ));
}

#[test]
fn provider_read_propagates_cancellation_and_permission_loss() {
    let provider = MockProvider::new(vec![("test.ARW", b"invalid")]);
    let locator = RelativeLocator::new(vec!["test.ARW".into()]).unwrap();
    let cancellation = CancellationToken::default();
    let file = provider
        .resolve_file(&provider.folder, &locator, &cancellation)
        .unwrap();

    cancellation.cancel();
    assert!(matches!(
        read_provider_metadata(&provider, &file, &cancellation),
        Err(DiscoveryError::Provider(ProviderError::Cancelled))
    ));

    provider.revoke_permissions();
    assert!(matches!(
        read_provider_metadata(&provider, &file, &CancellationToken::default()),
        Err(DiscoveryError::Provider(ProviderError::PermissionDenied))
    ));
}
