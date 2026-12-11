//! TASK_144, TASK_145: plain whole-folder copy, move and rename interrupted by a crash, then
//! finished or rolled back from the app-wide plain-job journal (design PLF-15, PLF-16).

use super::*;
use turbocull_egui::platform::plain::{self, PlainError};

/// Source `A.ARW` + `A.JPG`, `B.ARW` and `notes.txt`; returns the original files.
fn plain_source(scratch: &Scratch) -> Vec<(String, Vec<u8>)> {
    let folder = scratch.source();
    fs::write(folder.join("A.ARW"), arw(1, 5_000)).unwrap();
    fs::write(folder.join("A.JPG"), b"camera jpeg").unwrap();
    fs::write(folder.join("B.ARW"), arw(2, 7_000)).unwrap();
    fs::write(folder.join("notes.txt"), b"not a photo").unwrap();
    files(&folder)
}

pub(super) fn journal(scratch: &Scratch) -> PathBuf {
    scratch.0.join("app").join("plain-jobs.sqlite")
}

pub(super) fn operation(kind: TransferKind, template: Option<&str>) -> plain::PlainOperation {
    plain::PlainOperation {
        kind,
        naming: template.map(|template| NameTemplate::parse(template).unwrap()),
        sequence_start: 2,
        read_only_source: false,
        source_decisions: None,
        collisions: None,
        same_photos: None,
        decisions: None,
    }
}

/// Runs `operation` with `point` armed at its `hit`-th arrival; the crash leaves one
/// journalled job.
pub(super) fn crashed(
    scratch: &Scratch,
    operation: plain::PlainOperation,
    point: &'static str,
    hit: u32,
    other_volume: bool,
) -> plain::InterruptedJob {
    let folders = if operation.kind == TransferKind::Rename {
        plain::lock_source(&scratch.source(), &scratch.locks())
    } else {
        plain::lock_folders(&scratch.source(), &scratch.destination(), &scratch.locks())
    }
    .unwrap();
    crash_at(point, hit, || {
        fault::simulate_other_volume(other_volume);
        plain::run_plain(
            folders,
            &operation,
            &journal(scratch),
            &CancellationToken::default(),
            &mut |_| {},
        )
    });
    let mut jobs = plain::interrupted_jobs(&journal(scratch)).unwrap();
    assert_eq!(jobs.len(), 1, "{point}");
    jobs.remove(0)
}

fn crashed_copy(scratch: &Scratch, point: &'static str, hit: u32) -> plain::InterruptedJob {
    crashed(
        scratch,
        operation(TransferKind::Copy, None),
        point,
        hit,
        false,
    )
}

pub(super) fn finish(scratch: &Scratch, id: &str) -> plain::PlainReport {
    plain::finish(
        id,
        &journal(scratch),
        &scratch.locks(),
        &CancellationToken::default(),
        &mut |_| {},
    )
    .unwrap()
}

#[test]
fn finish_completes_an_interrupted_plain_copy() {
    for (point, hit, done) in [(fault::PLAIN_STAGED, 2, 1), (fault::PLAIN_PUBLISHED, 2, 2)] {
        let scratch = Scratch::new();
        let originals = plain_source(&scratch);
        let job = crashed_copy(&scratch, point, hit);
        assert_eq!((job.files_done, job.files_total), (done, 3), "{point}");
        assert_eq!(
            job.destination,
            scratch.destination().canonicalize().unwrap()
        );

        let report = finish(&scratch, &job.id);
        assert!(
            report.failed.is_none() && !report.journal_kept,
            "{report:?}"
        );
        assert_eq!((report.files_published, report.files_total), (3, 3));
        let copied: Vec<_> = originals
            .iter()
            .filter(|(name, _)| name != "notes.txt")
            .cloned()
            .collect();
        assert_eq!(files(&scratch.destination()), copied, "{point}");
        assert_eq!(
            files(&scratch.source()),
            originals,
            "the source never changes"
        );
        assert!(
            plain::interrupted_jobs(&journal(&scratch))
                .unwrap()
                .is_empty()
        );
    }
}

