//! One-minute visible run planner and 5-vs-5 disturbance comparator (#173).
//!
//! This module is a planner/comparator only. It builds a three-phase schedule value
//! and judges recorded serial vs side-by-side run metrics. It wires into no away
//! execution, shortens no real measurement, and changes no ceiling: every
//! `VisibleRunSchedule` carries `ceilings_unchanged: true`, and ADR 0006's values in
//! the repo-root `release.toml` are never hardcoded here. Ceiling verdicts arrive as
//! explicit caller-supplied inputs on every run ([`CeilingVerdicts`]) -- judged by the
//! caller against the committed ceilings (`settings.memory.open_mb`/`closed_mb`/
//! `graphics_mb`, `[settings.latency]`, `notch.memory.expanded_mb`/`compact_mb` in
//! `release.toml`, and the product idle-CPU gate for the idle verdict). A missing
//! verdict (`None`) is a disturbance, never a pass.
//!
//! Schedule (all opt-ins explicit, defaults preserve today's serial run):
//! Phase 1 `Countdown` (30s default, 5s only with `short_countdown_approved`), Phase 2
//! `SettingsLatencySolo` (latency always strictly solo), Phase 3
//! `NotchMemoryAndSettingsSideBySide` runs Notch memory (full `Settled` rule preserved,
//! dormant readings `needs_window: false`) alongside the non-latency Settings checks
//! only when `allow_side_by_side && eligible_for_side_by_side`; otherwise Phase 3's
//! tasks stay strictly serial. The builder cannot know comparator eligibility, so it
//! is an explicit input field rather than silently assuming side-by-side is allowed.
//!
//! Comparator (`compare_serial_vs_side_by_side`, requires >= 5 runs per side): fail-closed.
//! Any side-by-side run with `notch_settled_ok == false` (even if serial runs are also
//! unsettled), any ceiling-verdict flip vs a unanimous serial baseline, any mixed
//! (unstable) serial verdict, any missing verdict, any invalid metric, or any memory /
//! latency / idle-CPU degradation over its threshold -- by mean delta *or* worst-case
//! delta -- yields `StaySerial` naming every disturbed metric. Deltas are signed
//! side-by-side minus serial (`mean = mean(sbs) - mean(serial)`,
//! `worst = max(sbs) - max(serial)`), so negative deltas are improvements, never
//! degradation. Thresholds are strict `>` in `f64` with no tolerance band: a
//! true-decimal boundary delta may round over and stay serial (fail-closed). Only zero-disturbance comparisons are `EligibleForSideBySide`, still
//! merely naming the schedule may go side-by-side; it activates nothing by itself.
//!
//! Away wall time is reported, never gated and never faked: mean and p95 for serial and
//! side-by-side, each flagged against the 55..=100s target from the measured values.
//! p95 is the nearest-rank method: sort ascending, take rank `ceil(0.95 * n)` (1-based;
//! for n = 5 that is the maximum, for n = 20 the 19th smallest).

use serde::Serialize;

/// Default quiet window before a visible run, seconds.
pub const DEFAULT_QUIET_SECONDS: u64 = 30;

/// Opt-in short quiet window, seconds; only with explicit approval, never default.
pub const SHORT_QUIET_SECONDS: u64 = 5;

/// Alias pinning the dispatch name for the opt-in short countdown.
pub const SHORT_COUNTDOWN_SECONDS: u64 = SHORT_QUIET_SECONDS;

/// Minimum runs per side before a comparison may be eligible.
pub const MIN_COMPARISON_RUNS: usize = 5;

/// Memory disturbance threshold, MB: mean or worst delta strictly over this fails.
pub const MEMORY_DISTURBANCE_THRESHOLD_MB: f64 = 0.5;

/// Latency disturbance threshold, ms: mean or worst delta strictly over this fails.
pub const LATENCY_DISTURBANCE_THRESHOLD_MS: f64 = 5.0;

/// Idle-CPU disturbance threshold, percent: mean or worst delta strictly over fails.
pub const IDLE_CPU_DISTURBANCE_THRESHOLD_PCT: f64 = 0.05;

/// Reported-only away wall-time target window, seconds (lower bound).
pub const AWAY_TARGET_MIN_SECS: f64 = 55.0;

/// Reported-only away wall-time target window, seconds (upper bound).
pub const AWAY_TARGET_MAX_SECS: f64 = 100.0;

