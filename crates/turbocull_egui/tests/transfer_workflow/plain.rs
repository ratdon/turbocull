//! TASK_144, TASK_145: plain whole-folder copy, move and rename without a folder database
//! (design PLF-03..PLF-06).

use super::*;
use turbocull_egui::platform::folder_lock::try_lock_folder;
use turbocull_egui::platform::plain::{self, PlainError};

fn plain_job(
    scratch: &Scratch,
    kind: TransferKind,
    template: Option<&str>,
) -> Result<plain::PlainReport, PlainError> {
    plain_job_with(scratch, kind, template, false)
}

pub(super) fn plain_job_with(
    scratch: &Scratch,
    kind: TransferKind,
    template: Option<&str>,
    read_only_source: bool,
) -> Result<plain::PlainReport, PlainError> {
    plain_job_answered(scratch, kind, template, read_only_source, None)
}

/// [`plain_job_with`] with an answer to the read-only source question (PLF-10).
pub(super) fn plain_job_answered(
    scratch: &Scratch,
    kind: TransferKind,
    template: Option<&str>,
    read_only_source: bool,
    source_decisions: Option<plain::SourceDecisions>,
) -> Result<plain::PlainReport, PlainError> {
    let operation = plain::PlainOperation {
        kind,
        naming: template.map(|template| NameTemplate::parse(template).unwrap()),
        sequence_start: 1,
        read_only_source,
        source_decisions,
        collisions: None,
        same_photos: None,
        decisions: None,
    };
    run_operation(scratch, &operation)
}

/// Runs `operation` on the scratch folders (the source alone for a rename).
pub(super) fn run_operation(
    scratch: &Scratch,
    operation: &plain::PlainOperation,
) -> Result<plain::PlainReport, PlainError> {
    let folders = if operation.kind == TransferKind::Rename {
        plain::lock_source(&scratch.source(), &scratch.locks())?
    } else {
        plain::lock_folders(&scratch.source(), &scratch.destination(), &scratch.locks())?
    };
    plain::run_plain(
        folders,
        operation,
        &scratch.0.join("plain-jobs.sqlite"),
        &CancellationToken::default(),
        &mut |_| {},
    )
}

fn plain_copy(scratch: &Scratch) -> Result<plain::PlainReport, PlainError> {
    plain_job(scratch, TransferKind::Copy, None)
}

#[test]
fn a_plain_copy_copies_every_photo_bundle_and_leaves_other_files() {
    let scratch = Scratch::new();
    fs::write(scratch.source().join("A.ARW"), arw(1, 100)).unwrap();
    fs::write(scratch.source().join("A.JPG"), b"camera jpeg").unwrap();
    fs::write(scratch.source().join("B.jpg"), b"phone jpeg").unwrap();
    fs::write(scratch.source().join("notes.txt"), b"text").unwrap();
    let source = snapshot(&scratch.source());
    let report = plain_copy(&scratch).unwrap();
    assert!(
        report.failed.is_none() && !report.journal_kept,
        "{report:?}"
    );
    assert_eq!((report.photos, report.files_published), (2, 3));
    assert_eq!(report.left_in_place, ["notes.txt"]);
    assert_eq!(names(&scratch.destination()), ["A.ARW", "A.JPG", "B.jpg"]);
    assert_eq!(snapshot(&scratch.source()), source);
    assert!(
        plain::interrupted_jobs(&scratch.0.join("plain-jobs.sqlite"))
            .unwrap()
            .is_empty()
    );

    // A second copy finds every name taken, asks once for the whole job and changes nothing.
    let asked = plain_copy(&scratch);
    let Err(PlainError::Collisions(list)) = asked else {
        panic!("{asked:?}");
    };
    let taken: Vec<_> = list
        .iter()
        .flat_map(|collision| collision.taken.iter().map(|taken| taken.name.as_str()))
        .collect();
    assert_eq!(taken, ["A.ARW", "A.JPG", "B.jpg"]);
    assert_eq!(names(&scratch.destination()), ["A.ARW", "A.JPG", "B.jpg"]);
}

