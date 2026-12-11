//! The background-class worker budget.

/// Logical cores kept free for the UI thread and the visible-photo decode (design Section 2.1).
pub const FOREGROUND_RESERVED_CORES: usize = 2;

/// Workers the sliding preview window asks for (design Section 5.1): one decode at a time.
pub const NEARBY_WORKERS: usize = 1;
/// Workers a transfer, rename, XMP or sync job asks for. These jobs are sequential per
/// bundle, so one worker each is what they can use.
pub const TRANSFER_WORKERS: usize = 1;

/// The background classes of design Section 2.1, in the order their pools are sized: nearby
/// previews and the visible thumbnail view, then adjacent thumbnail views, analysis,
/// optional whole-folder thumbnail loading, and finally conversion and transfers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackgroundClass {
    Nearby,
    ThumbnailView,
    Analysis,
    ThumbnailWarming,
    Conversion,
    Transfer,
}

impl BackgroundClass {
    /// Every class, highest priority first: the allocation order of [`BackgroundPlan`].
    pub const ALL: [BackgroundClass; 6] = [
        Self::Nearby,
        Self::ThumbnailView,
        Self::Analysis,
        Self::ThumbnailWarming,
        Self::Conversion,
        Self::Transfer,
    ];

    /// Position in [`BackgroundClass::ALL`], which is the allocation order.
    fn index(self) -> usize {
        match self {
            Self::Nearby => 0,
            Self::ThumbnailView => 1,
            Self::Analysis => 2,
            Self::ThumbnailWarming => 3,
            Self::Conversion => 4,
            Self::Transfer => 5,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Nearby => "Sliding preview window",
            Self::ThumbnailView => "Grid thumbnail views",
            Self::Analysis => "Analysis",
            Self::ThumbnailWarming => "Whole-folder thumbnails",
            Self::Conversion => "JPEG conversion",
            Self::Transfer => "Transfers, sidecars and sync",
        }
    }

    /// Workers this class asks for before the shared budget limits it. Each cap bounds what
    /// one class may hold in flight (decoded tiles, preview buffers, output files).
    pub fn requested_workers(self) -> usize {
        match self {
            Self::Nearby => NEARBY_WORKERS,
            Self::ThumbnailView | Self::ThumbnailWarming => crate::thumbnails::THUMBNAIL_WORKER_CAP,
            Self::Analysis => crate::analysis::ANALYSIS_WORKER_CAP,
            Self::Conversion => crate::export::MAX_CONVERSION_WORKERS,
            Self::Transfer => TRANSFER_WORKERS,
        }
    }

    /// False for conversion: it runs on every idle core at lower OS priority and pauses for
    /// navigation (design ARC-14), so it takes no share of the ranked budget.
    pub fn ranked(self) -> bool {
        !matches!(self, Self::Conversion)
    }
}

/// How many workers every background class gets on one machine, from **one** shared budget
/// (design Section 2.1: pools sized from the logical cores left after the foreground
/// reservation). The reservation therefore covers the whole app rather than each pool
/// separately: a class that is handed fewer workers than it asked for yields more often, and
/// a machine too small for the ranking still runs every class with a single worker.
/// Conversion is outside the ranking: it takes every idle core (design ARC-14).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BackgroundPlan {
    logical_cores: usize,
    probe_failed: bool,
    reserved: usize,
    workers: [usize; BackgroundClass::ALL.len()],
}

impl BackgroundPlan {
    /// The plan for a machine with `logical_cores` logical cores.
    pub fn for_cores(logical_cores: usize) -> Self {
        Self::with_reservation(logical_cores, FOREGROUND_RESERVED_CORES)
    }

    pub fn with_reservation(logical_cores: usize, reserved: usize) -> Self {
        let budget = logical_cores.saturating_sub(reserved);
        let mut remaining = budget;
        let mut workers = [1; BackgroundClass::ALL.len()];
        for (index, class) in BackgroundClass::ALL.iter().enumerate() {
            if !class.ranked() {
                // Every idle core (design ARC-14), without taking a share from the ranking.
                workers[index] = class.requested_workers().clamp(1, budget.max(1));
                continue;
            }
            // At least one worker per class, so nothing is starved on a small machine; only
            // the classes above it in the ranking take more than one.
            let granted = class.requested_workers().clamp(1, remaining.max(1));
            workers[index] = granted;
            remaining = remaining.saturating_sub(granted);
        }
        Self {
            logical_cores,
            probe_failed: false,
            reserved,
            workers,
        }
    }

    /// This machine's plan, computed once. Every class reads its worker count from here, so
    /// the preview lanes and a background job cannot each claim the same cores.
    pub fn here() -> &'static Self {
        static PLAN: std::sync::OnceLock<BackgroundPlan> = std::sync::OnceLock::new();
        PLAN.get_or_init(|| Self::from_parallelism(std::thread::available_parallelism()))
    }

    pub(super) fn from_parallelism(result: std::io::Result<std::num::NonZeroUsize>) -> Self {
        let mut plan = Self::for_cores(
            result
                .as_ref()
                .map_or(FOREGROUND_RESERVED_CORES, |n| n.get()),
        );
        plan.probe_failed = result.is_err();
        plan
    }

    pub fn describe_parallelism(&self) -> String {
        if self.probe_failed {
            format!(
                "{} logical cores (fallback estimate; CPU probe failed)",
                self.logical_cores
            )
        } else {
            format!("{} logical cores available at startup", self.logical_cores)
        }
    }

    pub fn logical_cores(&self) -> usize {
        self.logical_cores
    }

    pub fn reserved(&self) -> usize {
        self.reserved
    }

    /// Cores left for background work after the foreground reservation.
    pub fn budget(&self) -> usize {
        self.logical_cores.saturating_sub(self.reserved)
    }

    pub fn workers(&self, class: BackgroundClass) -> usize {
        self.workers[class.index()]
    }

    /// True when a ranked `class` runs on fewer workers than it asked for, so it yields more
    /// often. Conversion is sized by the idle cores, never by the ranking.
    pub fn limited(&self, class: BackgroundClass) -> bool {
        class.ranked() && self.workers(class) < class.requested_workers()
    }

    /// One line naming the machine, the reservation and every class's share, for the settings
    /// readout and the profiling report (the evidence behind these numbers).
    pub fn describe(&self) -> String {
        let classes = BackgroundClass::ALL.map(|class| {
            let asked = class.requested_workers();
            let workers = self.workers(class);
            format!(
                "{label} {workers}{limited}",
                label = class.label(),
                limited = if self.limited(class) {
                    format!(" of {asked}")
                } else if !class.ranked() {
                    " on idle cores".to_owned()
                } else {
                    String::new()
                },
            )
        });
        format!(
            "{}, {} reserved for culling, {} shared: {}.",
            self.describe_parallelism(),
            self.reserved,
            self.budget(),
            classes.join(", ")
        )
    }
}