/// ADR 0006 ceilings stay unchanged on every schedule and verdict from this module.
pub const CEILINGS_UNCHANGED: bool = true;

/// Notch memory keeps its full `Settled` rule in every schedule from this module.
pub const NOTCH_SETTLED_PRESERVED: bool = true;

/// Dormant Notch readings need no settled window of their own.
pub const DORMANT_NEEDS_WINDOW: bool = false;

/// Phase 2 tasks: Settings latency checks, always strictly solo.
pub const SETTINGS_LATENCY_SOLO_TASKS: &[&str] = &[
    "settings_open_latency",
    "settings_first_frame_latency",
    "settings_tab_switch_latency",
];

/// Phase 3 tasks: Notch memory plus the non-latency Settings checks. These run
/// alongside each other only when Phase 3 is parallel; latency is never among them.
pub const PHASE3_SERIAL_OR_PARALLEL_TASKS: &[&str] = &[
    "notch_memory",
    "settings_idle_cpu",
    "settings_close_memory",
    "settings_window_order",
];

/// Explicit opt-ins for [`build_visible_schedule`]. Every field defaults to `false`:
/// the default schedule is today's serial run with the 30s quiet window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct VisibleScheduleOptions {
    /// Approve the 5s short countdown instead of the default 30s quiet window.
    pub short_countdown_approved: bool,
    /// Request Phase 3 side-by-side execution (never sufficient on its own).
    pub allow_side_by_side: bool,
    /// Comparator eligibility from a zero-disturbance 5-vs-5 proof, supplied
    /// explicitly by the caller. The builder cannot know this on its own.
    pub eligible_for_side_by_side: bool,
}

/// One phase of the three-phase visible schedule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum VisiblePhase {
    /// Phase 1: the quiet window before any measurement.
    Countdown {
        /// Quiet seconds for this schedule (30 default, 5 only when approved).
        quiet_seconds: u64,
    },
    /// Phase 2: Settings open/first-frame/tab-switch latency, strictly solo so
    /// nothing perturbs latency frames.
    SettingsLatencySolo,
    /// Phase 3: Notch memory alongside the non-latency Settings checks when
    /// `parallel`, otherwise those same tasks strictly serial. The variant names
    /// the phase grouping; `parallel` is the execution mode inside it.
    NotchMemoryAndSettingsSideBySide {
        /// Whether Phase 3's tasks run alongside each other.
        parallel: bool,
        /// Dormant readings need no window; always `false` on built schedules.
        dormant_needs_window: bool,
        /// Notch keeps its full `Settled` rule; always `true` on built schedules.
        notch_settled_preserved: bool,
    },
}

impl VisiblePhase {
    /// Phase 2 is the only solo phase.
    pub const fn is_solo(self) -> bool {
        matches!(self, Self::SettingsLatencySolo)
    }

    /// Only an active (allowed *and* eligible) Phase 3 is parallel.
    pub const fn is_parallel(self) -> bool {
        matches!(
            self,
            Self::NotchMemoryAndSettingsSideBySide { parallel: true, .. }
        )
    }

    /// The named tasks of this phase. Latency tasks appear only in Phase 2.
    pub const fn tasks(self) -> &'static [&'static str] {
        match self {
            Self::Countdown { .. } => &["quiet_window"],
            Self::SettingsLatencySolo => SETTINGS_LATENCY_SOLO_TASKS,
            Self::NotchMemoryAndSettingsSideBySide { .. } => PHASE3_SERIAL_OR_PARALLEL_TASKS,
        }
    }
}

/// The built three-phase schedule: phase values plus the invariant flags asserted
/// in the type -- ceilings unchanged, Notch `Settled` preserved, dormant readings
/// needing no window -- on every schedule, parallel or serial.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VisibleRunSchedule {
    /// `Countdown`, `SettingsLatencySolo`, then Phase 3, in execution order.
    pub phases: Vec<VisiblePhase>,
    /// Quiet seconds of Phase 1 (30 default; 5 only when explicitly approved).
    pub quiet_seconds: u64,
    /// Echo of the option: the short countdown was explicitly approved.
    pub short_countdown_approved: bool,
    /// Echo of the option: side-by-side was requested at all.
    pub allow_side_by_side: bool,
    /// Echo of the option: the caller supplied comparator eligibility.
    pub eligible_for_side_by_side: bool,
    /// Phase 3 runs parallel only when both explicit inputs above are `true`.
    pub side_by_side_active: bool,
    /// Always `true`: neither the schedule nor any verdict here relaxes a ceiling.
    pub ceilings_unchanged: bool,
    /// Always `true`: Notch memory keeps its full `Settled` rule.
    pub notch_settled_preserved: bool,
    /// Always `false`: dormant readings declare they need no window.
    pub dormant_needs_window: bool,
}

