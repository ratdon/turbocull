//! The native provider: listing, cursors, nested folders and refused entries.

use super::*;

#[cfg(target_os = "linux")]
#[test]
fn non_utf8_filename_aborts_scan_without_marking_retained_decisions_missing() {
    use std::os::unix::ffi::OsStringExt;

    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    let original = synthetic_arw_header();
    fs::write(folder.join("photo.ARW"), &original).unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    owner
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let locator = RelativeLocator::new(vec!["photo.ARW".into()]).unwrap();
    let key = metadata_hash(&locator, &read_tiff_metadata(original.as_slice()).unwrap()).unwrap();
    owner
        .edit_photo(&key, &locator, PhotoDecision::Rating(5))
        .unwrap();
    fs::rename(folder.join("photo.ARW"), root.0.join("retained.ARW")).unwrap();
    let unrepresentable = folder.join(std::ffi::OsString::from_vec(b"non-utf8-\xff.ARW".to_vec()));
    fs::write(&unrepresentable, b"untouched").unwrap();
    assert!(matches!(
        owner.discover_root_arws(&CancellationToken::default(), |_| {}),
        Err(FolderSessionError::Provider(ProviderError::Partial(_)))
    ));
    let connection = rusqlite::Connection::open(owner.local_state_path()).unwrap();
    let retained: bool = connection
        .query_row(
            "SELECT rating = 5 AND presence_state = 'present' AND portable_generation = 2
         FROM photos CROSS JOIN local_state",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(retained);
    assert_eq!(fs::read(&unrepresentable).unwrap(), b"untouched");
    assert_eq!(fs::read(root.0.join("retained.ARW")).unwrap(), original);
}

#[test]
fn native_provider_pages_and_rechecks_files_under_the_owned_folder() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    for index in 0..130 {
        fs::write(folder.join(format!("photo-{index:03}.ARW")), b"abc").unwrap();
    }
    fs::create_dir(folder.join("subfolder")).unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let provider = owner.read_only_provider().unwrap();
    let provider_folder = provider.root();
    let cancellation = CancellationToken::default();
    let mut scan = FolderScan::new(&provider, &provider_folder);
    let mut files = 0;
    let mut folders = 0;
    let mut first = None;
    loop {
        let page = scan.next_page(&cancellation).unwrap();
        assert!(page.entries.len() <= 128);
        for entry in page.entries {
            match entry.reference {
                EntryRef::File(file) => {
                    files += 1;
                    if entry.display_name == "photo-000.ARW" {
                        first = Some(file);
                    }
                }
                EntryRef::Folder(_) => folders += 1,
            }
        }
        if page.complete {
            break;
        }
    }
    assert_eq!((files, folders), (130, 1));
    let first = first.unwrap();
    assert_eq!(
        provider.metadata(&first, &cancellation).unwrap().size_bytes,
        Some(3)
    );
    let mut stream = provider.open_read(&first, &cancellation).unwrap();
    let mut buffer = [0; 2];
    assert_eq!(stream.read_chunk(&mut buffer, &cancellation).unwrap(), 2);
    assert_eq!(&buffer, b"ab");
    stream.seek_to(0, &cancellation).unwrap();
    assert_eq!(stream.read_chunk(&mut buffer, &cancellation).unwrap(), 2);
    assert_eq!(&buffer, b"ab");
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_eq!(
        stream.read_chunk(&mut buffer, &cancelled),
        Err(ProviderError::Cancelled)
    );

    fs::rename(folder.join("photo-000.ARW"), folder.join("original.ARW")).unwrap();
    fs::write(folder.join("photo-000.ARW"), b"xyz").unwrap();
    assert_eq!(
        provider.metadata(&first, &cancellation),
        Err(ProviderError::InvalidReference)
    );
    assert_eq!(fs::read(folder.join("original.ARW")).unwrap(), b"abc");
    drop(stream);
    fs::rename(&folder, root.0.join("old-photos")).unwrap();
    fs::create_dir(&folder).unwrap();
    assert!(matches!(
        provider.list_page(
            &provider_folder,
            None,
            std::num::NonZeroUsize::new(1).unwrap(),
            &cancellation
        ),
        Err(ProviderError::Partial(_))
    ));
}

