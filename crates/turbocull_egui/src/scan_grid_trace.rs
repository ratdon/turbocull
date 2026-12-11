//! Opt-in timings for discovery and the thumbnail grid (TASK_245).

use std::fmt;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

static ORIGIN: OnceLock<Option<Instant>> = OnceLock::new();
static NEXT_TILE: AtomicU64 = AtomicU64::new(1);

#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct TileTraceId(NonZeroU64);

impl TileTraceId {
    pub(crate) fn next() -> Option<Self> {
        TraceTimer::origin()?;
        NonZeroU64::new(NEXT_TILE.fetch_add(1, Ordering::Relaxed)).map(Self)
    }
}

impl fmt::Display for TileTraceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[doc(hidden)]
pub struct TraceTimer {
    origin: Instant,
    started: Instant,
}

impl TraceTimer {
    fn origin() -> Option<Instant> {
        *ORIGIN.get_or_init(|| {
            std::env::var_os("TURBOCULL_TRACE_SCAN_GRID")
                .is_some()
                .then(Instant::now)
        })
    }

    pub fn start() -> Option<Self> {
        Some(Self {
            origin: Self::origin()?,
            started: Instant::now(),
        })
    }

    pub fn elapsed_us(&self) -> u128 {
        self.started.elapsed().as_micros()
    }

    pub fn finish(self, stage: &str, fields: fmt::Arguments<'_>) {
        let elapsed_us = self.elapsed_us();
        let start_us = self.started.duration_since(self.origin).as_micros();
        // A closed diagnostic stream must not stop a scan or a preview lane.
        let _ = writeln!(
            io::stderr().lock(),
            "scan-grid stage={stage} start_us={start_us} elapsed_us={elapsed_us} {fields}"
        );
    }
}