/// Build the dormant-by-default three-phase schedule. See the module docs: Phase 3
/// is parallel only with `allow_side_by_side && eligible_for_side_by_side`, the 5s
/// countdown only with `short_countdown_approved`, and latency is always solo.
pub fn build_visible_schedule(options: VisibleScheduleOptions) -> VisibleRunSchedule {
    let quiet_seconds = if options.short_countdown_approved {
        SHORT_QUIET_SECONDS
    } else {
        DEFAULT_QUIET_SECONDS
    };
    let side_by_side_active = options.allow_side_by_side && options.eligible_for_side_by_side;
    VisibleRunSchedule {
        phases: vec![
            VisiblePhase::Countdown { quiet_seconds },
            VisiblePhase::SettingsLatencySolo,
            VisiblePhase::NotchMemoryAndSettingsSideBySide {
                parallel: side_by_side_active,
                dormant_needs_window: DORMANT_NEEDS_WINDOW,
                notch_settled_preserved: NOTCH_SETTLED_PRESERVED,
            },
        ],
        quiet_seconds,
        short_countdown_approved: options.short_countdown_approved,
        allow_side_by_side: options.allow_side_by_side,
        eligible_for_side_by_side: options.eligible_for_side_by_side,
        side_by_side_active,
        ceilings_unchanged: CEILINGS_UNCHANGED,
        notch_settled_preserved: NOTCH_SETTLED_PRESERVED,
        dormant_needs_window: DORMANT_NEEDS_WINDOW,
    }
}

/// Per-metric ceiling verdicts for one run, supplied explicitly by the caller and
/// judged against the committed `release.toml` ceilings (see module docs). `None`
/// means the verdict is missing: the comparator treats it as a disturbance, never
/// as a pass, and this module never derives a verdict from a hardcoded number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct CeilingVerdicts {
    /// `settings_open_ms` against the caller's latency ceiling.
    pub settings_open_ok: Option<bool>,
    /// `settings_first_frame_ms` against the caller's latency ceiling.
    pub settings_first_frame_ok: Option<bool>,
    /// `settings_memory_open_mb` against `settings.memory.open_mb`.
    pub settings_memory_open_ok: Option<bool>,
    /// `settings_close10_mb` against the caller's closed-memory ceiling.
    pub settings_close10_ok: Option<bool>,
    /// `settings_graphics_mb` against `settings.memory.graphics_mb`.
    pub settings_graphics_ok: Option<bool>,
    /// `settings_idle_cpu_max_pct` against the caller's idle-CPU ceiling.
    pub settings_idle_cpu_ok: Option<bool>,
    /// `notch_expanded_mb` against `notch.memory.expanded_mb`.
    pub notch_expanded_ok: Option<bool>,
    /// `notch_compact_mb` against `notch.memory.compact_mb`.
    pub notch_compact_ok: Option<bool>,
}

impl CeilingVerdicts {
    /// Every verdict present and passing -- a convenience for callers holding proof
    /// that all ceilings passed on that run.
    pub const fn all_passing() -> Self {
        Self {
            settings_open_ok: Some(true),
            settings_first_frame_ok: Some(true),
            settings_memory_open_ok: Some(true),
            settings_close10_ok: Some(true),
            settings_graphics_ok: Some(true),
            settings_idle_cpu_ok: Some(true),
            notch_expanded_ok: Some(true),
            notch_compact_ok: Some(true),
        }
    }
}

