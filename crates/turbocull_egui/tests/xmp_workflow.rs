use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use turbocull_core::db::PhotoDecision;
use turbocull_core::filesystem::RelativeLocator;
use turbocull_core::jobs::CancellationToken;
use turbocull_core::naming::NameTemplate;
use turbocull_core::review::PhotoRecordKey;
use turbocull_core::settings::SqliteDurability;
use turbocull_core::transfer::{CollisionPolicy, TransferKind};
use turbocull_core::xmp::{SidecarRating, read_rating};
use turbocull_egui::platform::transfer::TransferOptions;
use turbocull_egui::platform::xmp::{XmpExportReport, XmpPurgeReport};
use turbocull_egui::platform::{FolderSession, FolderSessionError, LocalStateAccess};
use turbocull_egui::summaries::xmp_purge_summary;

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "turbocull-xmp-{}-{}",
            std::process::id(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed),
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("photos")).unwrap();
        Self(path)
    }

    fn folder(&self) -> PathBuf {
        self.0.join("photos")
    }

    fn locks(&self) -> PathBuf {
        self.0.join("locks")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn arw(second: u8) -> Vec<u8> {
    let capture = format!("2026:09:29 12:00:{second:02}\0");
    let mut bytes = b"II\x2a\0\x08\0\0\0".to_vec();
    bytes.extend(2u16.to_le_bytes());
    for (tag, format, count, value) in [
        (0x0110u16, 2u16, 4u32, *b"cam\0"),
        (0x8769, 4, 1, 38u32.to_le_bytes()),
    ] {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(format.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        bytes.extend(value);
    }
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(0x9003u16.to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(20u32.to_le_bytes());
    bytes.extend(56u32.to_le_bytes());
    bytes.extend(0u32.to_le_bytes());
    bytes.extend(capture.as_bytes());
    bytes.resize(bytes.len() + 64, 0xa5);
    bytes
}

const LIGHTROOM: &str = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Adobe XMP Core\">
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">
  <rdf:Description rdf:about=\"\"
    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"
    xmlns:crs=\"http://ns.adobe.com/camera-raw-settings/1.0/\"
   xmp:Rating=\"1\"
   crs:Exposure2012=\"+0.35\"/>
 </rdf:RDF>
</x:xmpmeta>
";

/// Opens `names` (synthetic ARWs, one second apart) and rates them in order.
fn rated_folder(scratch: &Scratch, photos: &[(&str, u8)]) -> (FolderSession, Vec<PhotoRecordKey>) {
    let (mut session, keys) = scanned_folder(scratch, photos.iter().map(|(name, _)| *name));
    for (name, rating) in photos {
        let key = keys.iter().find(|key| key.relative_path == *name).unwrap();
        rate(&mut session, key, *rating);
    }
    (session, keys)
}

fn scanned_folder<'a>(
    scratch: &Scratch,
    names: impl IntoIterator<Item = &'a str>,
) -> (FolderSession, Vec<PhotoRecordKey>) {
    for (index, name) in names.into_iter().enumerate() {
        fs::write(scratch.folder().join(name), arw(index as u8 + 1)).unwrap();
    }
    let mut session = FolderSession::open_in(&scratch.folder(), &scratch.locks()).unwrap();
    session
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let keys: Vec<PhotoRecordKey> = session
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .map(|photo| PhotoRecordKey {
            metadata_hash: photo.metadata_hash,
            relative_path: photo.relative_path,
        })
        .collect();
    (session, keys)
}

fn rate(session: &mut FolderSession, key: &PhotoRecordKey, rating: u8) {
    session
        .edit_photo(
            &key.metadata_hash,
            &RelativeLocator::new(vec![key.relative_path.clone()]).unwrap(),
            PhotoDecision::Rating(rating),
        )
        .unwrap();
}

fn export(session: &mut FolderSession, keys: &[PhotoRecordKey]) -> XmpExportReport {
    session
        .export_ratings_to_xmp(keys, true, &CancellationToken::default(), |_| {})
        .unwrap()
}

fn purge(session: &mut FolderSession, keys: &[PhotoRecordKey]) -> XmpPurgeReport {
    session
        .purge_xmp(keys, true, &CancellationToken::default(), |_| {})
        .unwrap()
}

fn rating_in(folder: &Path, name: &str) -> SidecarRating {
    read_rating(&fs::read_to_string(folder.join(name)).unwrap()).unwrap()
}

#[test]
fn export_writes_only_ratings_and_purge_removes_only_untouched_owned_sidecars() {
    let scratch = Scratch::new();
    let folder = scratch.folder();
    fs::write(folder.join("A.JPG"), b"companion jpeg").unwrap();
    fs::write(folder.join("B.xmp"), LIGHTROOM).unwrap();
    fs::write(folder.join("F.xmp"), b"<x:xmpmeta><unclosed>").unwrap();
    fs::write(folder.join(".turbocull-xmp-old-0.tmp"), b"left by a crash").unwrap();
    let (mut session, keys) = rated_folder(
        &scratch,
        &[
            ("A.ARW", 4),
            ("B.ARW", 0),
            ("F.ARW", 3),
            ("G.ARW", 5),
            ("K.ARW", 2),
        ],
    );
    let images: Vec<(String, Vec<u8>)> = ["A.ARW", "A.JPG", "B.ARW", "F.ARW", "G.ARW"]
        .iter()
        .map(|name| (name.to_string(), fs::read(folder.join(name)).unwrap()))
        .collect();
    let mut changed_k = fs::read(folder.join("K.ARW")).unwrap();
    changed_k.push(0);
    fs::write(folder.join("K.ARW"), changed_k).unwrap();

    assert!(matches!(
        session.export_ratings_to_xmp(&keys, false, &CancellationToken::default(), |_| {}),
        Err(FolderSessionError::ReadOnlySource)
    ));
    assert!(!folder.join("A.xmp").exists());

    let report = export(&mut session, &keys);
    assert_eq!(report.created, ["A.xmp", "G.xmp"]);
    assert_eq!(report.updated, ["B.xmp"]);
    let failed: Vec<&str> = report
        .failed
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(failed, ["F.ARW", "K.ARW"]);
    assert!(
        report.failed[0].1.contains("not valid XMP"),
        "{:?}",
        report.failed
    );
    assert!(report.failed[1].1.contains("changed since the last scan"));
    assert!(!folder.join("K.xmp").exists());
    assert!(!folder.join(".turbocull-xmp-old-0.tmp").exists());
    assert_eq!(rating_in(&folder, "A.xmp"), SidecarRating::Valid(4));
    // An intentional zero replaces the old star; the new format also adds xmp:Pick and turbocull:updated_at.
    let b_xmp = fs::read_to_string(folder.join("B.xmp")).unwrap();
    assert!(b_xmp.contains("xmp:Rating=\"0\""));
    assert!(b_xmp.contains("xmp:Pick=\"0\""));
    assert!(b_xmp.contains("turbocull:updated_at=\""));
    assert!(b_xmp.contains("crs:Exposure2012=\"+0.35\""));
    assert_eq!(
        fs::read(folder.join("F.xmp")).unwrap(),
        b"<x:xmpmeta><unclosed>"
    );
    for (name, bytes) in &images {
        assert_eq!(&fs::read(folder.join(name)).unwrap(), bytes, "{name}");
    }

    let again = export(&mut session, &keys[..2]);
    assert_eq!(again.unchanged, ["A.xmp", "B.xmp"]);
    assert!(again.created.is_empty() && again.updated.is_empty());

    // Another app edits A.xmp after TurboCull wrote it: the rating is still updated in
    // place, but the file can no longer be purged.
    let edited = fs::read_to_string(folder.join("A.xmp")).unwrap() + "<!-- edited -->\n";
    fs::write(folder.join("A.xmp"), &edited).unwrap();
    rate(&mut session, &keys[0], 2);
    let report = export(&mut session, &keys[..1]);
    assert_eq!(
        (report.updated.as_slice(), report.revoked.as_slice()),
        (&["A.xmp".to_owned()][..], &["A.xmp".to_owned()][..])
    );
    let text = fs::read_to_string(folder.join("A.xmp")).unwrap();
    assert!(text.ends_with("<!-- edited -->\n"));
    assert_eq!(read_rating(&text), Ok(SidecarRating::Valid(2)));
    // A later matching export does not restore eligibility.
    rate(&mut session, &keys[0], 3);
    assert!(export(&mut session, &keys[..1]).revoked.is_empty());

    let report = purge(&mut session, &keys);
    assert_eq!(report.removed, ["G.xmp"]);
    // A.xmp: created by TurboCull, edited by another app, then re-exported (revoked
    // purge_eligible). Purge strips the marker and keeps the file in markers_removed.
    assert!(report.markers_removed.contains(&"A.xmp".to_owned()));
    // B.xmp: pre-existing sidecar, export added TurboCull marker. Database record
    // doesn't have created_by_turbocull=true, so purge strips marker → markers_removed.
    assert!(report.markers_removed.contains(&"B.xmp".to_owned()));
    // F.xmp: malformed sidecar, not created by TurboCull. Kept with error.
    assert!(
        report
            .kept
            .iter()
            .any(|(name, reason)| name == "F.xmp" && reason.contains("not valid XMP"))
    );
    assert!(folder.join("A.xmp").exists() && folder.join("B.xmp").exists());
    assert!(!folder.join("G.xmp").exists());
    let ratings: Vec<u8> = session
        .reviewable_root_photos(None)
        .unwrap()
        .iter()
        .map(|photo| photo.rating)
        .collect();
    assert_eq!(ratings, [3, 0, 3, 5, 2]);

    // Recreated by a later export, then changed before a purge: kept and revoked.
    assert_eq!(export(&mut session, &keys[3..4]).created, ["G.xmp"]);
    fs::write(folder.join("G.xmp"), LIGHTROOM).unwrap();
    let report = purge(&mut session, &keys[3..4]);
    assert!(report.removed.is_empty());
    // G.xmp: created by TurboCull, content changed (LIGHTROOM overwrote it).
    // First purge revokes eligibility and keeps with "changed since TurboCull wrote it" in kept.
    assert!(report.kept.iter().any(
        |(name, reason)| name == "G.xmp" && reason.contains("changed since TurboCull wrote it")
    ));
    let report = purge(&mut session, &keys[3..4]);
    // Second purge: TurboCull still knows it created the file, but eligibility is revoked.
    assert!(report.kept.iter().any(
        |(name, reason)| name == "G.xmp" && reason.contains("no longer eligible for deletion")
    ));

    // Ownership records travel in the folder database.
    session
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    let published: i64 = rusqlite::Connection::open(folder.join(".turbocull.db"))
        .unwrap()
        .query_row(
            "SELECT count(*) FROM xmp_sidecars WHERE created_by_turbocull = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(published, 2);
}

#[test]
fn a_renamed_photo_takes_its_sidecar_but_not_its_purge_eligibility() {
    let scratch = Scratch::new();
    let folder = scratch.folder();
    let (mut session, keys) = rated_folder(&scratch, &[("A.ARW", 4), ("B.ARW", 1)]);
    assert_eq!(export(&mut session, &keys).created, ["A.xmp", "B.xmp"]);

    let report = session
        .rename_selection(
            &keys[..1],
            &NameTemplate::parse("trip_{name}").unwrap(),
            1,
            CollisionPolicy::Stop,
            &Default::default(),
            true,
            true,
            &turbocull_core::transfer::ExtensionChange::Keep,
            &turbocull_core::jobs::CancellationToken::default(),
            |_| {},
        )
        .unwrap();
    assert_eq!(
        report.renamed,
        [("A.ARW".to_owned(), "trip_A.ARW".to_owned())]
    );
    assert_eq!(rating_in(&folder, "trip_A.xmp"), SidecarRating::Valid(4));
    let renamed: Vec<PhotoRecordKey> = session
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .map(|photo| PhotoRecordKey {
            metadata_hash: photo.metadata_hash,
            relative_path: photo.relative_path,
        })
        .collect();

    let report = purge(&mut session, &renamed);
    assert_eq!(report.removed, ["B.xmp"]);
    // Rename does not carry the ownership record to the new name.
    assert!(report.markers_removed.is_empty());
    assert_eq!(report.kept[0].0, "trip_A.xmp");
    assert!(folder.join("trip_A.xmp").exists());

    // Cancelling stops before the next photo; a finished sidecar is kept.
    let cancellation = CancellationToken::default();
    let report = session
        .export_ratings_to_xmp(&renamed, true, &cancellation, |progress| {
            if progress.done == 0 {
                cancellation.cancel();
            }
        })
        .unwrap();
    assert!(report.cancelled);
    assert_eq!(report.created, ["B.xmp"]);
    assert!(report.updated.is_empty() && report.unchanged.is_empty());
    assert!(matches!(
        session.purge_xmp(&renamed, true, &cancellation, |_| {}),
        Err(FolderSessionError::Provider(_))
    ));
    assert!(folder.join("B.xmp").exists());
}

#[test]
fn a_moved_sidecar_is_never_purgeable_on_either_side() {
    let scratch = Scratch::new();
    let folder = scratch.folder();
    let (mut session, keys) = rated_folder(&scratch, &[("A.ARW", 5), ("B.ARW", 2)]);
    assert_eq!(export(&mut session, &keys).created, ["A.xmp", "B.xmp"]);
    let destination_folder = scratch.0.join("moved");
    fs::create_dir_all(&destination_folder).unwrap();
    let mut destination = FolderSession::open_in(&destination_folder, &scratch.locks()).unwrap();
    destination
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    let options = TransferOptions {
        kind: TransferKind::Move,
        policy: CollisionPolicy::Stop,
        choices: Default::default(),
        naming: None,
        sequence_start: 1,
        source_writes_allowed: true,
        destination_writes_allowed: true,
        buffer_bytes: 64 * 1024,
        sequence_numbers: None,
        sync_decisions_sidecars_companions: true,
        extension: turbocull_core::transfer::ExtensionChange::Keep,
        decisions: None,
    };
    let report = session
        .transfer_selection_to(
            &mut destination,
            &keys[..1],
            &options,
            &CancellationToken::default(),
            |_| {},
            |_| {}, // on_destination_unavailable
            || {},  // on_destination_available
        )
        .unwrap();
    assert_eq!(report.sources_removed, ["A.ARW"]);
    assert!(!folder.join("A.xmp").exists());
    assert_eq!(
        rating_in(&destination_folder, "A.xmp"),
        SidecarRating::Valid(5)
    );

    let moved: Vec<PhotoRecordKey> = destination
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .map(|photo| PhotoRecordKey {
            metadata_hash: photo.metadata_hash,
            relative_path: photo.relative_path,
        })
        .collect();
    let report = purge(&mut destination, &moved);
    assert!(report.removed.is_empty());
    // The destination database does not inherit ownership.
    assert!(report.markers_removed.is_empty());
    assert_eq!(report.kept[0].0, "A.xmp");
    // A sidecar that reappears at the source's old name is not purged either.
    fs::write(folder.join("A.ARW"), arw(1)).unwrap();
    fs::copy(destination_folder.join("A.xmp"), folder.join("A.xmp")).unwrap();
    session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    let report = purge(&mut session, &keys);
    assert_eq!(report.removed, ["B.xmp"]);
    // The source still has a record with revoked eligibility, so only the marker is removed.
    assert_eq!(report.markers_removed, ["A.xmp"]);
}

#[test]
fn purge_keeps_a_sidecar_byte_for_byte_when_ownership_is_missing() {
    let scratch = Scratch::new();
    let (mut session, keys) = scanned_folder(&scratch, ["A.ARW"]);
    // A sidecar from an earlier database still carries the marker, but not proof of creation.
    let path = scratch.folder().join("A.xmp");
    let original = turbocull_core::xmp::new_sidecar(4, true, 1);
    fs::write(&path, &original).unwrap();
    let rebuilt = session
        .rebuild_database_from_xmp(&keys, &CancellationToken::default(), |_| {})
        .unwrap();
    assert_eq!(rebuilt.decisions.imported, ["A.ARW"]);
    let without_marker = turbocull_core::xmp::without_marker(&original)
        .unwrap()
        .unwrap();
    for text in [&original, &without_marker] {
        fs::write(&path, text).unwrap();
        let report = purge(&mut session, &keys);
        assert!(report.removed.is_empty() && report.markers_removed.is_empty());
        assert_eq!(report.kept[0].0, "A.xmp");
        let (summary, _) = xmp_purge_summary(report);
        assert!(summary.contains("no ownership record in this database; sidecar left unchanged"));
        assert_eq!(&fs::read_to_string(&path).unwrap(), text);
    }
}

#[test]
fn import_applies_valid_sidecar_fields_independently_after_the_whole_read() {
    let scratch = Scratch::new();
    let folder = scratch.folder();
    let sidecars = [
        ("A.xmp", LIGHTROOM.to_string()),
        (
            "B.xmp",
            LIGHTROOM.replace("xmp:Rating=\"1\"", "xmp:Pick=\"1\""),
        ),
        ("D.xmp", "<x:xmpmeta><unclosed>".to_string()),
        (
            "E.xmp",
            LIGHTROOM.replace("xmp:Rating=\"1\"", "xmp:Rating=\"1\" xmp:Pick=\"-1\""),
        ),
        ("F.xmp", LIGHTROOM.replace("\"1\"", "\"5\"")),
    ];
    for (name, text) in &sidecars {
        fs::write(folder.join(name), text).unwrap();
    }
    let (mut session, keys) = rated_folder(
        &scratch,
        &[
            ("A.ARW", 2),
            ("B.ARW", 3),
            ("C.ARW", 4),
            ("D.ARW", 4),
            ("E.ARW", 1),
            ("F.ARW", 0),
        ],
    );
    session
        .edit_photo(
            &keys[0].metadata_hash,
            &RelativeLocator::new(vec!["A.ARW".into()]).unwrap(),
            PhotoDecision::Tagged(true),
        )
        .unwrap();
    let mut changed_f = fs::read(folder.join("F.ARW")).unwrap();
    changed_f.push(0);
    fs::write(folder.join("F.ARW"), changed_f).unwrap();
    let images: Vec<(String, Vec<u8>)> = ["A.ARW", "B.ARW", "C.ARW", "D.ARW", "E.ARW", "F.ARW"]
        .iter()
        .map(|name| (name.to_string(), fs::read(folder.join(name)).unwrap()))
        .collect();
    let ratings = |session: &FolderSession| -> Vec<(String, u8, bool)> {
        session
            .reviewable_root_photos(None)
            .unwrap()
            .into_iter()
            .map(|photo| (photo.relative_path, photo.rating, photo.tagged))
            .collect()
    };
    let before = ratings(&session);

    // Cancelling while reading applies nothing, even ratings already read.
    let cancellation = CancellationToken::default();
    let report = session
        .import_decisions_from_xmp(&keys, &cancellation, |progress| {
            if progress.done == 2 {
                cancellation.cancel();
            }
        })
        .unwrap();
    assert!(report.cancelled && report.imported.is_empty());
    assert_eq!(ratings(&session), before);

    let generation = session.sync_status().unwrap().generation;
    let report = session
        .import_decisions_from_xmp(&keys, &CancellationToken::default(), |_| {})
        .unwrap();
    assert!(!report.cancelled);
    assert_eq!(report.imported, ["A.ARW", "B.ARW"]);
    assert_eq!(report.unchanged, ["E.ARW"]);
    assert_eq!(report.no_decision, ["C.ARW"]);
    assert_eq!(
        report.unsupported_keep,
        [("E.xmp".to_string(), "-1".to_string())]
    );
    let failed: Vec<&str> = report
        .failed
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(failed, ["D.ARW", "F.ARW"]);
    assert!(report.failed[0].1.contains("not valid XMP"));
    assert!(report.failed[1].1.contains("changed since the last scan"));
    let status = session.sync_status().unwrap();
    assert!(status.pending && status.generation == generation + 1);
    let expected = [
        ("A.ARW", 1, true),
        ("B.ARW", 3, true),
        ("C.ARW", 4, false),
        ("D.ARW", 4, false),
        ("E.ARW", 1, false),
        ("F.ARW", 0, false),
    ];
    let expected: Vec<(String, u8, bool)> = expected
        .iter()
        .map(|(name, rating, tagged)| (name.to_string(), *rating, *tagged))
        .collect();
    assert_eq!(ratings(&session), expected);
    // Import only reads: sidecars and photos are byte-identical, nothing new appears.
    for (name, text) in &sidecars {
        assert_eq!(&fs::read_to_string(folder.join(name)).unwrap(), text);
    }
    for (name, bytes) in &images {
        assert_eq!(&fs::read(folder.join(name)).unwrap(), bytes);
    }
    assert!(!folder.join("C.xmp").exists());

    drop(session);
    let mut reopened = FolderSession::open_in(&folder, &scratch.locks()).unwrap();
    reopened
        .open_local_database(SqliteDurability::Full, LocalStateAccess::Open)
        .unwrap();
    assert_eq!(ratings(&reopened), expected);
}

#[test]
fn import_and_rebuild_restore_older_sidecars_without_overwriting_a_deliberate_clear() {
    let scratch = Scratch::new();
    let (mut session, keys) = scanned_folder(&scratch, ["A.ARW", "B.ARW", "C.ARW"]);
    for name in ["A.xmp", "B.xmp", "C.xmp"] {
        fs::write(
            scratch.folder().join(name),
            turbocull_core::xmp::new_sidecar(4, true, 1),
        )
        .unwrap();
    }
    rate(&mut session, &keys[2], 2);
    rate(&mut session, &keys[2], 0);

    let cancellation = CancellationToken::default();
    let imported = session
        .import_decisions_from_xmp(&[keys[0].clone(), keys[2].clone()], &cancellation, |_| {})
        .unwrap();
    assert_eq!(imported.imported, ["A.ARW"]);
    assert_eq!(imported.older, ["C.ARW"]);
    let rebuilt = session
        .rebuild_database_from_xmp(&keys[1..], &cancellation, |_| {})
        .unwrap();
    assert_eq!(rebuilt.decisions.imported, ["B.ARW"]);
    assert_eq!(rebuilt.decisions.older, ["C.ARW"]);
    let decisions: Vec<_> = session
        .selected_photo_states(&keys)
        .unwrap()
        .into_iter()
        .map(|state| (state.rating, state.tagged))
        .collect();
    assert_eq!(decisions, [(4, true), (4, true), (0, false)]);
}

#[test]
fn rebuild_lets_a_foreign_sidecar_win_and_keeps_an_untouched_backup() {
    let scratch = Scratch::new();
    let folder = scratch.folder();
    // A: another tool's fields and an old TurboCull marker - the foreign fields win.
    // B: only TurboCull's fields with an old marker - the database wins.
    // C: only TurboCull's fields with a marker newer than any edit - the sidecar wins.
    let foreign = LIGHTROOM.replace(
        "xmp:Rating=\"1\"",
        "xmp:Rating=\"1\" xmlns:turbocull=\"https://turbocull.org/ns/1.0/\" turbocull:updated_at=\"1\"",
    );
    let sidecars = [
        ("A.xmp", foreign),
        ("B.xmp", turbocull_core::xmp::new_sidecar(2, true, 1)),
        (
            "C.xmp",
            turbocull_core::xmp::new_sidecar(5, true, u64::MAX >> 2),
        ),
    ];
    for (name, text) in &sidecars {
        fs::write(folder.join(name), text).unwrap();
    }
    assert!(turbocull_core::xmp::has_extra_fields(&sidecars[0].1));
    let (mut session, keys) = rated_folder(&scratch, &[("A.ARW", 3), ("B.ARW", 4), ("C.ARW", 2)]);
    let ratings = |session: &FolderSession| -> Vec<(String, u8, bool)> {
        session
            .reviewable_root_photos(None)
            .unwrap()
            .into_iter()
            .map(|photo| (photo.relative_path, photo.rating, photo.tagged))
            .collect()
    };

    let report = session
        .rebuild_database_from_xmp(&keys, &CancellationToken::default(), |_| {})
        .unwrap();
    assert!(
        !report.decisions.cancelled && report.decisions.failed.is_empty(),
        "{report:?}"
    );
    assert_eq!(report.decisions.older, ["B.ARW"]);
    let mut rebuilt = report.decisions.imported;
    rebuilt.sort();
    assert_eq!(rebuilt, ["A.ARW", "C.ARW"]);
    assert_eq!(
        ratings(&session),
        [
            ("A.ARW".into(), 1, false),
            ("B.ARW".into(), 4, false),
            ("C.ARW".into(), 5, true)
        ]
    );
    // The backup holds the decisions from before the rebuild and was not written since.
    let backup = PathBuf::from(report.backup_path);
    let next = session
        .rebuild_database_from_xmp(&keys, &CancellationToken::default(), |_| {})
        .unwrap();
    assert_ne!(backup, Path::new(&next.backup_path));
    let copy = rusqlite::Connection::open(&backup).unwrap();
    let before: Vec<(String, u8)> = copy
        .prepare("SELECT relative_path, rating FROM photos ORDER BY relative_path")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        before,
        [
            ("A.ARW".into(), 3),
            ("B.ARW".into(), 4),
            ("C.ARW".into(), 2)
        ]
    );
    drop(copy);
    // Sidecars are read, never written.
    for (name, text) in &sidecars {
        assert_eq!(&fs::read_to_string(folder.join(name)).unwrap(), text);
    }
    drop(session);
    fs::remove_file(&backup).unwrap();
    fs::remove_file(next.backup_path).unwrap();
}