/// A crash after a file took its final name but before the journal recorded it: Finish
/// adopts it when its bytes equal the source, and refuses a different file at that name.
#[test]
fn finish_adopts_an_unjournalled_published_file_and_refuses_another() {
    let scratch = Scratch::new();
    let originals = plain_source(&scratch);
    let job = crashed_copy(&scratch, fault::PLAIN_STAGED, 2);
    let staged: Vec<_> = files(&scratch.destination())
        .into_iter()
        .filter(|(name, _)| name.starts_with(".turbocull-copy-"))
        .collect();
    assert_eq!(staged.len(), 1);
    fs::rename(
        scratch.destination().join(&staged[0].0),
        scratch.destination().join("A.JPG"),
    )
    .unwrap();
    fs::write(scratch.destination().join("B.ARW"), b"someone else's file").unwrap();
    let refused = plain::finish(
        &job.id,
        &journal(&scratch),
        &scratch.locks(),
        &CancellationToken::default(),
        &mut |_| {},
    );
    assert!(matches!(
        refused,
        Err(PlainError::Folder(FolderSessionError::Transfer(
            turbocull_core::transfer::TransferError::Collision(ref names)
        ))) if names == &["B.ARW".to_owned()]
    ));
    assert_eq!(
        plain::interrupted_jobs(&journal(&scratch)).unwrap().len(),
        1
    );

    fs::remove_file(scratch.destination().join("B.ARW")).unwrap();
    let report = finish(&scratch, &job.id);
    assert!(report.failed.is_none(), "{report:?}");
    let copied: Vec<_> = originals
        .into_iter()
        .filter(|(name, _)| name != "notes.txt")
        .collect();
    assert_eq!(files(&scratch.destination()), copied);
}