/// One visible run's measured metrics, plus its explicit ceiling verdicts. All
/// numeric metrics are "higher is worse"; each must be finite and non-negative.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct VisibleRunMetrics {
    /// Settings open latency, ms.
    pub settings_open_ms: f64,
    /// Settings first-frame latency, ms.
    pub settings_first_frame_ms: f64,
    /// Settings-open memory, MB.
    pub settings_memory_open_mb: f64,
    /// Settings memory 10s after close, MB.
    pub settings_close10_mb: f64,
    /// Settings graphics memory after first frame, MB.
    pub settings_graphics_mb: f64,
    /// Worst Settings pane idle CPU, percent.
    pub settings_idle_cpu_max_pct: f64,
    /// Notch expanded memory, MB.
    pub notch_expanded_mb: f64,
    /// Notch compact memory, MB.
    pub notch_compact_mb: f64,
    /// Notch `Settled` rule outcome for this run.
    pub notch_settled_ok: bool,
    /// Whole away run wall time, seconds (reported only; see module docs).
    pub away_wall_secs: f64,
    /// Explicit per-metric ceiling verdicts; `None` anywhere disturbs.
    pub ceiling_verdicts: CeilingVerdicts,
}

/// Serial-vs-side-by-side statistics for one numeric metric. Deltas are signed
/// side-by-side minus serial: `mean_delta = side_by_side_mean - serial_mean`,
/// `worst_delta = side_by_side_max - serial_max`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct MetricComparison {
    /// Dispatch metric name, e.g. `settings_memory_open_mb`.
    pub metric: &'static str,
    /// Unit label (`ms`, `MB`, `%`, `s`).
    pub unit: &'static str,
    /// Disturbance threshold, or `None` for `away_wall_secs` (reported only).
    pub threshold: Option<f64>,
    /// Mean over serial runs (0.0 when there are no serial runs).
    pub serial_mean: f64,
    /// Mean over side-by-side runs.
    pub side_by_side_mean: f64,
    /// `side_by_side_mean - serial_mean`.
    pub mean_delta: f64,
    /// Maximum over serial runs.
    pub serial_max: f64,
    /// Maximum over side-by-side runs.
    pub side_by_side_max: f64,
    /// `side_by_side_max - serial_max` (worst-case delta).
    pub worst_delta: f64,
    /// Nearest-rank p95 over serial runs.
    pub serial_p95: f64,
    /// Nearest-rank p95 over side-by-side runs.
    pub side_by_side_p95: f64,
}

/// Away wall-time means/p95 for both modes with the 55..=100s target flags computed
/// from the measured values. Reported only: out-of-target never gates eligibility.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct AwayWallComparison {
    /// Serial mean away wall time, seconds.
    pub serial_mean_secs: f64,
    /// Side-by-side mean away wall time, seconds.
    pub side_by_side_mean_secs: f64,
    /// `side_by_side_mean_secs - serial_mean_secs`.
    pub side_by_side_mean_delta_secs: f64,
    /// Serial nearest-rank p95 away wall time, seconds.
    pub serial_p95_secs: f64,
    /// Side-by-side nearest-rank p95 away wall time, seconds.
    pub side_by_side_p95_secs: f64,
    /// Lower bound of the reported target window, seconds.
    pub target_min_secs: f64,
    /// Upper bound of the reported target window, seconds.
    pub target_max_secs: f64,
    /// Serial mean within 55..=100s.
    pub serial_mean_in_target: bool,
    /// Serial p95 within 55..=100s.
    pub serial_p95_in_target: bool,
    /// Side-by-side mean within 55..=100s.
    pub side_by_side_mean_in_target: bool,
    /// Side-by-side p95 within 55..=100s.
    pub side_by_side_p95_in_target: bool,
}

/// Why a metric disturbed the comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum DisturbanceKind {
    /// Fewer than [`MIN_COMPARISON_RUNS`] runs on a side.
    InsufficientRuns,
    /// Mean delta strictly over the metric threshold.
    MeanExceeded,
    /// Worst-case (max-minus-max) delta strictly over the metric threshold.
    WorstExceeded,
    /// A side-by-side verdict differs from the unanimous serial verdict.
    CeilingVerdictFlip,
    /// Serial verdicts are mixed, so there is no unanimous baseline.
    CeilingVerdictUnstable,
    /// A ceiling verdict is missing (`None`); never a pass.
    MissingCeilingVerdict,
    /// A side-by-side run violated `notch_settled_ok == true`.
    NotchNotSettled,
    /// A metric value is non-finite or negative.
    InvalidMetric,
}

