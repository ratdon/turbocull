mod support;

use std::num::NonZeroUsize;

use support::MockProvider;
use turbocull_core::discovery::FolderScan;
use turbocull_core::filesystem::{
    EntryRef, FileRef, FileSystemProvider, ProviderError, ProviderId, RelativeLocator, StagedFile,
};
use turbocull_core::jobs::CancellationToken;

#[test]
fn limited_pages_resolve_and_stream_without_optional_capabilities() {
    let provider = MockProvider::new(vec![("one.ARW", b"abc"), ("two.ARW", b"def")]);
    let cancellation = CancellationToken::default();
    let first = provider
        .list_page(
            &provider.folder,
            None,
            NonZeroUsize::new(1).unwrap(),
            &cancellation,
        )
        .unwrap();
    assert_eq!(first.entries.len(), 1);
    assert_eq!(first.entries[0].display_name, "one.ARW");
    assert_eq!(
        provider
            .stable_folder_id(&provider.folder, &cancellation)
            .unwrap(),
        None
    );
    let next = first.next.unwrap();
    let second = provider
        .list_page(
            &provider.folder,
            Some(&next),
            NonZeroUsize::new(1).unwrap(),
            &cancellation,
        )
        .unwrap();
    assert_eq!(second.entries.len(), 1);
    assert_eq!(second.entries[0].display_name, "two.ARW");
    assert!(second.next.is_none());

    let locator = RelativeLocator::new(vec!["one.ARW".into()]).unwrap();
    let file = provider
        .resolve_file(&provider.folder, &locator, &cancellation)
        .unwrap();
    assert_eq!(first.entries[0].reference, EntryRef::File(file.clone()));
    assert_eq!(
        provider.metadata(&file, &cancellation).unwrap().size_bytes,
        Some(3)
    );
    let mut stream = provider.open_read(&file, &cancellation).unwrap();
    let mut buffer = [0; 2];
    assert_eq!(stream.read_chunk(&mut buffer, &cancellation).unwrap(), 2);
    assert_eq!(buffer, *b"ab");
    assert_eq!(
        stream.seek_to(0, &cancellation),
        Err(ProviderError::Unsupported("seek"))
    );
    assert_eq!(stream.read_chunk(&mut buffer, &cancellation).unwrap(), 1);
    assert_eq!(buffer[0], b'c');
    assert_eq!(stream.read_chunk(&mut buffer, &cancellation).unwrap(), 0);
    assert_eq!(
        provider.read_range(&file, 0, &mut buffer, &cancellation),
        Err(ProviderError::Unsupported("range_read"))
    );
}

#[test]
fn large_folders_page_past_a_single_byte_cursor() {
    let photos = vec![("photo.ARW", b"x".as_slice()); 300];
    let provider = MockProvider::new(photos);
    let cancellation = CancellationToken::default();
    let mut cursor = None;
    let mut total = 0;
    loop {
        let page = provider
            .list_page(
                &provider.folder,
                cursor.as_ref(),
                NonZeroUsize::new(128).unwrap(),
                &cancellation,
            )
            .unwrap();
        total += page.entries.len();
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(total, 300);
}

#[test]
fn folder_scan_yields_bounded_pages_and_never_finishes_after_permission_loss() {
    let provider = MockProvider::new(vec![("photo.ARW", b"x".as_slice()); 300]);
    let cancellation = CancellationToken::default();
    let mut scan = FolderScan::new(&provider, &provider.folder);
    let first = scan.next_page(&cancellation).unwrap();
    assert_eq!(first.entries.len(), 128);
    assert!(!first.complete);
    let second = scan.next_page(&cancellation).unwrap();
    assert_eq!(second.entries.len(), 128);
    assert!(!scan.is_complete());
    let last = scan.next_page(&cancellation).unwrap();
    assert_eq!(last.entries.len(), 44);
    assert!(last.complete);
    assert!(scan.is_complete());

    let another = MockProvider::new(vec![("one.ARW", b"a"), ("two.ARW", b"b")]);
    let mut interrupted = FolderScan::new(&another, &another.folder);
    another.revoke_permissions();
    assert!(matches!(
        interrupted.next_page(&cancellation),
        Err(ProviderError::PermissionDenied)
    ));
    assert!(!interrupted.is_complete());
}

#[test]
fn cancellation_and_revocation_interrupt_an_open_stream() {
    let provider = MockProvider::new(vec![("one.ARW", b"abc")]);
    let cancellation = CancellationToken::default();
    let file = provider
        .resolve_file(
            &provider.folder,
            &RelativeLocator::new(vec!["one.ARW".into()]).unwrap(),
            &cancellation,
        )
        .unwrap();
    let mut stream = provider.open_read(&file, &cancellation).unwrap();
    provider.revoke_permissions();
    assert_eq!(
        stream.read_chunk(&mut [0; 2], &cancellation),
        Err(ProviderError::PermissionDenied)
    );
    assert!(matches!(
        provider.list_page(
            &provider.folder,
            None,
            NonZeroUsize::new(1).unwrap(),
            &cancellation
        ),
        Err(ProviderError::PermissionDenied)
    ));
    cancellation.cancel();
    assert_eq!(
        stream.read_chunk(&mut [0; 2], &cancellation),
        Err(ProviderError::Cancelled)
    );
}

#[test]
fn foreign_and_malformed_references_do_not_address_a_different_file() {
    let provider = MockProvider::new(vec![("one.ARW", b"abc")]);
    let cancellation = CancellationToken::default();
    let foreign = FileRef::new(ProviderId(2), vec![1]).unwrap();
    assert_eq!(
        provider.metadata(&foreign, &cancellation),
        Err(ProviderError::InvalidReference)
    );
    let invalid = FileRef::new(provider.id(), 0_u64.to_le_bytes().to_vec()).unwrap();
    assert_eq!(
        provider.metadata(&invalid, &cancellation),
        Err(ProviderError::InvalidReference)
    );
}

#[test]
fn read_only_provider_refuses_mutations_without_touching_source() {
    let provider = MockProvider::new(vec![("one.ARW", b"original")]);
    let cancellation = CancellationToken::default();
    let destination = RelativeLocator::new(vec!["new.ARW".into()]).unwrap();
    assert!(!provider.capabilities().write);
    assert!(!provider.capabilities().atomic_publish);
    assert!(matches!(
        provider.begin_write(&provider.folder, &destination, &cancellation),
        Err(ProviderError::Unsupported("write"))
    ));
    let staged = StagedFile::new(provider.id(), vec![1]).unwrap();
    assert_eq!(
        provider.publish_no_replace(staged, &destination, &cancellation),
        Err(ProviderError::Unsupported("publish"))
    );
    let source = provider
        .resolve_file(
            &provider.folder,
            &RelativeLocator::new(vec!["one.ARW".into()]).unwrap(),
            &cancellation,
        )
        .unwrap();
    assert_eq!(
        provider.remove(&source, &cancellation),
        Err(ProviderError::Unsupported("remove"))
    );
    assert_eq!(
        provider
            .metadata(&source, &cancellation)
            .unwrap()
            .size_bytes,
        Some(8)
    );
}
