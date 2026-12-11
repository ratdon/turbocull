//! Decode and delivery, and the foreground, neighbour and thumbnail lane loops.

use super::*;
use crate::scan_grid_trace::{TileTraceId, TraceTimer};

/// A finished decode: the image, changed-key review metadata, the oriented size of the
/// embedded image it came from for [`SourceUse`], any smaller image that was passed over, and
/// the medium preview size when the viewer fit forced the largest image, plus the largest
/// image's size when a smaller one served the viewer.
pub(super) type Loaded = (
    Result<DecodedPreview, String>,
    Option<CameraMetadata>,
    Option<(u32, u32)>,
    Option<CandidateSkip>,
    (Option<(u32, u32)>, Option<(u32, u32)>),
);

pub(super) fn load(
    reader: &PreviewReader,
    jpeg_reads: &jpeg_reads::JpegReads,
    request: &PreviewRequest,
    max_texture_side: usize,
    viewer_edge: u32,
    tile_trace: Option<TileTraceId>,
) -> Loaded {
    let purpose = match request.visible_mode {
        VisibleMode::Pinned => PreviewPurpose::LargestOnly,
        VisibleMode::Skim => request.kind.purpose(request.size, viewer_edge),
    };
    // The visible photo, its review candidate and its inspection image read as foreground
    // work; every other lane throttles behind them on this device (design Section 2.1).
    let reader = reader.with_reads(request.kind.read_class());
    let trace = match (request.kind, request.visible_mode) {
        (PreviewKind::Thumbnail | PreviewKind::Warming, _) => Some("thumbnail.load"),
        (PreviewKind::Visible | PreviewKind::Nearby, VisibleMode::Skim) => Some("browse.load"),
        _ => None,
    };
    let trace = trace.and_then(|stage| TraceTimer::start().map(|timer| (stage, timer)));
    let mut decode_started = None;
    let mut trace_source = None;
    let read = || {
        reader
            .load_with_metadata(
                &request.photo,
                purpose,
                &request.cancellation,
                (request.kind == PreviewKind::PinnedNearby).then_some(request.pinned_byte_limit),
            )
            .map_err(crate::summaries::folder_error)
    };
    let jpeg = turbocull_core::discovery::PhotoFormat::of(&request.photo.relative_path)
        .is_some_and(|(format, _)| format == turbocull_core::discovery::PhotoFormat::Jpeg);
    let source = if jpeg {
        jpeg_reads.load(
            crate::types::preview_key(&request.photo),
            &request.cancellation,
            || {
                reader
                    .verify_version(&request.photo, &request.cancellation)
                    .map_err(crate::summaries::folder_error)
            },
            read,
        )
    } else {
        read().map(Arc::new)
    };
    let loaded = source.and_then(|source| {
        let (preview, metadata) = &*source;
        if request.cancellation.is_cancelled() {
            return Err("preview cancelled".into());
        }
        // The oriented size of the source, not of the decoded output.
        let source = oriented_size(preview.width, preview.height, preview.orientation);
        let skipped = preview.skipped;
        let medium = (preview.medium, preview.largest);
        if let Some((_, timer)) = &trace {
            trace_source = Some(source);
            decode_started = Some(timer.elapsed_us());
        }
        let image = match request.kind {
            PreviewKind::Inspection => crate::preview_decode::decode_preview_exact_cancellable(
                preview,
                request.size,
                DEFAULT_INSPECTION_BYTES,
                &|| request.cancellation.is_cancelled(),
            )
            .map_err(|error| format!("{error:?}")),
            PreviewKind::Thumbnail | PreviewKind::DerivedThumbnail | PreviewKind::Warming => {
                decode_thumbnail(preview, request.size).map_err(|error| format!("{error:?}"))
            }
            PreviewKind::Visible | PreviewKind::PinnedNearby
                if request.visible_mode == VisibleMode::Pinned =>
            {
                load_pinned(preview, request, [source.0, source.1])
            }
            PreviewKind::Visible
            | PreviewKind::Review
            | PreviewKind::Nearby
            | PreviewKind::PinnedNearby => decode_skim(preview, VIEWER_EDGE, max_texture_side)
                .map_err(|error| format!("{error:?}")),
        };
        image.map(|image| {
            (
                image,
                (request.kind == PreviewKind::Review).then(|| metadata.clone()),
                source,
                skipped,
                medium,
            )
        })
    });
    if let Some((stage, trace)) = trace {
        let elapsed = trace.elapsed_us();
        let read_us = decode_started.unwrap_or(elapsed);
        let decode_us = elapsed - read_us;
        let (width, height) = trace_source.unwrap_or_default();
        let [tile_w, tile_h] = request.size;
        let outcome = if loaded.is_ok() {
            "ready"
        } else if request.cancellation.is_cancelled() {
            "cancelled"
        } else {
            "failed"
        };
        let tile_id = tile_trace.map_or_else(String::new, |id| format!(" tile_id={id}"));
        trace.finish(
            stage,
            format_args!(
                "kind={:?} outcome={outcome} source_w={width} source_h={height} \
                 tile_w={tile_w} tile_h={tile_h} read_us={read_us} decode_us={decode_us} generation={}{tile_id}",
                request.kind, request.generation
            ),
        );
    }
    match loaded {
        Ok((image, metadata, source, skipped, medium)) => {
            (Ok(image), metadata, source.into(), skipped, medium)
        }
        Err(error) => (Err(error), None, None, None, (None, None)),
    }
}

