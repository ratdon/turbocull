//! Window-level navigation profile (design Section 17.1, plan Phase 3 item 8): drives the
//! real `DesktopApp` frame by frame at about 120 Hz with arrow-key events and grid jumps,
//! and measures first-image time, sliding-window population, input-to-image latency, UI
//! frame times and edit commits, idle and with a JPEG conversion running. Run in release:
//!
//! `cargo test --release -p turbocull_egui --features profiling --bin turbocull profile -- --ignored --nocapture`
//!
//! By default the folder is `target/profile/folder-*`, holding `TURBOCULL_PROFILE_COPIES`
//! (default 20) copies of each private sample ARW; `TURBOCULL_PROFILE_FOLDER` profiles an
//! existing folder instead (only read; local state goes to a scratch folder).
//! `TURBOCULL_PROFILE_ROOT` moves that scratch folder and the report away from the crate
//! `target/` directory, which matters when the build directory is short of space.
//! The report is printed and written to `<root>/navigation.md`.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Event, Key, Modifiers, RawInput};
use turbocull_core::db::PhotoDecision;
use turbocull_core::discovery::PhotoFormat;
use turbocull_core::filesystem::{FileSystemProvider, RelativeLocator};
use turbocull_core::jobs::{CancellationToken, ReadStats};
use turbocull_core::profiling::{
    LATENCY_TABLE_HEADER, LatencySummary, Pattern, Step, navigation_script,
};
use turbocull_core::review::PhotoFilter;
use turbocull_core::settings::SqliteDurability;
use turbocull_egui::platform::priority::lower_current_thread;
use turbocull_egui::platform::{FolderSession, LocalStateAccess};

use super::{DesktopApp, same_record};

mod crop_delivery;
#[allow(dead_code)] // The standalone JPEG probes also use the readback and upload counters.
#[path = "profile/jpeg_gpu.rs"]
mod gpu;
mod jpeg_window;
#[cfg(windows)]
mod native_window;
mod navigation;
#[cfg(windows)]
mod pinned_trace;
mod pinned_viewer;
mod ram_delivery;
mod reads;
mod samples;

use reads::*;
use samples::*;

const FRAME: Duration = Duration::from_micros(8_333);
const SETTLE_LIMIT: Duration = Duration::from_secs(10);
/// How many background readers compete for the folder's device in the read-throttling run.
const COMPETING_READERS: usize = 4;
/// Chunk size of a background reader, the same 8 KiB the core reader and the conversion use.
const COMPETING_CHUNK: usize = 8 * 1024;

struct Harness {
    context: egui::Context,
    frame: eframe::Frame,
    app: DesktopApp,
    events: Vec<Event>,
    frame_times: Vec<Duration>,
    last_frame: Instant,
    max_texture_side: usize,
    /// Window size in points. A 4K-class display at 100 % scaling asks the viewer for a much
    /// larger fit, which can exceed every intermediate preview a camera embeds.
    viewport: [f32; 2],
}

/// Latencies from one scripted run.
#[derive(Clone, Default)]
struct Run {
    /// Input to the matching image being presented, for inputs shown before the next one.
    shown: Vec<Duration>,
    /// Inputs whose image was not presented before the next input arrived.
    overtaken: usize,
    /// Last input to its image.
    settle: Option<Duration>,
    frames: Vec<Duration>,
    /// UI-thread time of each grid jump (page load and request), before its frame.
    jump_calls: Vec<Duration>,
}

/// One held previous/next key, paced by TurboCull (design Section 13.2).
struct SkimRun {
    interval_ms: u32,
    held: Duration,
    /// Skim step to its image being presented.
    shown: Vec<Duration>,
    /// Steps whose image was not presented before the next step.
    unshown: usize,
    frames: Vec<Duration>,
}

fn key(key: Key, pressed: bool, repeat: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat,
        modifiers: Modifiers::NONE,
    }
}

