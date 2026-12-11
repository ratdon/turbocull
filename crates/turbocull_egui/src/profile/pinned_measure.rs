use super::*;

#[derive(Clone, Copy, Debug, Default)]
struct Arrivals {
    viewer: Option<Duration>,
    native: Option<Duration>,
    crop: Option<Duration>,
    any: Option<Duration>,
}

impl Arrivals {
    fn record(&mut self, detail: FrameDetail, latency: Duration) {
        let arrival = match detail {
            FrameDetail::None => return,
            FrameDetail::Viewer => &mut self.viewer,
            FrameDetail::Native => &mut self.native,
            FrameDetail::Crop => &mut self.crop,
        };
        arrival.get_or_insert(latency);
        self.any.get_or_insert(latency);
    }
}

pub(super) fn measure(
    viewer: &mut Harness,
    gpu: &mut FrameRenderer,
    keys: &[crate::PreviewKey],
    label: &str,
    mut prototype: Option<&mut Prototype>,
) {
    let interval_ms = match std::env::var("TURBOCULL_PINNED_INTERVAL_MS") {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => "100".to_owned(),
        Err(error) => panic!("invalid TURBOCULL_PINNED_INTERVAL_MS: {error}"),
    };
    let interval = match interval_ms.as_str() {
        "100" => Duration::from_millis(100),
        "150" => Duration::from_millis(150),
        "200" => Duration::from_millis(200),
        _ => panic!("TURBOCULL_PINNED_INTERVAL_MS must be 100, 150 or 200"),
    };
    println!("Pinned input interval and deadline: {interval_ms} ms");
    let mut forward = Vec::new();
    let mut reverse = Vec::new();
    let mut max_input_lag = Duration::ZERO;
    let mut final_late = None;
    #[cfg(windows)]
    let trace_start = gpu
        .surface
        .as_ref()
        .map(|_| super::super::native_window::counter());
    let start = Instant::now();
    #[cfg(windows)]
    let mut trace =
        trace_start.map(|time| super::super::pinned_trace::Trace::new(label, time, interval));
    let targets = (1..=FORWARD).chain((FORWARD - REVERSE..FORWARD).rev());
    for (step, target) in targets.enumerate() {
        let due = start + interval * step as u32;
        let next = due + interval;
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        let (arrow, samples) = if step < FORWARD {
            (Key::ArrowRight, &mut forward)
        } else {
            (Key::ArrowLeft, &mut reverse)
        };
        #[cfg(windows)]
        if let Some(trace) = &mut trace {
            trace.input(step, target, super::super::native_window::counter());
        }
        viewer
            .events
            .extend([key(arrow, true, false), key(arrow, false, false)]);
        let input = Instant::now();
        max_input_lag = max_input_lag.max(input.saturating_duration_since(due));
        if let Some(trial) = prototype.as_deref_mut() {
            trial.window.update(target, step < FORWARD);
        }
        let mut observed = Arrivals::default();
        loop {
            let frame = Instant::now();
            let detail = paint(viewer, gpu, keys, target, prototype.as_deref_mut());
            #[cfg(windows)]
            if let Some(trace) = &mut trace {
                trace.frame(
                    step,
                    detail.primary(prototype.is_some()),
                    gpu.present_bounds.expect("native present"),
                );
            }
            let done = Instant::now();
            assert_eq!(
                viewer
                    .app
                    .selected_photo
                    .as_ref()
                    .map(crate::preview_key)
                    .as_ref(),
                Some(&keys[target]),
                "navigation target mismatch at step {step}"
            );
            assert!(
                viewer.app.image_error.is_none(),
                "viewer reports a decode error"
            );
            gpu.sample_allocator();
            if done < next {
                observed.record(detail, done - input);
            }
            if frame + TICK >= next || Instant::now() >= next {
                break;
            }
            std::thread::sleep((frame + TICK).saturating_duration_since(Instant::now()));
        }
        let primary = if prototype.is_some() {
            observed.native.or(observed.crop)
        } else {
            observed.viewer
        };
        if step + 1 == FORWARD + REVERSE && primary.is_none() {
            let mut settled = observed;
            loop {
                let frame = Instant::now();
                let detail = paint(viewer, gpu, keys, target, prototype.as_deref_mut());
                settled.record(detail, input.elapsed());
                gpu.sample_allocator();
                assert!(
                    viewer.app.image_error.is_none(),
                    "viewer reports a decode error"
                );
                if detail.primary(prototype.is_some()) {
                    break;
                }
                assert!(
                    input.elapsed() < SETTLE_LIMIT,
                    "no full-detail frame on settle"
                );
                std::thread::sleep(TICK.saturating_sub(frame.elapsed()));
            }
            final_late = Some(settled);
        }
        samples.push(observed);
    }
    println!(
        "Pinned viewer {label}: max input lag {max_input_lag:?}, last input first frames including late {final_late:?}"
    );
    for (direction, arrivals) in [("forward", forward), ("reverse", reverse)] {
        for (kind, select) in [
            (
                "viewer full-detail",
                (|a: &Arrivals| a.viewer) as fn(&Arrivals) -> Option<Duration>,
            ),
            ("native prototype", |a: &Arrivals| a.native),
            ("delivered crop", |a: &Arrivals| a.crop),
            ("any full-detail", |a: &Arrivals| a.any),
        ] {
            let samples: Vec<_> = arrivals.iter().filter_map(select).collect();
            let one_frame = samples.iter().filter(|&&time| time <= TICK).count();
            println!(
                "{direction} {kind}: before next input {}/{}, <= 16.667 ms {one_frame}/{}, {:?}",
                samples.len(),
                arrivals.len(),
                arrivals.len(),
                LatencySummary::of(&samples)
            );
        }
    }

    #[cfg(windows)]
    if let Some(trace) = trace {
        trace.print();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrivals_count_fallback_and_crop_once_per_input() {
        let mut arrivals = Arrivals::default();
        arrivals.record(FrameDetail::None, Duration::from_millis(1));
        arrivals.record(FrameDetail::Viewer, Duration::from_millis(20));
        arrivals.record(FrameDetail::Viewer, Duration::from_millis(30));
        arrivals.record(FrameDetail::Crop, Duration::from_millis(40));
        assert_eq!(arrivals.viewer, Some(Duration::from_millis(20)));
        assert_eq!(arrivals.crop, Some(Duration::from_millis(40)));
        assert_eq!(arrivals.any, arrivals.viewer);
        assert_eq!(arrivals.native, None);
    }

    #[test]
    fn frame_classification_requires_drawn_full_detail() {
        let photo = egui::TextureId::User(1);
        let native = egui::TextureId::User(2);
        let mut mesh = egui::Mesh::with_texture(photo);
        mesh.add_rect_with_uv(
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        let job = egui::ClippedPrimitive {
            clip_rect: egui::Rect::EVERYTHING,
            primitive: egui::epaint::Primitive::Mesh(mesh),
        };
        let classify = |photo_id, native_id, cross, full| {
            classify_frame(&mut [job.clone()], photo_id, native_id, cross, full)
        };
        assert_eq!(classify(None, None, true, true), FrameDetail::None);
        assert_eq!(classify(Some(photo), None, true, false), FrameDetail::None);
        assert_eq!(classify(Some(photo), None, true, true), FrameDetail::Viewer);
        assert_eq!(
            classify(Some(photo), Some(native), true, false),
            FrameDetail::Crop
        );
        assert_eq!(
            classify(Some(photo), Some(native), false, false),
            FrameDetail::Native
        );
        assert!(!FrameDetail::Viewer.primary(true));
        assert!(FrameDetail::Viewer.primary(false));
    }
}