#[test]
fn native_provider_pages_nested_files_without_losing_the_root_cursor() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir_all(folder.join("roll/day")).unwrap();
    for index in 0..130 {
        fs::write(folder.join(format!("photo-{index:03}.ARW")), b"root").unwrap();
    }
    fs::write(folder.join("roll/day/nested.ARW"), b"nested").unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let provider = owner.read_only_provider().unwrap();
    let cancellation = CancellationToken::default();
    let mut scan = FolderTreeScan::new(&provider, &provider.root());
    let mut files = 0;
    let mut nested = None;
    let mut roll = None;
    loop {
        let page = scan.next_page(&cancellation).unwrap();
        assert!(page.entries.len() <= 128);
        for entry in page.entries {
            match entry.reference {
                EntryRef::File(file) => {
                    files += 1;
                    if entry.locator.segments() == ["roll", "day", "nested.ARW"] {
                        nested = Some(file);
                    }
                }
                EntryRef::Folder(folder) if entry.locator.segments() == ["roll"] => {
                    roll = Some(folder);
                }
                EntryRef::Folder(_) => {}
            }
        }
        if page.complete {
            break;
        }
    }
    assert_eq!(files, 131);
    let nested = nested.unwrap();
    assert_eq!(
        provider
            .metadata(&nested, &cancellation)
            .unwrap()
            .size_bytes,
        Some(6)
    );
    let mut stream = provider.open_read(&nested, &cancellation).unwrap();
    let mut bytes = [0; 6];
    assert_eq!(stream.read_chunk(&mut bytes, &cancellation).unwrap(), 6);
    assert_eq!(&bytes, b"nested");
    assert_eq!(
        fs::read(folder.join("roll/day/nested.ARW")).unwrap(),
        b"nested"
    );

    let limit = std::num::NonZeroUsize::new(1).unwrap();
    let root_page = provider
        .list_page(&provider.root(), None, limit, &cancellation)
        .unwrap();
    let root_cursor = root_page.next.unwrap();
    let child_page = provider
        .list_page(&roll.unwrap(), None, limit, &cancellation)
        .unwrap();
    assert_eq!(child_page.entries[0].locator.segments(), ["roll", "day"]);
    assert!(
        provider
            .list_page(&provider.root(), Some(&root_cursor), limit, &cancellation)
            .is_ok()
    );
}