/// One named disturbance: the metric, the kind, the exact deltas/threshold where
/// applicable (`None` for non-threshold kinds), and a human-readable detail.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DisturbedMetric {
    /// Metric or verdict name (dispatch names; verdict fields for verdict kinds).
    pub metric: &'static str,
    /// What kind of disturbance this is.
    pub kind: DisturbanceKind,
    /// Exact mean delta for threshold kinds.
    pub mean_delta: Option<f64>,
    /// Exact worst-case delta for threshold kinds.
    pub worst_delta: Option<f64>,
    /// The threshold the delta exceeded, for threshold kinds.
    pub threshold: Option<f64>,
    /// Human-readable detail naming counts, verdicts and source ceilings.
    pub detail: String,
}

/// Full 5-vs-5 comparison report, computed the same way pass or fail: counts,
/// per-metric statistics for every dispatch metric, away wall-time comparison,
/// unsettled counts, and every disturbance in deterministic order (insufficient
/// runs, then per-metric invalid/threshold, then verdicts, then settled).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct VisibleComparisonReport {
    /// Serial runs compared.
    pub serial_runs: usize,
    /// Side-by-side runs compared.
    pub side_by_side_runs: usize,
    /// Per-metric statistics in dispatch order.
    pub metrics: Vec<MetricComparison>,
    /// Away wall-time mean/p95 plus target flags.
    pub away_wall: AwayWallComparison,
    /// Every disturbance; empty only when eligible.
    pub disturbances: Vec<DisturbedMetric>,
    /// Serial runs with `notch_settled_ok == false`.
    pub serial_notch_settled_false: usize,
    /// Side-by-side runs with `notch_settled_ok == false`.
    pub side_by_side_notch_settled_false: usize,
    /// Always `true`: the comparator asserts ceilings are unchanged.
    pub ceilings_unchanged: bool,
    /// Always `true`: the `Settled` rule is enforced, never relaxed here.
    pub notch_settled_preserved: bool,
}

/// Comparator outcome. `EligibleForSideBySide` means a zero-disturbance 5-vs-5
/// proof exists; it still activates nothing on its own (the schedule's explicit
/// `allow_side_by_side` + `eligible_for_side_by_side` inputs remain).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub enum VisibleScheduleDecision {
    /// Any disturbance: stay serial, with every disturbed metric named.
    StaySerial(VisibleComparisonReport),
    /// Zero disturbance and zero verdict flips over >= 5 runs per side.
    EligibleForSideBySide(VisibleComparisonReport),
}

impl VisibleScheduleDecision {
    /// The underlying report, pass or fail.
    pub const fn report(&self) -> &VisibleComparisonReport {
        match self {
            Self::StaySerial(report) | Self::EligibleForSideBySide(report) => report,
        }
    }

    /// Zero-disturbance eligibility.
    pub const fn is_eligible(&self) -> bool {
        matches!(self, Self::EligibleForSideBySide(_))
    }

    /// Fail-closed serial outcome.
    pub const fn is_stay_serial(&self) -> bool {
        matches!(self, Self::StaySerial(_))
    }

    /// Every named disturbance (empty only when eligible).
    pub fn disturbances(&self) -> &[DisturbedMetric] {
        &self.report().disturbances
    }
}

struct MetricSpec {
    name: &'static str,
    unit: &'static str,
    threshold: Option<f64>,
    get: fn(&VisibleRunMetrics) -> f64,
}

const NUMERIC_METRICS: &[MetricSpec] = &[
    MetricSpec {
        name: "settings_open_ms",
        unit: "ms",
        threshold: Some(LATENCY_DISTURBANCE_THRESHOLD_MS),
        get: |run| run.settings_open_ms,
    },
    MetricSpec {
        name: "settings_first_frame_ms",
        unit: "ms",
        threshold: Some(LATENCY_DISTURBANCE_THRESHOLD_MS),
        get: |run| run.settings_first_frame_ms,
    },
    MetricSpec {
        name: "settings_memory_open_mb",
        unit: "MB",
        threshold: Some(MEMORY_DISTURBANCE_THRESHOLD_MB),
        get: |run| run.settings_memory_open_mb,
    },
    MetricSpec {
        name: "settings_close10_mb",
        unit: "MB",
        threshold: Some(MEMORY_DISTURBANCE_THRESHOLD_MB),
        get: |run| run.settings_close10_mb,
    },
    MetricSpec {
        name: "settings_graphics_mb",
        unit: "MB",
        threshold: Some(MEMORY_DISTURBANCE_THRESHOLD_MB),
        get: |run| run.settings_graphics_mb,
    },
    MetricSpec {
        name: "settings_idle_cpu_max_pct",
        unit: "%",
        threshold: Some(IDLE_CPU_DISTURBANCE_THRESHOLD_PCT),
        get: |run| run.settings_idle_cpu_max_pct,
    },
    MetricSpec {
        name: "notch_expanded_mb",
        unit: "MB",
        threshold: Some(MEMORY_DISTURBANCE_THRESHOLD_MB),
        get: |run| run.notch_expanded_mb,
    },
    MetricSpec {
        name: "notch_compact_mb",
        unit: "MB",
        threshold: Some(MEMORY_DISTURBANCE_THRESHOLD_MB),
        get: |run| run.notch_compact_mb,
    },
    MetricSpec {
        name: "away_wall_secs",
        unit: "s",
        threshold: None,
        get: |run| run.away_wall_secs,
    },
];