#[test]
fn roll_back_removes_the_temporary_files_and_keeps_finished_copies() {
    let scratch = Scratch::new();
    let originals = plain_source(&scratch);
    let job = crashed_copy(&scratch, fault::PLAIN_STAGED, 2);
    let report = plain::roll_back(&job.id, &journal(&scratch), &scratch.locks()).unwrap();
    assert!(report.rolled_back);
    assert_eq!((report.files_published, report.temporaries_removed), (1, 1));
    assert_eq!(
        files(&scratch.destination()),
        [("A.ARW".to_owned(), arw(1, 5_000))]
    );
    no_job_files(&scratch.destination());
    assert_eq!(files(&scratch.source()), originals);
    assert!(
        plain::interrupted_jobs(&journal(&scratch))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn finish_completes_an_interrupted_plain_move_and_roll_back_loses_nothing() {
    // A native move crashes after taking a file, before journalling it; a move to another
    // volume crashes after a copy is durable, before its source is removed.
    for (point, other_volume) in [(fault::PLAIN_MOVED, false), (fault::PLAIN_PUBLISHED, true)] {
        let scratch = Scratch::new();
        let originals = plain_source(&scratch);
        let move_all = operation(TransferKind::Move, None);
        let job = crashed(&scratch, move_all, point, 2, other_volume);
        assert_eq!(
            (job.kind, job.files_done, job.files_total),
            (TransferKind::Move, 1, 3)
        );
        let report = finish(&scratch, &job.id);
        assert!(
            report.failed.is_none() && !report.journal_kept,
            "{point}: {report:?}"
        );
        assert_eq!(report.files_published, 3);
        let (moved, stayed): (Vec<_>, Vec<_>) = originals
            .iter()
            .cloned()
            .partition(|(name, _)| name != "notes.txt");
        assert_eq!(files(&scratch.destination()), moved, "{point}");
        assert_eq!(files(&scratch.source()), stayed, "{point}");
        assert!(
            plain::interrupted_jobs(&journal(&scratch))
                .unwrap()
                .is_empty()
        );
    }

    // Roll Back puts every moved file back in the source folder: after a native move, and
    // after a durable copy to another volume.
    for (point, other_volume, returned) in [
        (fault::PLAIN_MOVED, false, 2),
        (fault::PLAIN_PUBLISHED, true, 1),
    ] {
        let scratch = Scratch::new();
        let originals = plain_source(&scratch);
        let move_all = operation(TransferKind::Move, None);
        let job = crashed(&scratch, move_all, point, 2, other_volume);
        let report = plain::roll_back(&job.id, &journal(&scratch), &scratch.locks()).unwrap();
        assert!(report.rolled_back && report.failed.is_none(), "{report:?}");
        assert_eq!(report.files_returned, returned, "{point}");
        assert_eq!(files(&scratch.source()), originals, "{point}");
        assert!(files(&scratch.destination()).is_empty(), "{point}");
        assert!(
            plain::interrupted_jobs(&journal(&scratch))
                .unwrap()
                .is_empty()
        );
    }
}

/// A move to another volume stops after a durable copy, before its source is removed. When
/// that copy is then removed or changed, Finish refuses and the source file stays.
#[test]
fn finish_keeps_a_move_source_whose_copy_is_gone_or_changed() {
    for changed in [false, true] {
        let scratch = Scratch::new();
        let originals = plain_source(&scratch);
        let move_all = operation(TransferKind::Move, None);
        let job = crashed(&scratch, move_all, fault::PLAIN_PUBLISHED, 1, true);
        let copied = files(&scratch.destination());
        assert_eq!(copied.len(), 1);
        let copy = scratch.destination().join(&copied[0].0);
        if changed {
            fs::write(&copy, b"someone else's file").unwrap();
        } else {
            fs::remove_file(&copy).unwrap();
        }
        let refused = plain::finish(
            &job.id,
            &journal(&scratch),
            &scratch.locks(),
            &CancellationToken::default(),
            &mut |_| {},
        );
        assert!(
            matches!(
                refused,
                Err(PlainError::Folder(FolderSessionError::Transfer(
                    turbocull_core::transfer::TransferError::DestinationChanged(ref name)
                ))) if name == &copied[0].0
            ),
            "{refused:?}"
        );
        assert_eq!(files(&scratch.source()), originals, "changed {changed}");
        assert_eq!(
            plain::interrupted_jobs(&journal(&scratch)).unwrap().len(),
            1
        );
    }
}

fn names(folder: &Path) -> Vec<String> {
    files(folder).into_iter().map(|(name, _)| name).collect()
}

/// A cancel during a photo's files lets that photo finish, so the move stops between photos
/// with nothing to recover. A failure in the middle of a photo keeps the job for Finish.
#[test]
fn a_stopped_plain_move_never_drops_a_split_photo() {
    let scratch = Scratch::new();
    plain_source(&scratch);
    let folders =
        plain::lock_folders(&scratch.source(), &scratch.destination(), &scratch.locks()).unwrap();
    let cancellation = CancellationToken::default();
    fault::cancel_at(fault::PLAIN_MOVED, cancellation.clone());
    let report = plain::run_plain(
        folders,
        &operation(TransferKind::Move, None),
        &journal(&scratch),
        &cancellation,
        &mut |_| {},
    )
    .unwrap();
    fault::disarm();
    assert!(report.cancelled && !report.journal_kept, "{report:?}");
    assert_eq!(names(&scratch.destination()), ["A.ARW", "A.JPG"]);
    assert_eq!(names(&scratch.source()), ["B.ARW", "notes.txt"]);
    assert!(
        plain::interrupted_jobs(&journal(&scratch))
            .unwrap()
            .is_empty()
    );

    let scratch = Scratch::new();
    let originals = plain_source(&scratch);
    let folders =
        plain::lock_folders(&scratch.source(), &scratch.destination(), &scratch.locks()).unwrap();
    fault::simulate_other_volume(true);
    fault::fail_write(2);
    let report = plain::run_plain(
        folders,
        &operation(TransferKind::Move, None),
        &journal(&scratch),
        &CancellationToken::default(),
        &mut |_| {},
    )
    .unwrap();
    fault::disarm();
    assert!(report.failed.is_some() && report.journal_kept, "{report:?}");
    let job = plain::interrupted_jobs(&journal(&scratch))
        .unwrap()
        .remove(0);
    let report = finish(&scratch, &job.id);
    assert!(
        report.failed.is_none() && !report.journal_kept,
        "{report:?}"
    );
    let (moved, stayed): (Vec<_>, Vec<_>) = originals
        .into_iter()
        .partition(|(name, _)| name != "notes.txt");
    assert_eq!(files(&scratch.destination()), moved);
    assert_eq!(files(&scratch.source()), stayed);
}

/// TASK_180: an Overwrite interrupted after the target file was set aside. Finish publishes
/// the new file and discards the old one; Roll Back puts the old file back unless a copy
/// already published its replacement; a move's Roll Back also returns its files.
#[test]
fn an_interrupted_overwrite_finishes_or_rolls_back_without_loss() {
    let overwrite = |kind| plain::PlainOperation {
        collisions: Some(CollisionPolicy::Replace),
        same_photos: None,
        decisions: None,
        ..operation(kind, None)
    };
    for (kind, point, other_volume, finishing) in [
        (TransferKind::Copy, fault::PLAIN_STAGED, false, true),
        (TransferKind::Copy, fault::PLAIN_STAGED, false, false),
        (TransferKind::Copy, fault::PLAIN_PUBLISHED, false, false),
        (TransferKind::Move, fault::PLAIN_PUBLISHED, true, false),
    ] {
        let case = format!("{kind:?} {point} finish={finishing}");
        let scratch = Scratch::new();
        let originals = plain_source(&scratch);
        fs::write(scratch.destination().join("A.ARW"), b"older photo").unwrap();
        let target = files(&scratch.destination());
        let job = crashed(&scratch, overwrite(kind), point, 1, other_volume);
        let report = if finishing {
            finish(&scratch, &job.id)
        } else {
            plain::roll_back(&job.id, &journal(&scratch), &scratch.locks()).unwrap()
        };
        assert!(
            report.failed.is_none() && !report.journal_kept,
            "{case}: {report:?}"
        );
        let copied: Vec<_> = originals
            .iter()
            .filter(|(name, _)| name != "notes.txt")
            .cloned()
            .collect();
        let expected = if finishing {
            copied
        } else if kind == TransferKind::Copy && point == fault::PLAIN_PUBLISHED {
            vec![("A.ARW".to_owned(), arw(1, 5_000))]
        } else {
            target.clone()
        };
        assert_eq!(files(&scratch.destination()), expected, "{case}");
        assert_eq!(files(&scratch.source()), originals, "{case}");
        assert!(
            plain::interrupted_jobs(&journal(&scratch))
                .unwrap()
                .is_empty()
        );
    }
}

/// A move Roll Back that crashes while it copies files back to another volume: Finish
/// continues the Roll Back.
#[test]
fn finish_continues_an_interrupted_move_roll_back() {
    let scratch = Scratch::new();
    let originals = plain_source(&scratch);
    let job = crashed(
        &scratch,
        operation(TransferKind::Move, Some("x_{name}")),
        fault::PLAIN_PUBLISHED,
        3,
        true,
    );
    crash_at(fault::PLAIN_RETURNED, 1, || {
        fault::simulate_other_volume(true);
        plain::roll_back(&job.id, &journal(&scratch), &scratch.locks())
    });
    let report = finish(&scratch, &job.id);
    assert!(
        report.rolled_back && report.failed.is_none() && !report.journal_kept,
        "{report:?}"
    );
    assert_eq!(files(&scratch.source()), originals);
    assert!(files(&scratch.destination()).is_empty());
}

/// A move Roll Back refuses, with nothing changed, when another file took an old name; with
/// the source folder gone, the moved files stay at the target.
#[test]
fn move_roll_back_refuses_a_taken_name_and_keeps_files_without_a_source_folder() {
    let scratch = Scratch::new();
    plain_source(&scratch);
    let move_all = operation(TransferKind::Move, None);
    let job = crashed(&scratch, move_all, fault::PLAIN_MOVED, 2, false);
    fs::write(scratch.source().join("A.JPG"), b"someone else's file").unwrap();
    let (source, destination) = (files(&scratch.source()), files(&scratch.destination()));
    let refused = plain::roll_back(&job.id, &journal(&scratch), &scratch.locks());
    assert!(matches!(
        refused,
        Err(PlainError::Folder(FolderSessionError::Transfer(
            turbocull_core::transfer::TransferError::Collision(ref names)
        ))) if names == &["A.JPG".to_owned()]
    ));
    assert_eq!(files(&scratch.source()), source);
    assert_eq!(files(&scratch.destination()), destination);

    fs::remove_dir_all(scratch.source()).unwrap();
    let report = plain::roll_back(&job.id, &journal(&scratch), &scratch.locks()).unwrap();
    assert!(report.rolled_back && report.failed.is_none(), "{report:?}");
    assert_eq!(report.files_returned, 0);
    assert_eq!(files(&scratch.destination()), destination);
    assert!(
        plain::interrupted_jobs(&journal(&scratch))
            .unwrap()
            .is_empty()
    );
}

/// `1.ARW` + `1.JPG` and `2.ARW`; `{seq}` from 2 renames them in a chain: `1.ARW` takes the
/// old name `2.ARW` through a temporary name, the others take their new names at once.
fn rename_source(scratch: &Scratch) -> Vec<(String, Vec<u8>)> {
    let folder = scratch.source();
    fs::write(folder.join("1.ARW"), arw(1, 5_000)).unwrap();
    fs::write(folder.join("1.JPG"), b"camera jpeg").unwrap();
    fs::write(folder.join("2.ARW"), arw(2, 7_000)).unwrap();
    fs::write(folder.join("notes.txt"), b"not a photo").unwrap();
    files(&folder)
}

fn renamed(originals: &[(String, Vec<u8>)]) -> Vec<(String, Vec<u8>)> {
    let bytes = |name: &str| {
        originals
            .iter()
            .find(|(original, _)| original == name)
            .map(|(_, bytes)| bytes.clone())
            .unwrap()
    };
    vec![
        ("2.ARW".into(), bytes("1.ARW")),
        ("2.JPG".into(), bytes("1.JPG")),
        ("3.ARW".into(), bytes("2.ARW")),
        ("notes.txt".into(), bytes("notes.txt")),
    ]
}

#[test]
fn finish_or_roll_back_ends_an_interrupted_plain_rename() {
    // While files leave their old names (journalled in batches), and while temporary names
    // become new names.
    for (point, hit) in [(fault::PLAIN_RENAMED, 2), (fault::PLAIN_RENAME_FINAL, 1)] {
        for finishing in [true, false] {
            let scratch = Scratch::new();
            let originals = rename_source(&scratch);
            let rename = operation(TransferKind::Rename, Some("{seq}"));
            let job = crashed(&scratch, rename, point, hit, false);
            assert_eq!((job.kind, job.renames), (TransferKind::Rename, true));
            let report = if finishing {
                finish(&scratch, &job.id)
            } else {
                plain::roll_back(&job.id, &journal(&scratch), &scratch.locks()).unwrap()
            };
            assert!(
                report.failed.is_none() && !report.journal_kept,
                "{point}: {report:?}"
            );
            let expected = if finishing {
                renamed(&originals)
            } else {
                originals
            };
            assert_eq!(
                files(&scratch.source()),
                expected,
                "{point} finish={finishing}"
            );
            assert!(
                plain::interrupted_jobs(&journal(&scratch))
                    .unwrap()
                    .is_empty()
            );
        }
    }
}

#[test]
fn a_cancelled_plain_rename_puts_every_old_name_back() {
    let scratch = Scratch::new();
    let originals = rename_source(&scratch);
    let folders = plain::lock_source(&scratch.source(), &scratch.locks()).unwrap();
    let cancellation = CancellationToken::default();
    fault::cancel_at(fault::PLAIN_RENAMED, cancellation.clone());
    let report = plain::run_plain(
        folders,
        &operation(TransferKind::Rename, Some("{seq}")),
        &journal(&scratch),
        &cancellation,
        &mut |_| {},
    )
    .unwrap();
    fault::disarm();
    assert!(
        report.cancelled && report.rolled_back && !report.journal_kept,
        "{report:?}"
    );
    assert_eq!(report.names_restored, 1);
    assert_eq!(files(&scratch.source()), originals);
    assert!(
        plain::interrupted_jobs(&journal(&scratch))
            .unwrap()
            .is_empty()
    );
}

/// PLF-06: a template with no capture field reads no photo bytes. The armed read point
/// would crash the job at the first EXIF read.
#[test]
fn a_name_only_plain_rename_reads_no_photo_bytes() {
    let scratch = Scratch::new();
    let originals = rename_source(&scratch);
    let rename = |template| {
        let folders = plain::lock_source(&scratch.source(), &scratch.locks()).unwrap();
        plain::run_plain(
            folders,
            &operation(TransferKind::Rename, Some(template)),
            &journal(&scratch),
            &CancellationToken::default(),
            &mut |_| {},
        )
    };
    crash_at(fault::PLAIN_CAPTURE_READ, 1, || rename("{date}_{name}"));
    assert_eq!(files(&scratch.source()), originals, "nothing changed");
    assert!(
        plain::interrupted_jobs(&journal(&scratch))
            .unwrap()
            .is_empty()
    );

    fault::arm(fault::PLAIN_CAPTURE_READ, 1);
    let report = rename("{seq:3}_{name}");
    fault::disarm();
    let report = report.unwrap();
    assert!(
        report.failed.is_none() && !report.journal_kept,
        "{report:?}"
    );
    assert_eq!(
        files(&scratch.source())
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
        ["002_1.ARW", "002_1.JPG", "003_2.ARW", "notes.txt"]
    );
}
