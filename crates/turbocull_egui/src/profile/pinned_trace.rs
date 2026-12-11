//! QPC brackets for matching profiling frames to PresentMon's v1 present events.

use std::io::Write;

use super::native_window::counter_frequency;

pub(super) struct Trace {
    label: String,
    start: i64,
    frequency: i64,
    interval: std::time::Duration,
    inputs: Vec<(usize, usize, i64)>,
    frames: Vec<(usize, bool, i64, i64)>,
}

impl Trace {
    pub fn new(label: &str, start: i64, interval: std::time::Duration) -> Self {
        Self {
            label: label.replace(' ', "_"),
            start,
            frequency: counter_frequency(),
            interval,
            inputs: Vec::new(),
            frames: Vec::new(),
        }
    }

    pub fn input(&mut self, step: usize, target: usize, time: i64) {
        self.inputs.push((step, target, time));
    }

    pub fn frame(&mut self, step: usize, sharp: bool, (before, after): (i64, i64)) {
        self.frames.push((step, sharp, before, after));
    }

    pub fn print(self) {
        let mut output = format!(
            "PINTRACE meta {} {} {} {} {}\n",
            self.label,
            std::process::id(),
            self.frequency,
            self.start,
            self.interval.as_millis()
        );
        for (step, target, time) in self.inputs {
            output.push_str(&format!(
                "PINTRACE input {} {step} {target} {time}\n",
                self.label
            ));
        }
        for (step, sharp, before, after) in self.frames {
            output.push_str(&format!(
                "PINTRACE frame {} {step} {} {before} {after}\n",
                self.label,
                u8::from(sharp)
            ));
        }
        print!("{output}");
        if let Some(mut prefix) = std::env::var_os("TURBOCULL_PINNED_TRACE_PREFIX") {
            prefix.push(format!("_{}.txt", self.label));
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(prefix)
                .expect("create pinned trace file without overwriting");
            file.write_all(output.as_bytes())
                .expect("write pinned trace");
        }
    }
}