struct VerdictSpec {
    field: &'static str,
    source: &'static str,
    get: fn(&CeilingVerdicts) -> Option<bool>,
}

const VERDICT_METRICS: &[VerdictSpec] = &[
    VerdictSpec {
        field: "settings_open_ok",
        source: "caller-supplied verdict against release.toml [settings.latency] ceilings",
        get: |verdicts| verdicts.settings_open_ok,
    },
    VerdictSpec {
        field: "settings_first_frame_ok",
        source: "caller-supplied verdict against release.toml [settings.latency] ceilings",
        get: |verdicts| verdicts.settings_first_frame_ok,
    },
    VerdictSpec {
        field: "settings_memory_open_ok",
        source: "caller-supplied verdict against release.toml settings.memory.open_mb",
        get: |verdicts| verdicts.settings_memory_open_ok,
    },
    VerdictSpec {
        field: "settings_close10_ok",
        source: "caller-supplied verdict against release.toml settings.memory.closed_mb",
        get: |verdicts| verdicts.settings_close10_ok,
    },
    VerdictSpec {
        field: "settings_graphics_ok",
        source: "caller-supplied verdict against release.toml settings.memory.graphics_mb",
        get: |verdicts| verdicts.settings_graphics_ok,
    },
    VerdictSpec {
        field: "settings_idle_cpu_ok",
        source: "caller-supplied verdict against the caller's idle-CPU ceiling",
        get: |verdicts| verdicts.settings_idle_cpu_ok,
    },
    VerdictSpec {
        field: "notch_expanded_ok",
        source: "caller-supplied verdict against release.toml notch.memory.expanded_mb",
        get: |verdicts| verdicts.notch_expanded_ok,
    },
    VerdictSpec {
        field: "notch_compact_ok",
        source: "caller-supplied verdict against release.toml notch.memory.compact_mb",
        get: |verdicts| verdicts.notch_compact_ok,
    },
];

fn values(runs: &[VisibleRunMetrics], get: fn(&VisibleRunMetrics) -> f64) -> Vec<f64> {
    runs.iter().map(get).filter(|v| v.is_finite()).collect()
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f64>() / values.len() as f64
    }
}

fn max_or_zero(values: &[f64]) -> f64 {
    values.iter().copied().reduce(f64::max).unwrap_or(0.0)
}

/// Nearest-rank p95: sort ascending, rank `ceil(0.95 * n)` (1-based), that element.
fn p95(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let rank = (95 * sorted.len()).div_ceil(100); // ceil(0.95 * n)
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[index]
}

fn in_target(value: f64) -> bool {
    (AWAY_TARGET_MIN_SECS..=AWAY_TARGET_MAX_SECS).contains(&value)
}

