//! Crash simulation for recovery tests. A test thread arms one named point; the chosen hit
//! of that point on the same thread panics, leaving files and journals exactly as a process
//! crash at that stage would. Unarmed points cost one thread-local read. A test can also
//! fail one staged-file write ([`fail_write`]) or cancel a token at a point ([`cancel_at`]).
//! Without the `fault-injection` feature every point is an empty inline function.

#[cfg(feature = "fault-injection")]
use std::cell::{Cell, RefCell};
use std::io;

#[cfg(feature = "fault-injection")]
use turbocull_core::jobs::CancellationToken;

/// After a rename moved one file to its temporary name and journalled it.
pub const RENAME_TEMPORARY: &str = "rename.temporary";
/// After a rename (or rollback) put one temporary file at its final name.
pub const RENAME_FINAL: &str = "rename.final";
/// After renamed records were committed, before the rename journal completes.
pub const RENAME_RECORDS: &str = "rename.records";
/// After a copy wrote and flushed one staged member, before it took its destination name.
pub const TRANSFER_STAGED: &str = "transfer.staged";
/// After one copy or move member reached its destination name and was journalled, before the
/// next member.
pub const TRANSFER_PUBLISHED: &str = "transfer.published";
/// After the destination merged a copy or move, before its folder database is published.
pub const TRANSFER_FINALIZED: &str = "transfer.finalized";
/// After a move recorded that the destination is durable, before any source is removed.
pub const MOVE_COMMITTED: &str = "move.committed";
/// After a move removed one source bundle, before the source records are retired.
pub const MOVE_SOURCE_REMOVED: &str = "move.source_removed";
/// After Sync Now staged the folder database snapshot, before publishing it.
pub const SYNC_STAGED: &str = "sync.staged";
/// After a plain copy wrote and flushed one staged file, before it took its final name.
pub const PLAIN_STAGED: &str = "plain.staged";
/// After a plain copy published one file and journalled it, before the next file.
pub const PLAIN_PUBLISHED: &str = "plain.published";
/// After a plain move took one file to its destination by a native rename, before journalling it.
pub const PLAIN_MOVED: &str = "plain.moved";
/// After a plain rename template asked for one photo's capture fields, before its EXIF read.
pub const PLAIN_CAPTURE_READ: &str = "plain.capture_read";
/// After a plain rename took one file off its old name, before journalling it.
pub const PLAIN_RENAMED: &str = "plain.renamed";
/// After a plain rename put one temporary file at its new name, before journalling it.
pub const PLAIN_RENAME_FINAL: &str = "plain.rename_final";
/// After a move Roll Back put one file back at its old name, before it removed the target
/// copy (copy back) or went on to the next file (native rename).
pub const PLAIN_RETURNED: &str = "plain.returned";
/// After a plain job journalled one database step: rows merged at the destination (hit 1),
/// then, for a move, source rows retired (hit 2).
pub const PLAIN_ROWS: &str = "plain.rows";
/// After a plain move committed the retirement of source rows, before journalling it.
pub const PLAIN_RETIRED: &str = "plain.retired";

#[cfg(feature = "fault-injection")]
thread_local! {
    static ARMED: Cell<Option<(&'static str, u32)>> = const { Cell::new(None) };
    static OTHER_VOLUME: Cell<bool> = const { Cell::new(false) };
    static WRITE_FAILURE: Cell<Option<u32>> = const { Cell::new(None) };
    static CANCEL_AT: RefCell<Option<(&'static str, CancellationToken)>> =
        const { RefCell::new(None) };
}

/// Panics at the `hit`-th time (1-based) this thread reaches `point`.
#[cfg(feature = "fault-injection")]
#[doc(hidden)]
pub fn arm(point: &'static str, hit: u32) {
    ARMED.set(Some((point, hit.max(1))));
}

#[cfg(feature = "fault-injection")]
#[doc(hidden)]
pub fn disarm() {
    ARMED.set(None);
    OTHER_VOLUME.set(false);
    WRITE_FAILURE.set(None);
    CANCEL_AT.set(None);
}

/// Makes the `hit`-th (1-based) staged-file write on this thread fail with
/// `PermissionDenied`, as when write permission is revoked during a copy.
#[cfg(feature = "fault-injection")]
#[doc(hidden)]
pub fn fail_write(hit: u32) {
    WRITE_FAILURE.set(Some(hit.max(1)));
}

/// Cancels `token` the first time this thread reaches `point`, instead of panicking.
#[cfg(feature = "fault-injection")]
#[doc(hidden)]
pub fn cancel_at(point: &'static str, token: CancellationToken) {
    CANCEL_AT.set(Some((point, token)));
}

#[cfg(feature = "fault-injection")]
pub(crate) fn write_failure() -> io::Result<()> {
    match WRITE_FAILURE.get() {
        Some(1) => {
            WRITE_FAILURE.set(None);
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "simulated write permission loss",
            ))
        }
        Some(remaining) => {
            WRITE_FAILURE.set(Some(remaining - 1));
            Ok(())
        }
        None => Ok(()),
    }
}

#[cfg(not(feature = "fault-injection"))]
#[inline(always)]
pub(crate) fn write_failure() -> io::Result<()> {
    Ok(())
}

/// Makes this thread's moves copy bytes as if the destination were on another volume.
#[cfg(feature = "fault-injection")]
#[doc(hidden)]
pub fn simulate_other_volume(enabled: bool) {
    OTHER_VOLUME.set(enabled);
}

#[cfg(feature = "fault-injection")]
pub(crate) fn other_volume() -> bool {
    OTHER_VOLUME.get()
}

#[cfg(not(feature = "fault-injection"))]
#[inline(always)]
pub(crate) fn other_volume() -> bool {
    false
}

#[cfg(not(feature = "fault-injection"))]
#[inline(always)]
pub(crate) fn reached(_point: &'static str) {}

#[cfg(feature = "fault-injection")]
pub(crate) fn reached(point: &'static str) {
    let cancel = CANCEL_AT.with_borrow_mut(|armed| {
        if armed.as_ref().is_some_and(|(at, _)| *at == point) {
            armed.take().map(|(_, token)| token)
        } else {
            None
        }
    });
    if let Some(token) = cancel {
        token.cancel();
    }
    if let Some((armed, remaining)) = ARMED.get()
        && armed == point
    {
        if remaining <= 1 {
            ARMED.set(None);
            panic!("simulated crash at {point}");
        }
        ARMED.set(Some((armed, remaining - 1)));
    }
}