impl Harness {
    /// The same scripted run while `readers` background threads stream the folder's photos on
    /// the same device (design Section 2.1): the throttle's counters and the run's latencies
    /// together are the evidence that background reads wait for the visible photo's read.
    fn run_against_competing_reads(
        &mut self,
        pattern: Pattern,
        count: usize,
        per_second: u32,
        readers: usize,
    ) -> (Run, ReadStats, u64) {
        let folder = self.app.folder.as_ref().expect("an open folder");
        let locators: Vec<RelativeLocator> = folder
            .reviewable_root_photo_keys(&PhotoFilter::default())
            .expect("listed photos")
            .into_iter()
            .filter_map(|key| RelativeLocator::new(vec![key.relative_path]).ok())
            .collect();
        assert!(!locators.is_empty(), "no photos to read");
        let reads = folder.reads();
        let competing = CompetingReads::start(folder, locators, readers);
        // Count only this window, so a thumbnail decode from an earlier step is not counted.
        reads.reset_stats();
        let run = self.run(pattern, count, per_second);
        let stats = reads.stats();
        let reader_bytes = competing.stop();
        (run, stats, reader_bytes)
    }

    fn frame(&mut self) {
        let mut output = self.frame_output();
        output.textures_delta.clear();
    }

    fn frame_output(&mut self) -> egui::FullOutput {
        let mut events = vec![Event::ModifiersChanged(Modifiers::NONE)];
        events.append(&mut self.events);
        let started = Instant::now();
        let app = &mut self.app;
        let frame = &mut self.frame;
        let output = self.context.run_ui(
            RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(self.viewport[0], self.viewport[1]),
                )),
                events,
                max_texture_side: Some(self.max_texture_side),
                ..Default::default()
            },
            |ui| eframe::App::ui(app, ui, frame),
        );
        self.frame_times.push(started.elapsed());
        self.last_frame = started;
        output
    }

    /// Runs frames at the frame rate until `deadline`.
    fn frames_until(&mut self, deadline: Instant) {
        loop {
            let next = self.last_frame + FRAME;
            let now = Instant::now();
            if now >= deadline {
                return;
            }
            if next > now {
                std::thread::sleep(next.min(deadline) - now);
                if next > deadline {
                    return;
                }
            }
            self.frame();
        }
    }

    fn presented(&self) -> bool {
        match (&self.app.presented_photo, &self.app.selected_photo) {
            (Some(shown), Some(selected)) => same_record(&shown.photo, selected),
            _ => false,
        }
    }

    /// Frames until the displayed photo is presented; the time taken, or `None` on timeout.
    fn wait_presented(&mut self, since: Instant) -> Option<Duration> {
        while !self.presented() {
            if since.elapsed() > SETTLE_LIMIT {
                return None;
            }
            self.frames_until(Instant::now() + FRAME);
        }
        Some(since.elapsed())
    }

    fn jump(&mut self, index: usize) {
        let photo = self
            .app
            .folder
            .as_ref()
            .unwrap()
            .reviewable_root_photo_range(&self.app.photo_view, index, 1)
            .unwrap()
            .pop()
            .unwrap();
        self.app.show_from_grid(photo);
    }

    fn run(&mut self, pattern: Pattern, count: usize, per_second: u32) -> Run {
        let script = navigation_script(pattern, count, per_second);
        self.frame_times.clear();
        let mut run = Run::default();
        let start = Instant::now();
        let mut pending: Option<Instant> = None;
        for scripted in &script {
            let due = start + scripted.at;
            while Instant::now() < due {
                self.frames_until(due.min(Instant::now() + FRAME));
                if let Some(since) = pending
                    && self.presented()
                {
                    run.shown.push(since.elapsed());
                    pending = None;
                }
            }
            if pending.take().is_some() {
                run.overtaken += 1;
            }
            match scripted.step {
                Step::Next | Step::Previous => {
                    let arrow = if scripted.step == Step::Next {
                        Key::ArrowRight
                    } else {
                        Key::ArrowLeft
                    };
                    // A tap: each press is new, never an auto-repeat.
                    self.events.push(key(arrow, true, false));
                    self.events.push(key(arrow, false, false));
                    let input = Instant::now();
                    self.frame();
                    pending = Some(input);
                }
                Step::Jump(index) => {
                    let input = Instant::now();
                    self.jump(index);
                    run.jump_calls.push(input.elapsed());
                    self.frame();
                    pending = Some(input);
                }
            }
            if let Some(since) = pending
                && self.presented()
            {
                run.shown.push(since.elapsed());
                pending = None;
            }
        }
        if let Some(since) = pending {
            run.settle = self.wait_presented(since);
        } else {
            run.settle = Some(Duration::ZERO);
        }
        run.frames = std::mem::take(&mut self.frame_times);
        run
    }

    /// Holds the next-photo key for `held` with the session skim interval set to
    /// `interval_ms`, and times each skim step to its image.
    fn skim(&mut self, interval_ms: u32, held: Duration) -> SkimRun {
        self.frame_times.clear();
        self.app.skim_interval_ms = interval_ms;
        let mut run = SkimRun {
            interval_ms,
            held,
            shown: Vec::new(),
            unshown: 0,
            frames: Vec::new(),
        };
        self.events.push(key(Key::ArrowRight, true, false));
        let start = Instant::now();
        let mut current = self.app.selected_photo.clone();
        let mut pending: Option<Instant> = None;
        while start.elapsed() < held {
            self.frames_until(Instant::now() + FRAME);
            let selected = self.app.selected_photo.clone();
            let moved = match (&selected, &current) {
                (Some(selected), Some(current)) => !same_record(selected, current),
                (selected, current) => selected.is_some() != current.is_some(),
            };
            if moved {
                if pending.take().is_some() {
                    run.unshown += 1;
                }
                pending = Some(Instant::now());
                current = selected;
            }
            if let Some(since) = pending
                && self.presented()
            {
                run.shown.push(since.elapsed());
                pending = None;
            }
        }
        self.events.push(key(Key::ArrowRight, false, false));
        self.frame();
        run.frames = std::mem::take(&mut self.frame_times);
        run
    }
}