#[test]
fn parent_and_child_sessions_scan_only_their_owned_directory() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    let child = folder.join("roll");
    let locks = root.0.join("locks");
    fs::create_dir_all(&child).unwrap();
    let original = synthetic_arw_header();
    fs::write(folder.join("root.ARW"), &original).unwrap();
    fs::write(child.join("child.ARW"), &original).unwrap();
    let mut parent_owner = FolderSession::open_in(&folder, &locks).unwrap();
    let mut child_owner = FolderSession::open_in(&child, &locks).unwrap();
    parent_owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    child_owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert_ne!(
        parent_owner.local_state_path(),
        child_owner.local_state_path()
    );
    let cancellation = CancellationToken::default();
    assert_eq!(
        parent_owner
            .discover_root_arws(&cancellation, |_| {})
            .unwrap()
            .inserted,
        1
    );
    assert_eq!(
        child_owner
            .discover_root_arws(&cancellation, |_| {})
            .unwrap()
            .inserted,
        1
    );
    let locator = RelativeLocator::new(vec!["child.ARW".into()]).unwrap();
    let key = metadata_hash(&locator, &read_tiff_metadata(original.as_slice()).unwrap()).unwrap();
    child_owner
        .edit_photo(&key, &locator, PhotoDecision::Rating(4))
        .unwrap();
    let nested = RelativeLocator::new(vec!["roll".into(), "child.ARW".into()]).unwrap();
    let provider = parent_owner.read_only_provider().unwrap();
    let file = provider
        .resolve_file(&provider.root(), &nested, &cancellation)
        .unwrap();
    let version = provider
        .metadata(&file, &cancellation)
        .unwrap()
        .version
        .unwrap();
    drop(provider);
    let parent_state = rusqlite::Connection::open(parent_owner.local_state_path()).unwrap();
    parent_state
        .execute(
            "INSERT INTO photos (metadata_hash, relative_path, rating, created_at, updated_at)
             VALUES (?1, 'roll/child.ARW', 4, 10, 20)",
            [&key],
        )
        .unwrap();
    parent_state
        .execute(
            "INSERT INTO local_photo_versions (relative_path, version)
             VALUES ('roll/child.ARW', ?1)",
            [&version],
        )
        .unwrap();
    assert!(matches!(
        parent_owner.edit_photo(&key, &nested, PhotoDecision::Rating(5)),
        Err(FolderSessionError::Provider(ProviderError::Unsupported(_)))
    ));
    let connection = rusqlite::Connection::open(child_owner.local_state_path()).unwrap();
    let rating: u8 = connection
        .query_row(
            "SELECT rating FROM photos WHERE relative_path = 'child.ARW'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rating, 4);
    let parent_rating: u8 = parent_state
        .query_row(
            "SELECT rating FROM photos WHERE relative_path = 'roll/child.ARW'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(parent_rating, 4);
    assert_eq!(fs::read(child.join("child.ARW")).unwrap(), original);
}

#[test]
fn native_provider_rejects_a_cursor_from_an_earlier_listing() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("first.ARW"), b"a").unwrap();
    fs::write(folder.join("second.ARW"), b"b").unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let provider = owner.read_only_provider().unwrap();
    let provider_folder = provider.root();
    let cancellation = CancellationToken::default();
    let limit = std::num::NonZeroUsize::new(1).unwrap();
    let first = provider
        .list_page(&provider_folder, None, limit, &cancellation)
        .unwrap();
    let stale = first.next.unwrap();
    let restarted = provider
        .list_page(&provider_folder, None, limit, &cancellation)
        .unwrap();
    assert!(restarted.next.is_some());
    assert_eq!(
        provider.list_page(&provider_folder, Some(&stale), limit, &cancellation),
        Err(ProviderError::InvalidReference)
    );
}

#[cfg(unix)]
#[test]
fn native_provider_refuses_symlinked_photo_entries() {
    let root = TestDirectory::new();
    let folder = root.0.join("photos");
    fs::create_dir(&folder).unwrap();
    let outside = root.0.join("outside.ARW");
    fs::write(&outside, b"private").unwrap();
    std::os::unix::fs::symlink(&outside, folder.join("linked.ARW")).unwrap();
    let mut owner = FolderSession::open_in(&folder, &root.0.join("locks")).unwrap();
    owner
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let provider = owner.read_only_provider().unwrap();
    let cancellation = CancellationToken::default();
    let locator = RelativeLocator::new(vec!["linked.ARW".into()]).unwrap();
    assert_eq!(
        provider.resolve_file(&provider.root(), &locator, &cancellation),
        Err(ProviderError::InvalidReference)
    );
    let outside_folder = root.0.join("outside");
    fs::create_dir(&outside_folder).unwrap();
    fs::write(outside_folder.join("private.ARW"), b"private").unwrap();
    std::os::unix::fs::symlink(&outside_folder, folder.join("linked-folder")).unwrap();
    let nested = RelativeLocator::new(vec!["linked-folder".into(), "private.ARW".into()]).unwrap();
    assert!(matches!(
        provider.resolve_file(&provider.root(), &nested, &cancellation),
        Err(ProviderError::Partial(_))
    ));
    let provider_folder = provider.root();
    let mut scan = FolderScan::new(&provider, &provider_folder);
    assert!(matches!(
        scan.next_page(&cancellation),
        Err(ProviderError::Partial(_))
    ));
    assert!(!scan.is_complete());
    assert_eq!(fs::read(&outside).unwrap(), b"private");
    assert_eq!(
        fs::read(outside_folder.join("private.ARW")).unwrap(),
        b"private"
    );
}