/// TASK_180: taken names (PLF-11, PLF-12) are asked with evidence, then the job-wide answer
/// skips those photos, gives them `-n` names, or overwrites the target files.
#[test]
fn taken_names_are_asked_then_skipped_renamed_or_overwritten() {
    let source = |scratch: &Scratch| {
        fs::write(scratch.source().join("A.ARW"), arw(1, 100)).unwrap();
        fs::write(scratch.source().join("A.JPG"), b"camera jpeg").unwrap();
        fs::write(scratch.source().join("B.jpg"), b"phone jpeg").unwrap();
        fs::write(scratch.destination().join("A.JPG"), b"old jpeg").unwrap();
        fs::write(scratch.destination().join("B.jpg"), b"old phone jpeg").unwrap();
    };
    let answered = |scratch: &Scratch, kind, answer| {
        let operation = plain::PlainOperation {
            kind,
            naming: None,
            sequence_start: 1,
            read_only_source: false,
            source_decisions: None,
            collisions: answer,
            same_photos: None,
            decisions: None,
        };
        run_operation(scratch, &operation)
    };
    let scratch = Scratch::new();
    source(&scratch);
    let (before, target) = (
        snapshot(&scratch.source()),
        snapshot(&scratch.destination()),
    );
    let asked = answered(&scratch, TransferKind::Copy, None);
    let Err(PlainError::Collisions(list)) = asked else {
        panic!("{asked:?}");
    };
    assert_eq!(list.len(), 2);
    assert_eq!(
        (list[0].source.name.as_str(), list[0].source.size),
        ("A.ARW", Some(arw(1, 100).len() as u64))
    );
    let taken = &list[0].taken[0];
    assert_eq!((taken.name.as_str(), taken.size), ("A.JPG", Some(8)));
    assert_eq!(
        (taken.rating, taken.keep),
        (None, None),
        "no database, no rows"
    );
    assert_eq!(
        snapshot(&scratch.destination()),
        target,
        "asking changes nothing"
    );

    let skipped = answered(&scratch, TransferKind::Copy, Some(CollisionPolicy::Skip)).unwrap();
    assert_eq!(skipped.skipped, ["A.ARW", "B.jpg"]);
    assert_eq!(snapshot(&scratch.destination()), target);
    let renamed = answered(
        &scratch,
        TransferKind::Copy,
        Some(CollisionPolicy::KeepBoth),
    )
    .unwrap();
    assert!(renamed.failed.is_none(), "{renamed:?}");
    assert_eq!(
        names(&scratch.destination()),
        ["A-1.ARW", "A-1.JPG", "A.JPG", "B-1.jpg", "B.jpg"]
    );
    assert_eq!(snapshot(&scratch.source()), before);

    // Overwrite: the target files are replaced; no set-aside file stays.
    let scratch = Scratch::new();
    source(&scratch);
    let report = answered(&scratch, TransferKind::Move, Some(CollisionPolicy::Replace)).unwrap();
    assert!(
        report.failed.is_none() && !report.journal_kept,
        "{report:?}"
    );
    assert_eq!(names(&scratch.destination()), ["A.ARW", "A.JPG", "B.jpg"]);
    assert_eq!(
        fs::read(scratch.destination().join("B.jpg")).unwrap(),
        b"phone jpeg"
    );
    assert!(names(&scratch.source()).is_empty());
}

#[test]
fn a_plain_copy_is_refused_for_a_locked_folder_or_one_folder() {
    let scratch = Scratch::new();
    fs::write(scratch.source().join("A.ARW"), arw(1, 100)).unwrap();
    let same = plain::lock_folders(&scratch.source(), &scratch.source(), &scratch.locks());
    assert!(matches!(same, Err(PlainError::SameFolder)));

    let held = try_lock_folder(&scratch.destination(), &scratch.locks()).unwrap();
    assert!(matches!(
        plain_copy(&scratch),
        Err(PlainError::Folder(FolderSessionError::Lock(_)))
    ));
    drop(held);
    assert!(
        names(&scratch.destination()).is_empty(),
        "nothing was copied"
    );
}

#[test]
fn a_plain_move_moves_every_bundle_and_leaves_other_files() {
    let scratch = Scratch::new();
    fs::write(scratch.source().join("A.ARW"), arw(1, 100)).unwrap();
    fs::write(scratch.source().join("A.JPG"), b"camera jpeg").unwrap();
    fs::write(scratch.source().join("B.jpg"), b"phone jpeg").unwrap();
    fs::write(scratch.source().join("notes.txt"), b"text").unwrap();
    let before = snapshot(&scratch.source());
    let report = plain_job(&scratch, TransferKind::Move, None).unwrap();
    assert!(
        report.failed.is_none() && !report.journal_kept,
        "{report:?}"
    );
    assert_eq!(
        (report.kind, report.photos, report.files_published),
        (TransferKind::Move, 2, 3)
    );
    let (moved, stayed): (Vec<_>, Vec<_>) = before
        .into_iter()
        .partition(|(name, _)| name != "notes.txt");
    assert_eq!(snapshot(&scratch.destination()), moved);
    assert_eq!(snapshot(&scratch.source()), stayed);
}

/// PLF-06: Copy + Rename and Move + Rename name files from each photo's capture fields; the
/// companions get the matching name.
#[test]
fn plain_copy_and_move_with_rename_use_capture_fields() {
    for kind in [TransferKind::Copy, TransferKind::Move] {
        let scratch = Scratch::new();
        fs::write(scratch.source().join("B.ARW"), arw(1, 100)).unwrap();
        fs::write(scratch.source().join("B.JPG"), b"camera jpeg").unwrap();
        fs::write(scratch.source().join("A.ARW"), arw(2, 100)).unwrap();
        let report = plain_job(&scratch, kind, Some("{date}_{seq:2}")).unwrap();
        assert!(report.failed.is_none(), "{report:?}");
        assert_eq!(
            names(&scratch.destination()),
            [
                "2026-09-29_01.ARW",
                "2026-09-29_01.JPG",
                "2026-09-29_02.ARW"
            ],
            "capture order numbers the photos"
        );
        let left = if kind == TransferKind::Copy { 3 } else { 0 };
        assert_eq!(names(&scratch.source()).len(), left, "{kind:?}");
    }
}

/// A capture field the photo does not have refuses the job before any change.
#[test]
fn a_plain_rename_without_the_capture_field_changes_nothing() {
    let scratch = Scratch::new();
    fs::write(scratch.source().join("A.ARW"), b"no metadata").unwrap();
    let before = snapshot(&scratch.source());
    let refused = plain_job(&scratch, TransferKind::Rename, Some("{date}"));
    assert!(
        matches!(
            refused,
            Err(PlainError::Folder(FolderSessionError::Transfer(
                TransferError::Naming(NamingError::MissingField { .. })
            )))
        ),
        "{refused:?}"
    );
    assert_eq!(snapshot(&scratch.source()), before);
}