/// Judge recorded serial vs side-by-side visible runs. Fail-closed per the module
/// docs: any disturbance is `StaySerial` naming every disturbed metric with its
/// exact deltas; only >= [`MIN_COMPARISON_RUNS`] zero-disturbance runs per side are
/// `EligibleForSideBySide`. Statistics are over finite values; invalid values are
/// named disturbances and suppress that metric's threshold checks.
pub fn compare_serial_vs_side_by_side(
    serial: &[VisibleRunMetrics],
    side_by_side: &[VisibleRunMetrics],
) -> VisibleScheduleDecision {
    let mut disturbances: Vec<DisturbedMetric> = Vec::new();
    if serial.len() < MIN_COMPARISON_RUNS || side_by_side.len() < MIN_COMPARISON_RUNS {
        disturbances.push(DisturbedMetric {
            metric: "comparison_runs",
            kind: DisturbanceKind::InsufficientRuns,
            mean_delta: None,
            worst_delta: None,
            threshold: None,
            detail: format!(
                "serial_runs={} side_by_side_runs={} required>={MIN_COMPARISON_RUNS} each",
                serial.len(),
                side_by_side.len()
            ),
        });
    }

    let mut metrics: Vec<MetricComparison> = Vec::with_capacity(NUMERIC_METRICS.len());
    for spec in NUMERIC_METRICS {
        let serial_values = values(serial, spec.get);
        let sbs_values = values(side_by_side, spec.get);
        let comparison = MetricComparison {
            metric: spec.name,
            unit: spec.unit,
            threshold: spec.threshold,
            serial_mean: mean(&serial_values),
            side_by_side_mean: mean(&sbs_values),
            mean_delta: mean(&sbs_values) - mean(&serial_values),
            serial_max: max_or_zero(&serial_values),
            side_by_side_max: max_or_zero(&sbs_values),
            worst_delta: max_or_zero(&sbs_values) - max_or_zero(&serial_values),
            serial_p95: p95(&serial_values),
            side_by_side_p95: p95(&sbs_values),
        };

        let invalid = |runs: &[VisibleRunMetrics]| {
            runs.iter()
                .filter(|run| {
                    let value = (spec.get)(run);
                    !value.is_finite() || value < 0.0
                })
                .count()
        };
        let serial_invalid = invalid(serial);
        let sbs_invalid = invalid(side_by_side);
        if serial_invalid > 0 || sbs_invalid > 0 {
            disturbances.push(DisturbedMetric {
                metric: spec.name,
                kind: DisturbanceKind::InvalidMetric,
                mean_delta: None,
                worst_delta: None,
                threshold: spec.threshold,
                detail: format!(
                    "{} values must be finite and non-negative: serial_invalid={serial_invalid} side_by_side_invalid={sbs_invalid}",
                    spec.name
                ),
            });
        } else if let Some(threshold) = spec.threshold {
            if comparison.mean_delta > threshold {
                disturbances.push(DisturbedMetric {
                    metric: spec.name,
                    kind: DisturbanceKind::MeanExceeded,
                    mean_delta: Some(comparison.mean_delta),
                    worst_delta: Some(comparison.worst_delta),
                    threshold: Some(threshold),
                    detail: format!(
                        "{} mean delta {} {} > threshold {threshold} {} (serial_mean={} side_by_side_mean={})",
                        spec.name,
                        comparison.mean_delta,
                        spec.unit,
                        spec.unit,
                        comparison.serial_mean,
                        comparison.side_by_side_mean
                    ),
                });
            }
            if comparison.worst_delta > threshold {
                disturbances.push(DisturbedMetric {
                    metric: spec.name,
                    kind: DisturbanceKind::WorstExceeded,
                    mean_delta: Some(comparison.mean_delta),
                    worst_delta: Some(comparison.worst_delta),
                    threshold: Some(threshold),
                    detail: format!(
                        "{} worst delta {} {} > threshold {threshold} {} (serial_max={} side_by_side_max={})",
                        spec.name,
                        comparison.worst_delta,
                        spec.unit,
                        spec.unit,
                        comparison.serial_max,
                        comparison.side_by_side_max
                    ),
                });
            }
        }
        metrics.push(comparison);
    }

    for spec in VERDICT_METRICS {
        let serial_verdicts: Vec<Option<bool>> = serial
            .iter()
            .map(|run| (spec.get)(&run.ceiling_verdicts))
            .collect();
        let sbs_verdicts: Vec<Option<bool>> = side_by_side
            .iter()
            .map(|run| (spec.get)(&run.ceiling_verdicts))
            .collect();
        let serial_missing: Vec<usize> = serial_verdicts
            .iter()
            .enumerate()
            .filter_map(|(index, verdict)| verdict.is_none().then_some(index))
            .collect();
        let sbs_missing: Vec<usize> = sbs_verdicts
            .iter()
            .enumerate()
            .filter_map(|(index, verdict)| verdict.is_none().then_some(index))
            .collect();
        if !serial_missing.is_empty() || !sbs_missing.is_empty() {
            disturbances.push(DisturbedMetric {
                metric: spec.field,
                kind: DisturbanceKind::MissingCeilingVerdict,
                mean_delta: None,
                worst_delta: None,
                threshold: None,
                detail: format!(
                    "{} missing ceiling verdict (never a pass): serial_missing={serial_missing:?} side_by_side_missing={sbs_missing:?}; {}",
                    spec.field, spec.source
                ),
            });
            continue;
        }
        if serial_verdicts.is_empty() || sbs_verdicts.is_empty() {
            continue; // InsufficientRuns already named the missing side.
        }
        let serial_values: Vec<bool> = serial_verdicts.into_iter().map(Option::unwrap).collect();
        let sbs_values: Vec<bool> = sbs_verdicts.into_iter().map(Option::unwrap).collect();
        let true_count = serial_values.iter().filter(|verdict| **verdict).count();
        if true_count > 0 && true_count < serial_values.len() {
            disturbances.push(DisturbedMetric {
                metric: spec.field,
                kind: DisturbanceKind::CeilingVerdictUnstable,
                mean_delta: None,
                worst_delta: None,
                threshold: None,
                detail: format!(
                    "{} serial verdicts mixed (serial_true={true_count} serial_false={}); no unanimous serial baseline to flip against; {}",
                    spec.field,
                    serial_values.len() - true_count,
                    spec.source
                ),
            });
            continue;
        }
        let serial_unanimous = serial_values[0];
        let differing = sbs_values
            .iter()
            .filter(|verdict| **verdict != serial_unanimous)
            .count();
        if differing > 0 {
            disturbances.push(DisturbedMetric {
                metric: spec.field,
                kind: DisturbanceKind::CeilingVerdictFlip,
                mean_delta: None,
                worst_delta: None,
                threshold: None,
                detail: format!(
                    "{} ceiling verdict flip: serial={} side_by_side={} differing_runs={differing} of {}; {}",
                    spec.field,
                    serial_unanimous,
                    !serial_unanimous,
                    sbs_values.len(),
                    spec.source
                ),
            });
        }
    }

    let serial_notch_settled_false = serial.iter().filter(|run| !run.notch_settled_ok).count();
    let side_by_side_notch_settled_false = side_by_side
        .iter()
        .filter(|run| !run.notch_settled_ok)
        .count();
    if side_by_side_notch_settled_false > 0 {
        disturbances.push(DisturbedMetric {
            metric: "notch_settled_ok",
            kind: DisturbanceKind::NotchNotSettled,
            mean_delta: None,
            worst_delta: None,
            threshold: None,
            detail: format!(
                "notch_settled_ok=false on {side_by_side_notch_settled_false} side-by-side run(s); ANY side-by-side unsettled stays serial even if serial is also unsettled (serial_notch_settled_false={serial_notch_settled_false})"
            ),
        });
    }

    let away_spec = metrics
        .iter()
        .find(|metric| metric.metric == "away_wall_secs")
        .expect("away_wall_secs is always compared");
    let away_wall = AwayWallComparison {
        serial_mean_secs: away_spec.serial_mean,
        side_by_side_mean_secs: away_spec.side_by_side_mean,
        side_by_side_mean_delta_secs: away_spec.mean_delta,
        serial_p95_secs: away_spec.serial_p95,
        side_by_side_p95_secs: away_spec.side_by_side_p95,
        target_min_secs: AWAY_TARGET_MIN_SECS,
        target_max_secs: AWAY_TARGET_MAX_SECS,
        serial_mean_in_target: in_target(away_spec.serial_mean),
        serial_p95_in_target: in_target(away_spec.serial_p95),
        side_by_side_mean_in_target: in_target(away_spec.side_by_side_mean),
        side_by_side_p95_in_target: in_target(away_spec.side_by_side_p95),
    };

    let report = VisibleComparisonReport {
        serial_runs: serial.len(),
        side_by_side_runs: side_by_side.len(),
        metrics,
        away_wall,
        disturbances,
        serial_notch_settled_false,
        side_by_side_notch_settled_false,
        ceilings_unchanged: CEILINGS_UNCHANGED,
        notch_settled_preserved: NOTCH_SETTLED_PRESERVED,
    };
    if report.disturbances.is_empty() {
        VisibleScheduleDecision::EligibleForSideBySide(report)
    } else {
        VisibleScheduleDecision::StaySerial(report)
    }
}
