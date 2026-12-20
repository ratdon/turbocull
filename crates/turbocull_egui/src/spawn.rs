// Spawn functions for background workers - extracted from main.rs during modularization

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

use crate::platform::export::{ConversionSnapshot, ExportOptions};
use crate::platform::transfer::TransferProgress;
use crate::platform::xmp::XmpProgress;
use crate::platform::{
    DiscoveryProgress, FolderSession, FolderSessionError, JobSeed, LocalStateAccess,
};
use crate::scan_grid_trace::TraceTimer;
use turbocull_core::jobs::CancellationToken;
use turbocull_core::review::PhotoFilter;
use turbocull_core::settings::SqliteDurability;

use crate::types::{
    ConvertEvent, ConvertSource, FileJob, JobEvent, JobFailure, JobOutcome, ScanEvent, SyncAction,
    SyncEvent, XmpAction,
};

/// The storage mode a folder open asks for (design Section 14.0).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenStorage {
    /// Direct mode where the folder accepts its database, else local-copy mode.
    Direct,
    /// Local-copy mode (**Open folders read-only** is on).
    LocalCopy,
    /// After **Merge Into Folder**: this computer's unpublished decisions of this folder are
    /// merged into its `.turbocull.db` first, then the folder opens in direct mode.
    MergeIntoFolder,
}

impl OpenStorage {
    pub fn from_settings(read_only_source: bool) -> Self {
        if read_only_source {
            Self::LocalCopy
        } else {
            Self::Direct
        }
    }
}

/// Opens a folder on a background thread.
pub fn spawn_folder_open(
    folder_path: PathBuf,
    lock_directory: PathBuf,
    durability: SqliteDurability,
    access: LocalStateAccess,
    storage: OpenStorage,
) -> std::io::Result<Receiver<Result<FolderSession, FolderSessionError>>> {
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("turbocull-folder-open".into())
        .spawn(move || {
            let result = (|| {
                let mut session = FolderSession::open_in(&folder_path, &lock_directory)?;
                match storage {
                    OpenStorage::Direct => session.open_database(durability, access, false)?,
                    OpenStorage::LocalCopy => session.open_database(durability, access, true)?,
                    OpenStorage::MergeIntoFolder => {
                        session.merge_local_copy_into_folder(durability)?
                    }
                }
                Ok(session)
            })();
            let _ = sender.send(result);
        })?;
    Ok(receiver)
}

/// Scans the folder's root photos on a background thread, on its own job session, so the
/// window keeps its session and lists confirmed photos while the scan runs (design Section
/// 8.2). Events are not dropped: confirmed photos must all reach the window, and the queue is
/// bounded by the folder's photo count.
pub fn spawn_root_scan(
    seed: JobSeed,
    cancellation: CancellationToken,
    writes_allowed: bool,
    first: Option<PhotoFilter>,
) -> std::io::Result<Receiver<ScanEvent>> {
    let (sender, receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name("turbocull-root-scan".into())
        .spawn(move || {
            let worker_trace = TraceTimer::start();
            let mut folder = match seed.open() {
                Ok(folder) => folder,
                Err(error) => {
                    if let Some(trace) = worker_trace {
                        trace.finish("scan.worker", format_args!("outcome=open_failed"));
                    }
                    let _ = sender.send(ScanEvent::StartFailed(error));
                    return;
                }
            };
            let recovered = match folder.incomplete_operations() {
                Ok(count) if count != 0 && writes_allowed => {
                    folder.recover_interrupted_operations()
                }
                other => other.map(|_| 0),
            };
            let result = recovered.and_then(|recovered| {
                let trace = TraceTimer::start();
                let result = folder
                    .discover_root_photos(
                        &cancellation,
                        first.as_ref(),
                        |progress| {
                            let _ = sender.send(ScanEvent::Progress(progress));
                        },
                        |paths| {
                            let _ = sender.send(ScanEvent::Listed(paths));
                        },
                    )
                    .map(|progress| DiscoveryProgress {
                        recovered,
                        ..progress
                    });
                if let Some(trace) = trace {
                    match &result {
                        Ok(p) => trace.finish(
                            "scan.discovery",
                            format_args!(
                                "complete={} photos={} checked={} inserted={} unchanged={}",
                                p.complete, p.photos, p.checked, p.inserted, p.unchanged
                            ),
                        ),
                        Err(error) => trace.finish(
                            "scan.discovery",
                            format_args!("outcome={}", scan_failure(error)),
                        ),
                    }
                }
                result
            });
            if writes_allowed && result.as_ref().is_ok_and(|p| p.complete && p.photos != 0) {
                match folder.merge_scan_copies(&cancellation) {
                    Ok(Some(report)) => {
                        let _ = sender.send(ScanEvent::Copies(Ok(report)));
                    }
                    Err(error) => {
                        let _ = sender.send(ScanEvent::Copies(Err(error)));
                    }
                    Ok(None) => {}
                }
            }
            if let Some(trace) = worker_trace {
                let outcome = match &result {
                    Ok(p) if p.complete => "complete",
                    Ok(_) => "incomplete",
                    Err(error) => scan_failure(error),
                };
                trace.finish("scan.worker", format_args!("outcome={outcome}"));
            }
            let _ = sender.send(ScanEvent::Finished(folder, result));
        })?;
    Ok(receiver)
}

fn scan_failure(error: &FolderSessionError) -> &'static str {
    match error {
        FolderSessionError::Provider(turbocull_core::filesystem::ProviderError::Cancelled) => {
            "cancelled"
        }
        _ => "failed",
    }
}

