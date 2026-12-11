//! Crashes inside a rename: roll back before every temporary name, complete forward after.

use super::*;

/// `1.ARW` (+`1.JPG`, rated 5), `2.ARW` (rated 1) and an unselected `keep.ARW`; the
/// `{seq}` template swaps 1 and 2 because 2 was captured first.
fn rename_folder(folder: &Path, locks: &Path) -> (FolderSession, Vec<PhotoRecordKey>) {
    fs::write(folder.join("1.ARW"), arw(5, 10)).unwrap();
    fs::write(folder.join("1.JPG"), b"jpeg of one").unwrap();
    fs::write(folder.join("2.ARW"), arw(4, 20)).unwrap();
    fs::write(folder.join("keep.ARW"), arw(6, 30)).unwrap();
    let mut session = open(folder, locks, LocalStateAccess::Open);
    scan(&mut session).unwrap();
    let all = keys(&session);
    rate(&mut session, &all[0], 5);
    rate(&mut session, &all[1], 1);
    session
        .sync_now(false, &CancellationToken::default())
        .unwrap();
    (session, all[..2].to_vec())
}

fn rename(session: &mut FolderSession, targets: &[PhotoRecordKey]) {
    let _ = session.rename_selection(
        targets,
        &NameTemplate::parse("{seq}").unwrap(),
        1,
        CollisionPolicy::Stop,
        &HashMap::new(),
        true,
        true,
        &turbocull_core::transfer::ExtensionChange::Keep,
        &turbocull_core::jobs::CancellationToken::default(),
        |_| {},
    );
}

#[test]
fn a_rename_interrupted_before_every_file_left_its_old_name_rolls_back() {
    // Hit 2 of 3: 2.ARW and 1.ARW are at temporary names, 1.JPG is not. Hit 3: 1.JPG also
    // has its new name 2.JPG directly (no old name in the job), but the batch journal row
    // is not written, so recovery puts it back as well.
    for hit in [2, 3] {
        let scratch = Scratch::new();
        let folder = scratch.source();
        let (mut session, targets) = rename_folder(&folder, &scratch.locks());
        let before = files(&folder);
        crash_at(fault::RENAME_TEMPORARY, hit, || {
            rename(&mut session, &targets)
        });
        drop(session);
        if hit == 3 {
            assert!(folder.join("2.JPG").exists() && !folder.join("1.JPG").exists());
        }

        let session = reopen_and_recover(&folder, &scratch.locks());
        assert_eq!(files(&folder), before, "hit {hit}");
        no_job_files(&folder);
        assert_eq!(
            decisions(&session),
            [
                ("1.ARW".into(), 5),
                ("2.ARW".into(), 1),
                ("keep.ARW".into(), 0)
            ],
            "hit {hit}"
        );
    }
}

#[test]
fn a_rollback_interrupted_after_restoring_a_photo_keeps_it_usable() {
    let scratch = Scratch::new();
    let folder = scratch.source();
    let (mut session, targets) = rename_folder(&folder, &scratch.locks());
    crash_at(fault::RENAME_TEMPORARY, 2, || {
        rename(&mut session, &targets)
    });
    drop(session);

    let mut session = open(&folder, &scratch.locks(), LocalStateAccess::Open);
    crash_at(fault::RENAME_FINAL, 1, || {
        session.recover_interrupted_operations()
    });
    drop(session);

    let mut session = open(&folder, &scratch.locks(), LocalStateAccess::Open);
    session.recover_interrupted_operations().unwrap();
    assert_eq!(session.incomplete_operations().unwrap(), 0);
    rate(&mut session, &targets[0], 5);
    rate(&mut session, &targets[1], 1);
}

#[test]
fn a_rename_interrupted_while_publishing_final_names_completes_forward() {
    for (point, hit) in [
        (fault::RENAME_FINAL, 1),
        (fault::RENAME_FINAL, 2),
        (fault::RENAME_RECORDS, 1),
    ] {
        let scratch = Scratch::new();
        let folder = scratch.source();
        let (mut session, targets) = rename_folder(&folder, &scratch.locks());
        let one = fs::read(folder.join("1.ARW")).unwrap();
        let two = fs::read(folder.join("2.ARW")).unwrap();
        crash_at(point, hit, || rename(&mut session, &targets));
        drop(session);

        let session = reopen_and_recover(&folder, &scratch.locks());
        assert_eq!(
            fs::read(folder.join("1.ARW")).unwrap(),
            two,
            "{point} {hit}"
        );
        assert_eq!(fs::read(folder.join("2.ARW")).unwrap(), one);
        assert_eq!(fs::read(folder.join("2.JPG")).unwrap(), b"jpeg of one");
        assert!(!folder.join("1.JPG").exists());
        no_job_files(&folder);
        assert_eq!(
            decisions(&session),
            [
                ("1.ARW".into(), 1),
                ("2.ARW".into(), 5),
                ("keep.ARW".into(), 0)
            ],
            "{point} {hit}"
        );
        drop(session);
        let fresh = open(
            &folder,
            &scratch.0.join("fresh-locks"),
            LocalStateAccess::Open,
        );
        assert_eq!(decisions(&fresh)[1], ("2.ARW".into(), 5), "published");
    }
}