pub(super) fn load_pinned(
    preview: &turbocull_core::preview::EmbeddedPreview,
    request: &PreviewRequest,
    size: [u32; 2],
) -> Result<DecodedPreview, String> {
    let byte_limit = if request.kind == PreviewKind::PinnedNearby {
        request.pinned_byte_limit
    } else {
        u64::MAX
    };
    if (u64::from(size[0]) * u64::from(size[1]))
        .checked_mul(4)
        .is_none_or(|bytes| bytes > byte_limit)
    {
        return Err("Full preview exceeds the pinned prefetch memory limit.".into());
    }
    crate::preview_decode::decode_preview_exact_cancellable(preview, size, byte_limit, &|| {
        request.cancellation.is_cancelled()
    })
    .map_err(|error| format!("{error:?}"))
}

/// Sends a finished result unless it was cancelled; false once the viewer dropped the lane.
pub(super) fn deliver(
    sender: &SyncSender<PreviewResult>,
    context: &eframe::egui::Context,
    request: PreviewRequest,
    (image, metadata, source, skipped, (medium, largest)): Loaded,
    derivations: Option<&Shared>,
    tile_trace: Option<TileTraceId>,
) -> bool {
    if request.cancellation.is_cancelled() {
        if let Some((id, trace)) = tile_trace.zip(TraceTimer::start()) {
            trace.finish(
                "thumbnail.send",
                format_args!("tile_id={id} outcome=cancelled"),
            );
        }
        return true;
    }
    let skim = image.as_ref().ok().filter(|_| {
        request.visible_mode == VisibleMode::Skim
            && matches!(request.kind, PreviewKind::Visible | PreviewKind::Nearby)
    });
    let derivation = derivations
        .zip(skim)
        .map(|(queue, image)| (queue, request.photo.clone(), image.clone()));
    let mut result = PreviewResult {
        kind: request.kind,
        tile_trace,
        generation: request.generation,
        photo: request.photo,
        image,
        metadata,
        source,
        source_use: request.kind.source_use(),
        skipped,
        medium,
        largest,
    };
    if matches!(request.kind, PreviewKind::Thumbnail | PreviewKind::Warming) {
        return send_thumbnail(sender, context, result);
    }
    let sent = if request.visible_mode == VisibleMode::Pinned {
        loop {
            if request.cancellation.is_cancelled() {
                return true;
            }
            match sender.try_send(result) {
                Ok(()) => break true,
                Err(mpsc::TrySendError::Disconnected(_)) => break false,
                Err(mpsc::TrySendError::Full(pending)) => {
                    result = pending;
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
    } else {
        sender.send(result).is_ok()
    };
    context.request_repaint_of(eframe::egui::ViewportId::ROOT);
    if sent && let Some((queue, photo, image)) = derivation {
        let (lock, changed) = &**queue;
        let mut pending = lock.lock().unwrap();
        if let Some(tile) = pending.thumbnail_tile.filter(|_| !pending.stopped) {
            // Keep only two skim images waiting. Regular grid requests still fill skipped tiles.
            if pending.derivations.len() == 2 {
                pending.derivations.pop_front();
            }
            pending.derivations.push_back(ThumbnailDerivation {
                kind: request.kind,
                generation: request.generation,
                photo,
                image,
                tile,
            });
            drop(pending);
            changed.notify_all();
        }
    }
    sent
}

fn send_thumbnail(
    sender: &SyncSender<PreviewResult>,
    context: &eframe::egui::Context,
    result: PreviewResult,
) -> bool {
    let trace = result
        .tile_trace
        .and_then(|id| TraceTimer::start().map(|timer| (id, timer)));
    let sent = sender.send(result).is_ok();
    if let Some((id, trace)) = trace {
        let outcome = if sent { "sent" } else { "disconnected" };
        trace.finish(
            "thumbnail.send",
            format_args!("tile_id={id} outcome={outcome}"),
        );
    }
    context.request_repaint_of(eframe::egui::ViewportId::ROOT);
    sent
}

pub(super) fn finish_derivation(job: ThumbnailDerivation) -> Option<PreviewResult> {
    let tile_trace = TileTraceId::next();
    let trace = tile_trace.zip(TraceTimer::start());
    let thumbnail = thumbnail_from(&job.image, job.tile);
    if let Some((id, trace)) = trace {
        trace.finish(
            "thumbnail.derive",
            format_args!(
                "kind={:?} ready={} generation={} tile_id={id}",
                job.kind,
                thumbnail.is_some(),
                job.generation,
            ),
        );
    }
    thumbnail.map(|image| PreviewResult {
        kind: PreviewKind::DerivedThumbnail,
        tile_trace,
        generation: job.generation,
        photo: job.photo,
        image: Ok(image),
        metadata: None,
        source: None,
        source_use: SourceUse::Thumbnail,
        skipped: None,
        medium: None,
        largest: None,
    })
}

pub(super) fn foreground_lane(
    queue: Shared,
    reader: PreviewReader,
    sender: SyncSender<PreviewResult>,
    context: eframe::egui::Context,
) {
    let (lock, changed) = &*queue;
    loop {
        let (request, max_side, viewer_edge, jpeg_reads) = {
            let mut pending = lock.lock().unwrap();
            while !pending.stopped
                && pending.visible.is_none()
                && pending.review.is_none()
                && pending.inspection.is_none()
            {
                pending = changed.wait(pending).unwrap();
            }
            if pending.stopped {
                return;
            }
            let request = pending
                .visible
                .take()
                .or_else(|| pending.review.take())
                .or_else(|| pending.inspection.take());
            pending.foreground_busy = request.is_some();
            (
                request,
                pending.max_texture_side(),
                pending.viewer_edge(),
                pending.jpeg_reads.clone(),
            )
        };
        let Some(request) = request else { continue };
        let result = (!request.cancellation.is_cancelled())
            .then(|| load(&reader, &jpeg_reads, &request, max_side, viewer_edge, None));
        lock.lock().unwrap().foreground_busy = false;
        changed.notify_all();
        if let Some(result) = result
            && !deliver(&sender, &context, request, result, Some(&queue), None)
        {
            return;
        }
    }
}

/// The sliding window's lane (design Section 5.1): one regular neighbour at a time, behind
/// the visible photo and the rapid-navigation pause.
pub(super) fn neighbour_lane(
    queue: Shared,
    reader: PreviewReader,
    sender: SyncSender<PreviewResult>,
    context: eframe::egui::Context,
) {
    lower_current_thread();
    let (lock, changed) = &*queue;
    loop {
        let (request, max_side, viewer_edge, jpeg_reads) = {
            let mut pending = lock.lock().unwrap();
            loop {
                if pending.stopped {
                    return;
                }
                let now = Instant::now();
                if pending.nearby.is_empty() || pending.foreground_waiting() {
                    pending = changed.wait(pending).unwrap();
                    continue;
                }
                if let Some(until) = pending.paused_until.filter(|until| *until > now) {
                    pending = changed.wait_timeout(pending, until - now).unwrap().0;
                    continue;
                }
                break;
            }
            let request = pending.nearby.pop_front();
            if let Some(request) = &request {
                if request.kind == PreviewKind::PinnedNearby {
                    pending.start_pinned();
                } else {
                    pending.nearby_in_flight = Some(request.photo.clone());
                }
            }
            (
                request,
                pending.max_texture_side(),
                pending.viewer_edge(),
                pending.jpeg_reads.clone(),
            )
        };
        let Some(request) = request else { continue };
        let pinned = request.kind == PreviewKind::PinnedNearby;
        let result = (!request.cancellation.is_cancelled())
            .then(|| load(&reader, &jpeg_reads, &request, max_side, viewer_edge, None));
        {
            let mut pending = lock.lock().unwrap();
            if !pinned {
                pending.nearby_in_flight = None;
            }
        }
        changed.notify_all();
        let sent = result
            .is_none_or(|result| deliver(&sender, &context, request, result, Some(&queue), None));
        if pinned {
            lock.lock().unwrap().pinned_in_flight -= 1;
            changed.notify_all();
        }
        if !sent {
            return;
        }
    }
}

/// The thumbnail pool's lane (design Section 5.2). Some threads can prioritize pinned
/// neighbours. Otherwise they fill the grid and then warm the rest of the folder.
pub(super) fn thumbnail_lane(
    queue: Shared,
    reader: PreviewReader,
    sender: SyncSender<PreviewResult>,
    pinned_sender: Option<SyncSender<PreviewResult>>,
    can_derive: bool,
    context: eframe::egui::Context,
) {
    lower_current_thread();
    let (lock, changed) = &*queue;
    'work: loop {
        let (request, max_side, viewer_edge, jpeg_reads) = {
            let mut pending = lock.lock().unwrap();
            let request = loop {
                if pending.stopped {
                    return;
                }
                let now = Instant::now();
                if pending.foreground_waiting()
                    || (!pinned_work_waits(&pending, pinned_sender.is_some())
                        && (!can_derive || pending.derivations.is_empty())
                        && pending.thumbnails.is_empty()
                        && pending.warming.is_empty())
                {
                    pending = changed.wait(pending).unwrap();
                    continue;
                }
                if let Some(until) = pending.paused_until.filter(|until| *until > now) {
                    pending = changed.wait_timeout(pending, until - now).unwrap().0;
                    continue;
                }
                if pinned_work_waits(&pending, pinned_sender.is_some()) {
                    pending.start_pinned();
                    break pending.nearby.pop_front();
                }
                if can_derive && let Some(job) = pending.derivations.pop_front() {
                    drop(pending);
                    if let Some(result) = finish_derivation(job)
                        && !send_thumbnail(&sender, &context, result)
                    {
                        return;
                    }
                    continue 'work;
                }
                break pending
                    .thumbnails
                    .pop_front()
                    .or_else(|| pending.warming.pop_front());
            };
            pending.view_thumbnails_in_flight += usize::from(
                request
                    .as_ref()
                    .is_some_and(|r| r.kind == PreviewKind::Thumbnail),
            );
            (
                request,
                pending.max_texture_side(),
                pending.viewer_edge(),
                pending.jpeg_reads.clone(),
            )
        };
        let Some(request) = request else { continue };
        let pinned = request.kind == PreviewKind::PinnedNearby;
        let view_thumbnail = request.kind == PreviewKind::Thumbnail;
        let tile_trace = if pinned { None } else { TileTraceId::next() };
        let result = (!request.cancellation.is_cancelled()).then(|| {
            load(
                &reader,
                &jpeg_reads,
                &request,
                max_side,
                viewer_edge,
                tile_trace,
            )
        });
        {
            let mut pending = lock.lock().unwrap();
            pending.view_thumbnails_in_flight = pending
                .view_thumbnails_in_flight
                .saturating_sub(usize::from(view_thumbnail));
        }
        changed.notify_all();
        let sent = result.is_none_or(|result| {
            deliver(
                pinned_sender.as_ref().filter(|_| pinned).unwrap_or(&sender),
                &context,
                request,
                result,
                None,
                tile_trace,
            )
        });
        if pinned {
            lock.lock().unwrap().pinned_in_flight -= 1;
            changed.notify_all();
        }
        if !sent {
            return;
        }

        fn pinned_work_waits(pending: &RequestQueue, can_help: bool) -> bool {
            can_help
                && pending
                    .nearby
                    .front()
                    .is_some_and(|request| request.kind == PreviewKind::PinnedNearby)
        }
    }
}