/// Runs a conversion beside normal culling on a background thread.
pub fn spawn_conversion(
    source: ConvertSource,
    options: ExportOptions,
    cancellation: CancellationToken,
) -> std::io::Result<Receiver<ConvertEvent>> {
    let (sender, receiver) = mpsc::sync_channel(4);
    std::thread::Builder::new()
        .name("turbocull-jpeg-export".into())
        .spawn(move || {
            crate::platform::priority::lower_current_thread();
            // A dropped progress event is harmless while running, but the last one sets the
            // completion speed, so it is sent again, waiting, before `Finished`.
            let mut last = None;
            let snapshot = match source {
                ConvertSource::Session { reader, photos } => {
                    ConversionSnapshot::scanned(&reader, photos, &cancellation)
                        .map(std::sync::Arc::new)
                }
                ConvertSource::Selected(snapshot) => Ok(snapshot),
                ConvertSource::Folder(folder) => {
                    ConversionSnapshot::open_folder(&folder, &options.lock_directory, &cancellation)
                        .map(std::sync::Arc::new)
                }
            };
            let result = snapshot.and_then(|snapshot| {
                if snapshot.is_empty() {
                    return Err(FolderSessionError::Export(
                        turbocull_core::export::ExportError::Empty,
                    ));
                }
                crate::platform::export::convert_to_jpeg(
                    &snapshot,
                    &options,
                    &cancellation,
                    |progress| {
                        last = Some(progress);
                        let _ = sender.try_send(ConvertEvent::Progress(progress));
                    },
                )
            });
            if let Some(progress) = last {
                let _ = sender.send(ConvertEvent::Progress(progress));
            }
            let _ = sender.send(ConvertEvent::Finished(Box::new(result)));
        })?;
    Ok(receiver)
}

/// Runs a copy, move or rename on a background thread.
pub fn spawn_file_job(
    seed: JobSeed,
    job: crate::types::FileJob,
    targets: Vec<turbocull_core::review::PhotoRecordKey>,
    cancellation: CancellationToken,
) -> std::io::Result<Receiver<JobEvent>> {
    spawn_file_job_with(move || seed.open(), job, targets, cancellation)
}

/// Runs a file job again on the session an earlier run returned, without a new connection:
/// a job that continues on its folder after a folder switch (TASK_138).
pub fn spawn_file_job_on(
    session: FolderSession,
    job: crate::types::FileJob,
    targets: Vec<turbocull_core::review::PhotoRecordKey>,
    cancellation: CancellationToken,
) -> std::io::Result<Receiver<JobEvent>> {
    spawn_file_job_with(move || Ok(session), job, targets, cancellation)
}