/// A sample copy must be a readable file of the same length with the same bytes, whether it
/// shares the original's blocks or is written out; the profile measures what it reads back.
#[test]
fn a_cloned_sample_is_a_separate_file_with_the_same_bytes() {
    let root = std::env::temp_dir().join(format!(
        "turbocull-profile-clone-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    let source = root.join("source.arw");
    let bytes: Vec<u8> = (0..(300 * 1024u32)).map(|at| (at % 251) as u8).collect();
    fs::write(&source, &bytes).unwrap();

    let method = clone_sample(&source, &root.join("clone.arw"));
    let clone = root.join("clone.arw");
    assert_eq!(fs::read(&clone).unwrap(), bytes);
    assert_eq!(
        fs::metadata(&clone).map(|meta| meta.len()).ok(),
        Some(bytes.len() as u64)
    );
    // Two names must not be one file: the scan records a distinct native identity per photo.
    fs::write(&source, b"changed").unwrap();
    assert_eq!(fs::read(&clone).unwrap(), bytes);

    // The method reported for a copy is the one that actually happened, so the report cannot
    // claim sharing a byte copy did not get.
    assert_eq!(method, clone_sample(&source, &root.join("second.arw")));
    assert_eq!(fs::read(root.join("second.arw")).unwrap(), b"changed");
    fs::remove_dir_all(&root).unwrap();
}

/// The read-throttling line reports what the throttle actually counted and compares the
/// competing run with the same script run alone, so a run that waited for nothing says so.
#[test]
fn the_read_throttle_note_names_the_waits_and_the_comparison() {
    let competing = Run {
        shown: vec![Duration::from_millis(3); 59],
        overtaken: 1,
        settle: Some(Duration::from_millis(4)),
        ..Run::default()
    };
    let alone = Run {
        shown: vec![Duration::from_millis(2); 60],
        ..Run::default()
    };
    let stats = ReadStats {
        foreground_reads: 60,
        waits: 120,
        waited: Duration::from_millis(900),
        longest_wait: Duration::from_millis(40),
        timed_out: 0,
        background_bytes: 512 * 1024 * 1024,
    };
    let note = read_throttle_note(&stats, 768 * 1024 * 1024, &competing, Some(&alone));
    assert!(
        note.starts_with("59 of 61 inputs shown, 1 overtaken"),
        "{note}"
    );
    assert!(note.contains("streamed 768 MiB"), "{note}");
    assert!(note.contains("120 time(s)"), "{note}");
    assert!(note.contains("512 MiB"), "{note}");
    assert!(note.contains("p95 of 2.0 ms"), "{note}");

    // Nothing waited and there is nothing to compare against: the line says both.
    let idle = read_throttle_note(&ReadStats::default(), 0, &alone, None);
    assert!(
        idle.starts_with("60 of 60 inputs shown, 0 overtaken"),
        "{idle}"
    );
    assert!(idle.contains("streamed 0 MiB"), "{idle}");
    assert!(idle.contains("0 time(s)"), "{idle}");
    assert!(!idle.contains("p95 of"), "{idle}");
}