fn spawn_file_job_with(
    open: impl FnOnce() -> Result<FolderSession, FolderSessionError> + Send + 'static,
    job: crate::types::FileJob,
    targets: Vec<turbocull_core::review::PhotoRecordKey>,
    cancellation: CancellationToken,
) -> std::io::Result<Receiver<JobEvent>> {
    let (sender, receiver) = mpsc::sync_channel(4);
    std::thread::Builder::new()
        .name("turbocull-file-job".into())
        .spawn(move || {
            crate::platform::priority::lower_current_thread();
            let mut source = match open() {
                Ok(source) => source,
                Err(error) => {
                    let _ = sender.send(JobEvent::StartFailed(error));
                    return;
                }
            };
            // Sent again, waiting, before `Finished`: the completion speed uses it.
            let mut last = None;
            let result: Result<JobOutcome, JobFailure> = (|| match job {
                FileJob::RecoverIdentities {
                    alternatives,
                    choice,
                } => Ok(JobOutcome::RecoverIdentities(
                    source.recover_photo_identities(
                        &alternatives,
                        choice,
                        &cancellation,
                        |progress| {
                            last = Some(progress);
                            let _ = sender.try_send(JobEvent::Progress(progress));
                        },
                    ),
                )),
                FileJob::Transfer {
                    target,
                    create_destination,
                    options,
                } => {
                    if create_destination {
                        std::fs::create_dir_all(&target.root).map_err(|error| {
                            JobFailure::CreateFolder(target.root.clone(), error)
                        })?;
                    }
                    let report = source.transfer_selection_routed(
                        &target,
                        &targets,
                        &options,
                        &cancellation,
                        |progress| {
                            last = Some(progress);
                            let _ = sender.try_send(JobEvent::Progress(progress));
                        },
                        |path| {
                            let _ =
                                sender.try_send(JobEvent::DestinationUnavailable(path.to_owned()));
                        },
                        || {
                            let _ = sender.try_send(JobEvent::DestinationAvailable);
                        },
                    )?;
                    Ok(JobOutcome::Transfer {
                        destination: target.root.canonicalize().unwrap_or(target.root),
                        kind: options.kind,
                        report: Box::new(report),
                    })
                }
                FileJob::Rename {
                    template,
                    sequence_start,
                    policy,
                    choices,
                    writes_allowed,
                    sync_decisions_sidecars_companions,
                    extension,
                } => Ok(JobOutcome::Rename(source.rename_selection(
                    &targets,
                    &template,
                    sequence_start,
                    policy,
                    &choices,
                    writes_allowed,
                    sync_decisions_sidecars_companions,
                    &extension,
                    &cancellation,
                    |progress| {
                        last = Some(progress);
                        let _ = sender.try_send(JobEvent::Progress(progress));
                    },
                )?)),
                FileJob::Xmp {
                    action,
                    writes_allowed,
                } => {
                    let progress = |progress: XmpProgress| {
                        let _ = sender.try_send(JobEvent::Progress(TransferProgress {
                            files_done: progress.done,
                            files_total: progress.total,
                            ..TransferProgress::default()
                        }));
                    };
                    Ok(match action {
                        XmpAction::Purge => JobOutcome::XmpPurge(source.purge_xmp(
                            &targets,
                            writes_allowed,
                            &cancellation,
                            progress,
                        )?),
                        XmpAction::Export => JobOutcome::XmpExport(source.export_ratings_to_xmp(
                            &targets,
                            writes_allowed,
                            &cancellation,
                            progress,
                        )?),
                        XmpAction::Import => JobOutcome::XmpImport(
                            source.import_decisions_from_xmp(&targets, &cancellation, progress)?,
                        ),
                        XmpAction::Rebuild => JobOutcome::XmpRebuild(
                            source.rebuild_database_from_xmp(&targets, &cancellation, progress)?,
                        ),
                    })
                }
                FileJob::Rotate {
                    photo,
                    writes_allowed,
                } => Ok(JobOutcome::Rotate(source.rotate_clockwise(
                    &photo,
                    writes_allowed,
                    &cancellation,
                )?)),
            })();
            if let Some(progress) = last {
                let _ = sender.send(JobEvent::Progress(progress));
            }
            let _ = sender.send(JobEvent::Finished(Box::new((source, result))));
        })?;
    Ok(receiver)
}

/// Runs a portable database sync on a background thread.
pub fn spawn_portable_sync(
    seed: JobSeed,
    read_only_source: bool,
    action: SyncAction,
    cancellation: CancellationToken,
) -> std::io::Result<Receiver<SyncEvent>> {
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("turbocull-portable-sync".into())
        .spawn(move || {
            crate::platform::priority::lower_current_thread();
            let mut folder = match seed.open() {
                Ok(folder) => folder,
                Err(error) => {
                    let _ = sender.send(SyncEvent::StartFailed(action, error));
                    return;
                }
            };
            let result = match &action {
                SyncAction::Publish => folder.sync_now(read_only_source, &cancellation).map(|status| {
                    format!(
                        "Portable database published (generation {}).",
                        status.last_published_generation
                    )
                }),
                SyncAction::SaveCopy(directory) => {
                    let direct = folder.is_direct();
                    folder.save_decisions_copy(directory).map(|path| {
                        if direct {
                            format!(
                                "Decisions copy saved as {}. To use it later, open a folder and choose Merge Decisions From File.",
                                path.display()
                            )
                        } else {
                            format!(
                                "Decisions copy saved as {}. This folder's own database is still pending; to use the copy later, open the folder and choose Merge Decisions From File.",
                                path.display()
                            )
                        }
                    })
                }
                SyncAction::MergeFile(path) => folder.merge_decisions_file(path).map(|count| {
                    format!(
                        "Merged newer decisions for {count} photo(s) from {}. Photos that do not match this folder were ignored.",
                        path.display()
                    )
                }),
            };
            let _ = sender.send(SyncEvent::Finished(folder, action, result));
        })?;
    Ok(receiver)
}
