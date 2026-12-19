//! Pure memory telemetry models, v1 Apple M4 release-gate ceiling evaluation,
//! and pure atomic gauges for Glance's bounded media/shelf caches.
//!
//! The app may install a [`GaugeSink`] at startup to mirror updates into an external telemetry
//! registry (for example a process sampler's named gauges).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::ceilings::{COMMITTED, MemoryRange, MemoryVerdict};
use crate::machine::NotchPhase;
use crate::media::ARTWORK_MAX_BYTES;
use crate::shelf::THUMBNAIL_MAX_TOTAL_BYTES;

/// Bytes in one binary mebibyte (`1,048,576`).
pub const MIB: f64 = 1024.0 * 1024.0;

/// Label for the settled, current physical footprint shown by the Memory tab.
pub const CURRENT_FOOTPRINT_LABEL: &str = "CURRENT FOOTPRINT";

/// Label for the process lifetime maximum, kept textually separate from the current footprint.
pub const LIFETIME_PEAK_LABEL: &str = "Lifetime peak";

/// Exact gauge name tracking the single reused album artwork `Pixels` slot.
pub const GAUGE_ARTWORK_RGBA: &str = "artwork_rgba";

/// Exact gauge name tracking the 16-item QuickLook thumbnail LRU cache.
pub const GAUGE_SHELF_THUMBNAILS: &str = "shelf_thumbnails";

/// Current byte count for the single reused album artwork RGBA slot.
pub static ARTWORK_RGBA_BYTES: AtomicU64 = AtomicU64::new(0);

/// Current byte count for the 16-item QuickLook thumbnail LRU cache.
pub static SHELF_THUMBNAIL_BYTES: AtomicU64 = AtomicU64::new(0);

/// Receives each gauge update as `(gauge name, bytes)`.
pub type GaugeSink = fn(&'static str, usize);

static GAUGE_SINK: OnceLock<GaugeSink> = OnceLock::new();

/// Installs the optional process-wide gauge sink. The first installed sink wins.
pub fn install_gauge_sink(sink: GaugeSink) {
    if GAUGE_SINK.set(sink).is_err() {}
}

fn notify_gauge(name: &'static str, bytes: usize) {
    if let Some(sink) = GAUGE_SINK.get() {
        sink(name, bytes);
    }
}

/// Updates the process-wide gauge for the single reused album artwork RGBA slot.
pub fn set_artwork_rgba_bytes(bytes: usize) {
    ARTWORK_RGBA_BYTES.store(bytes as u64, Ordering::Relaxed);
    notify_gauge(GAUGE_ARTWORK_RGBA, bytes);
}

/// Reads the current byte count for the `"artwork_rgba"` gauge.
pub fn artwork_rgba_bytes() -> u64 {
    ARTWORK_RGBA_BYTES.load(Ordering::Relaxed)
}

/// Updates the process-wide gauge for the bounded QuickLook thumbnail LRU cache.
pub fn set_shelf_thumbnail_bytes(bytes: usize) {
    SHELF_THUMBNAIL_BYTES.store(bytes as u64, Ordering::Relaxed);
    notify_gauge(GAUGE_SHELF_THUMBNAILS, bytes);
}

/// Reads the current byte count for the `"shelf_thumbnails"` gauge.
pub fn shelf_thumbnail_bytes() -> u64 {
    SHELF_THUMBNAIL_BYTES.load(Ordering::Relaxed)
}

/// Hard Glance v1.0.0 memory, idle CPU, leak, and subsystem cache ceilings on Apple Silicon.
pub struct V1MemoryCeilings;

impl V1MemoryCeilings {
    /// The deep-dormant floor (the development goal; below it is good).
    pub const DEEP_DORMANT_FLOOR_MB: f64 = COMMITTED.notch_deep_dormant_floor_mb;
    /// The deep-dormant maximum; above it a release is blocked.
    pub const DEEP_DORMANT_MB: f64 = COMMITTED.notch_deep_dormant_mb;
    pub const DEEP_DORMANT_RANGE: MemoryRange =
        MemoryRange::new(Self::DEEP_DORMANT_FLOOR_MB, Self::DEEP_DORMANT_MB);
    /// The warm-dormant floor (the development goal; below it is good).
    pub const WARM_DORMANT_FLOOR_MB: f64 = COMMITTED.notch_warm_dormant_floor_mb;
    /// The warm-dormant maximum; above it a release is blocked.
    pub const WARM_DORMANT_MB: f64 = COMMITTED.notch_warm_dormant_mb;
    pub const WARM_DORMANT_RANGE: MemoryRange =
        MemoryRange::new(Self::WARM_DORMANT_FLOOR_MB, Self::WARM_DORMANT_MB);
    /// The compact-music floor (the development goal; below it is good).
    pub const COMPACT_MUSIC_FLOOR_MB: f64 = COMMITTED.notch_compact_floor_mb;
    /// The compact-music maximum; above it a release is blocked.
    pub const COMPACT_MUSIC_MB: f64 = COMMITTED.notch_compact_mb;
    pub const COMPACT_MUSIC_RANGE: MemoryRange =
        MemoryRange::new(Self::COMPACT_MUSIC_FLOOR_MB, Self::COMPACT_MUSIC_MB);
    /// Expanded notch floor (the development goal; below it is good). The app's own surfaces,
    /// caches and live heap fit under 41 MB; the extra 5 MB is Rune's immutable `2048x2048`
    /// CPU glyph-atlas page, which the framework allocates on the first text mask and never
    /// returns while the overlay stays warm.
    pub const EXPANDED_FLOOR_MB: f64 = COMMITTED.notch_expanded_floor_mb;
    /// Expanded notch maximum; above it a release is blocked.
    pub const EXPANDED_MB: f64 = COMMITTED.notch_expanded_mb;
    pub const EXPANDED_RANGE: MemoryRange =
        MemoryRange::new(Self::EXPANDED_FLOOR_MB, Self::EXPANDED_MB);
    /// Certified Settings-window footprint floor, sampled on open before any repaint
    /// (`release.toml`; ADR 0006). This is the development goal shown by the Memory tab; the
    /// maximum below is the gate contract, not the Memory tab's advisory budget.
    pub const SETTINGS_OPEN_FLOOR_MB: f64 = COMMITTED.settings_open_floor_mb;
    /// The Settings-open maximum; above it a release is blocked.
    pub const SETTINGS_OPEN_MB: f64 = COMMITTED.settings_open_mb;
    pub const SETTINGS_OPEN_RANGE: MemoryRange =
        MemoryRange::new(Self::SETTINGS_OPEN_FLOOR_MB, Self::SETTINGS_OPEN_MB);
    /// Advisory Settings-open budget shown by the Memory tab. A budget is not a range: the
    /// window is part of its own measurement, so the cockpit gives it more headroom than the
    /// certifying gate. Never used to certify.
    pub const SETTINGS_BUDGET_MB: f64 = 55.0;
    /// Warmed Deep Dormant floor (after media/shelf/Settings have populated Rune's fixed 4 MB
    /// glyph and 1 MB image atlases). The cold Deep Dormant floor stays 18 MB.
    pub const WARMED_DEEP_DORMANT_FLOOR_MB: f64 = COMMITTED.notch_warmed_deep_dormant_floor_mb;
    /// The warmed Deep Dormant maximum; above it a release is blocked.
    pub const WARMED_DEEP_DORMANT_MB: f64 = COMMITTED.notch_warmed_deep_dormant_mb;
    pub const WARMED_DEEP_DORMANT_RANGE: MemoryRange = MemoryRange::new(
        Self::WARMED_DEEP_DORMANT_FLOOR_MB,
        Self::WARMED_DEEP_DORMANT_MB,
    );
    pub const IDLE_CPU_PCT: f64 = 0.05;
    pub const CHURN_DELTA_MB: f64 = 2.0;
    pub const FD_LEAK_MAX: i64 = 0;
    pub const ARTWORK_MAX_BYTES: u64 = ARTWORK_MAX_BYTES as u64;
    pub const SHELF_THUMBNAILS_MAX_BYTES: u64 = THUMBNAIL_MAX_TOTAL_BYTES as u64;

    /// Returns the active v1 physical-footprint floor in MiB for `phase`. This is the value
    /// the Memory tab compares against (below the floor is good); the enforced maximum is the
    /// matching `*_MB` constant.
    pub const fn for_phase(phase: NotchPhase) -> f64 {
        match phase {
            NotchPhase::DeepDormant => Self::DEEP_DORMANT_FLOOR_MB,
            NotchPhase::WarmDormant => Self::WARM_DORMANT_FLOOR_MB,
            NotchPhase::CompactPill => Self::COMPACT_MUSIC_FLOOR_MB,
            NotchPhase::ExpandedNotch => Self::EXPANDED_FLOOR_MB,
        }
    }
}

/// Minimum elapsed time before the release gate accepts a retained-memory sample. The
/// Settings first paint keeps a Glance-owned graphics/IOAccelerator pool for 10–14 s on the
/// reference Apple silicon host, so anything earlier measures scratch, not retention.
pub const GATE_SETTLE_MIN_MS: u64 = 14_000;

/// Spacing between the two late readings that close a settled gate stage.
pub const GATE_SETTLE_STEP_MS: u64 = 2_000;

/// The two late readings must agree within this many MiB to count as a plateau.
pub const GATE_SETTLE_TOLERANCE_MB: f64 = 1.0;

/// One timestamped footprint reading taken by the release gate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SettleSample {
    /// Milliseconds since the stage was entered (window open, compact reveal, ...).
    pub elapsed_ms: u64,
    /// Physical footprint in MiB.
    pub footprint_mb: f64,
    /// Cumulative frames the notch surface has presented at this reading
    /// (`SurfaceStats::totals.presents`). The settled contract compares this count between
    /// the early reading and the measured plateau.
    #[serde(default)]
    pub presents: u64,
}

/// Evidence for one release-gate stage measured on the settled plateau.
///
/// The legacy early sample is kept so a transient-only excursion (first paint above a
/// ceiling that releases before the plateau) is distinguishable from a stable overage.
/// A plateau is only settled when the notch presented **zero** frames between that early
/// reading and the measured one: a present allocates a full Metal frame on the visible
/// display and its driver pool is still resident at the settled reading.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StageSettlement {
    /// Footprint at the early diagnostic sample (for example 6 s), when one was taken.
    pub early_mb: Option<f64>,
    /// Footprint at the measured late reading (0.0 when no late reading exists).
    pub measured_mb: f64,
    /// Absolute difference between the last two late readings (`None` without a pair).
    pub spread_mb: Option<f64>,
    /// Elapsed time of the measured late reading.
    pub elapsed_ms: u64,
    /// Frames the notch presented between the early reading and the measured late reading.
    #[serde(default)]
    pub presented_frames: u64,
    /// True when both late readings are at/after [`GATE_SETTLE_MIN_MS`], at least
    /// [`GATE_SETTLE_STEP_MS`] apart, within [`GATE_SETTLE_TOLERANCE_MB`], and no notch
    /// frame was presented between the early and measured readings.
    pub settled: bool,
}

impl StageSettlement {
    /// Evaluates the settled-sample contract for `samples` (oldest first).
    ///
    /// `early` is the stage's early reading (for example 6 s/9.4 s); its present count opens
    /// the measured window. Without an early reading the window opens at the first late
    /// sample, which is conservative for the frames drawn between the late readings.
    pub fn from_samples(early: Option<SettleSample>, samples: &[SettleSample]) -> Self {
        let Some(last) = samples.last() else {
            return Self {
                early_mb: early.map(|sample| sample.footprint_mb),
                ..Self::default()
            };
        };
        let previous = samples.len().checked_sub(2).map(|idx| samples[idx]);
        let spread_mb = previous.map(|prev| (last.footprint_mb - prev.footprint_mb).abs());
        let window_start_presents = early
            .map(|sample| sample.presents)
            .or_else(|| samples.first().map(|sample| sample.presents))
            .unwrap_or(last.presents);
        let presented_frames = last.presents.saturating_sub(window_start_presents);
        let settled = presented_frames == 0
            && previous.is_some_and(|prev| {
                prev.elapsed_ms >= GATE_SETTLE_MIN_MS
                    && last.elapsed_ms >= GATE_SETTLE_MIN_MS
                    && last.elapsed_ms.saturating_sub(prev.elapsed_ms) >= GATE_SETTLE_STEP_MS
                    && spread_mb.is_some_and(|spread| spread <= GATE_SETTLE_TOLERANCE_MB)
            });
        Self {
            early_mb: early.map(|sample| sample.footprint_mb),
            measured_mb: last.footprint_mb,
            spread_mb,
            elapsed_ms: last.elapsed_ms,
            presented_frames,
            settled,
        }
    }

    /// How much of the early reading released before the plateau (0 when it was already flat).
    pub fn transient_release_mb(&self) -> f64 {
        if self.elapsed_ms == 0 {
            return 0.0;
        }
        match self.early_mb {
            Some(early) => (early - self.measured_mb).max(0.0),
            None => 0.0,
        }
    }

    /// True when the early sample crossed `ceiling_mb` only because of unreleased scratch:
    /// the settled plateau is within the ceiling and the early reading was above it.
    pub fn is_transient_only_over(&self, ceiling_mb: f64) -> bool {
        self.settled
            && self.measured_mb <= ceiling_mb
            && self.early_mb.is_some_and(|early| early > ceiling_mb)
    }
}

/// Spacing between stage-local peak samples. The v1.3 memory spike measured stage peaks with a
/// 25–50 ms sampler; 40 ms is fast enough to catch a first-paint driver pool and cheap enough
/// to keep the gate's own CPU below a percent.
pub const GATE_PEAK_SAMPLE_MS: u64 = 40;

/// A stage's sampler asks the outer gate to capture `/usr/bin/footprint` categories the first
/// time the footprint crosses the stage baseline plus this many MiB.
pub const GATE_PEAK_CAPTURE_MB: f64 = 20.0;

/// Transient time/area are measured above the settled plateau plus this many MiB.
pub const GATE_PEAK_ABOVE_SETTLED_MB: f64 = 10.0;

/// One timestamped footprint reading taken by a stage-local peak sampler.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PeakSample {
    /// Milliseconds since the stage transition began.
    pub elapsed_ms: u64,
    /// Physical footprint in MiB.
    pub footprint_mb: f64,
}

/// Stage-local transient evidence: the highest footprint seen between a transition and its
/// settled plateau, and how long/area it stayed above that plateau.
///
/// These numbers are reported as advisory evidence while the memory-spike fixes land. They are
/// deliberately not part of [`V1MemoryCeilings`] yet: only the settled ceilings are enforced.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StagePeak {
    /// Highest footprint in the stage window.
    pub peak_mb: f64,
    /// Elapsed time of the first sample at [`Self::peak_mb`].
    pub t_peak_ms: u64,
    /// Footprint at the stage's settled plateau (the late gate reading).
    pub settled_mb: f64,
    /// `peak_mb - settled_mb`, clamped at zero.
    pub transient_mb: f64,
    /// Time the footprint spent above `settled_mb + GATE_PEAK_ABOVE_SETTLED_MB`.
    pub above_settled_ms: u64,
    /// Area above the settled plateau, in MiB·s.
    pub area_mb_s: f64,
    /// Footprint at the sampler's first sample (the pre-transition baseline).
    pub baseline_mb: f64,
    /// Number of samples in the window.
    pub samples: usize,
}

impl StagePeak {
    /// Computes the peak, its time, the transient, time-above and area above `settled_mb`.
    ///
    /// `samples` must be oldest first. The last sample's duration is inferred from the previous
    /// spacing (or [`GATE_PEAK_SAMPLE_MS`] for a single sample).
    pub fn from_samples(samples: &[PeakSample], settled_mb: f64) -> Self {
        let Some(first) = samples.first() else {
            return Self {
                settled_mb,
                ..Self::default()
            };
        };
        let step_ms = if samples.len() > 1 {
            samples[1].elapsed_ms.saturating_sub(samples[0].elapsed_ms)
        } else {
            GATE_PEAK_SAMPLE_MS
        };
        let mut peak = first.footprint_mb;
        let mut t_peak_ms = first.elapsed_ms;
        let mut above_settled_ms = 0u64;
        let mut area_mb_s = 0.0;
        for (index, sample) in samples.iter().enumerate() {
            // Keep the earliest sample on a tie so `t_peak_ms` names the first crossing.
            if sample.footprint_mb > peak {
                peak = sample.footprint_mb;
                t_peak_ms = sample.elapsed_ms;
            }
            let next_ms = samples
                .get(index + 1)
                .map_or(sample.elapsed_ms.saturating_add(step_ms), |next| {
                    next.elapsed_ms
                });
            let duration_ms = next_ms.saturating_sub(sample.elapsed_ms);
            if sample.footprint_mb > settled_mb + GATE_PEAK_ABOVE_SETTLED_MB {
                above_settled_ms = above_settled_ms.saturating_add(duration_ms);
            }
            let excess_mb = (sample.footprint_mb - settled_mb).max(0.0);
            area_mb_s += excess_mb * duration_ms as f64 / 1000.0;
        }
        Self {
            peak_mb: peak,
            t_peak_ms,
            settled_mb,
            transient_mb: (peak - settled_mb).max(0.0),
            above_settled_ms,
            area_mb_s,
            baseline_mb: first.footprint_mb,
            samples: samples.len(),
        }
    }

    /// Machine-readable advisory line consumed by `scripts/verify-release-gate.sh`.
    pub fn gate_line(&self, stage: &str) -> String {
        format!(
            "GATE_PEAK stage={stage} peak_mb={:.2} t_peak_ms={} settled_mb={:.2} transient_mb={:.2} above_settled_10_mb_ms={} area_mb_s={:.2} baseline_mb={:.2} samples={} advisory=true",
            self.peak_mb,
            self.t_peak_ms,
            self.settled_mb,
            self.transient_mb,
            self.above_settled_ms,
            self.area_mb_s,
            self.baseline_mb,
            self.samples,
        )
    }
}

/// Parsed `GATE_PEAK` line, for headless gate-log analysis and regression tests.
#[derive(Clone, Debug, PartialEq)]
pub struct GatePeakLine {
    pub stage: String,
    pub peak_mb: f64,
    pub t_peak_ms: u64,
    pub settled_mb: f64,
    pub transient_mb: f64,
}

fn gate_field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let prefix = format!("{key}=");
    line.split_whitespace()
        .find_map(|token| token.strip_prefix(prefix.as_str()))
}

/// Parses `GATE_PEAK stage=... peak_mb=... t_peak_ms=... settled_mb=... transient_mb=...`.
pub fn parse_gate_peak_line(line: &str) -> Option<GatePeakLine> {
    if !line.starts_with("GATE_PEAK ") {
        return None;
    }
    Some(GatePeakLine {
        stage: gate_field(line, "stage")?.to_owned(),
        peak_mb: gate_field(line, "peak_mb")?.parse().ok()?,
        t_peak_ms: gate_field(line, "t_peak_ms")?.parse().ok()?,
        settled_mb: gate_field(line, "settled_mb")?.parse().ok()?,
        transient_mb: gate_field(line, "transient_mb")?.parse().ok()?,
    })
}

/// Parses the separate startup peak line (`GATE_STARTUP_PEAK ...`); startup is reported apart
/// from compact/expanded so a one-time first-device pool is never called retention.
pub fn parse_gate_startup_peak_line(line: &str) -> Option<StagePeak> {
    if !line.starts_with("GATE_STARTUP_PEAK ") {
        return None;
    }
    Some(StagePeak {
        peak_mb: gate_field(line, "peak_mb")?.parse().ok()?,
        t_peak_ms: gate_field(line, "t_peak_ms")?.parse().ok()?,
        settled_mb: gate_field(line, "settled_mb")?.parse().ok()?,
        transient_mb: gate_field(line, "transient_mb")?.parse().ok()?,
        ..StagePeak::default()
    })
}

/// Parsed `GATE_CHURN_FAST_SUMMARY` line (10 reveal+Settings cycles, elapsed seconds).
#[derive(Clone, Debug, PartialEq)]
pub struct GateFastChurnLine {
    pub cycles: u32,
    pub seconds: f64,
    pub within_10s: bool,
}

/// Parses `GATE_CHURN_FAST_SUMMARY cycles=10 seconds=... within_10s=true`.
pub fn parse_gate_fast_churn_line(line: &str) -> Option<GateFastChurnLine> {
    if !line.starts_with("GATE_CHURN_FAST_SUMMARY ") {
        return None;
    }
    Some(GateFastChurnLine {
        cycles: gate_field(line, "cycles")?.parse().ok()?,
        seconds: gate_field(line, "seconds")?.parse().ok()?,
        within_10s: gate_field(line, "within_10s")? == "true",
    })
}

/// Color-coded budget health derived from `footprint_mb / active_ceiling_mb`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BudgetHealth {
    /// Comfortably within the active phase ceiling (`<= 85%`).
    #[default]
    Healthy,
    /// Approaching the active phase ceiling (`85% < ratio <= 100%`).
    NearLimit,
    /// Exceeds the active v1 phase ceiling (`> 100%`).
    OverBudget,
}

/// Point-in-time process memory & CPU telemetry snapshot displayed in Settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MemoryTelemetry {
    pub footprint_bytes: u64,
    pub footprint_peak_bytes: u64,
    pub resident_bytes: u64,
    pub cpu_pct: f64,
    pub open_fds: u32,
    pub heap_live_bytes: u64,
    pub artwork_bytes: u64,
    pub shelf_thumbnail_bytes: u64,
    /// Driver-owned graphics pool (AGX/IOGPU) attributable to this process. AppKit renders
    /// through the window server, so the native Settings window normally reports `0`; a warm
    /// Rune overlay can raise it. Never folded into [`Self::unaccounted_bytes`].
    pub gpu_driver_bytes: u64,
    pub unaccounted_bytes: Option<i64>,
    pub phase: NotchPhase,
    pub sample_seq: u64,
}

impl MemoryTelemetry {
    /// Whether two samples describe the same visible values. `sample_seq` is bookkeeping and
    /// must not make the UI think anything changed (the 1 Hz light sample would redraw forever).
    pub fn same_values(&self, other: &Self) -> bool {
        self.footprint_bytes == other.footprint_bytes
            && self.footprint_peak_bytes == other.footprint_peak_bytes
            && self.resident_bytes == other.resident_bytes
            && self.cpu_pct == other.cpu_pct
            && self.open_fds == other.open_fds
            && self.heap_live_bytes == other.heap_live_bytes
            && self.artwork_bytes == other.artwork_bytes
            && self.shelf_thumbnail_bytes == other.shelf_thumbnail_bytes
            && self.gpu_driver_bytes == other.gpu_driver_bytes
            && self.unaccounted_bytes == other.unaccounted_bytes
            && self.phase == other.phase
    }

    pub fn footprint_mb(&self) -> f64 {
        self.footprint_bytes as f64 / MIB
    }

    pub fn peak_mb(&self) -> f64 {
        self.footprint_peak_bytes as f64 / MIB
    }

    pub fn resident_mb(&self) -> f64 {
        self.resident_bytes as f64 / MIB
    }

    pub fn heap_live_mb(&self) -> f64 {
        self.heap_live_bytes as f64 / MIB
    }

    pub fn unaccounted_non_neg_bytes(&self) -> u64 {
        self.unaccounted_bytes
            .map(|b| b.max(0) as u64)
            .unwrap_or_else(|| {
                self.footprint_bytes
                    .saturating_sub(self.heap_live_bytes)
                    .saturating_sub(self.artwork_bytes)
                    .saturating_sub(self.shelf_thumbnail_bytes)
            })
    }

    /// OS/Metal runtime bytes with the separately displayed driver pool removed.
    pub fn os_runtime_non_neg_bytes(&self) -> u64 {
        self.unaccounted_non_neg_bytes()
            .saturating_sub(self.gpu_driver_bytes)
    }

    pub const fn active_ceiling_mb(&self) -> f64 {
        V1MemoryCeilings::for_phase(self.phase)
    }

    /// Fraction of an explicit budget ceiling currently consumed (`0.0..=1.5+`).
    pub fn ceiling_ratio_for(&self, ceiling_mb: f64) -> f64 {
        if ceiling_mb <= 0.0 {
            0.0
        } else {
            self.footprint_mb() / ceiling_mb
        }
    }

    /// Health against an explicit budget ceiling. The Settings Memory tab passes its advisory
    /// [`V1MemoryCeilings::SETTINGS_BUDGET_MB`] instead of the notch-phase ceiling, because the
    /// visible Settings window is part of what it measures; the certifying gate uses the
    /// approved `release.toml` ceiling, not this budget.
    pub fn budget_health_for_ceiling(&self, ceiling_mb: f64) -> BudgetHealth {
        let ratio = self.ceiling_ratio_for(ceiling_mb);
        if ratio > 1.0 {
            BudgetHealth::OverBudget
        } else if ratio > 0.85 {
            BudgetHealth::NearLimit
        } else {
            BudgetHealth::Healthy
        }
    }

    /// Fraction of the active phase ceiling currently consumed (`0.0..=1.5+`).
    pub fn ceiling_ratio(&self) -> f64 {
        self.ceiling_ratio_for(self.active_ceiling_mb())
    }

    pub fn budget_health(&self) -> BudgetHealth {
        self.budget_health_for_ceiling(self.active_ceiling_mb())
    }
}

/// Human-readable phase label for UI badges and reports.
pub const fn phase_label(phase: NotchPhase) -> &'static str {
    match phase {
        NotchPhase::DeepDormant => "Deep Dormant",
        NotchPhase::WarmDormant => "Warm Dormant",
        NotchPhase::CompactPill => "Compact Pill",
        NotchPhase::ExpandedNotch => "Expanded",
    }
}

/// Formats bytes as binary MiB with one decimal place (`"15.0 MB"`).
pub fn format_mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / MIB)
}

/// Formats bytes compactly using binary units (`"0 B"`, `"512 B"`, `"121 KB"`, `"2.5 MB"`).
pub fn format_compact_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        let kb = bytes as f64 / KIB;
        if kb < 10.0 {
            format!("{kb:.1} KB")
        } else {
            format!("{kb:.0} KB")
        }
    } else {
        format!("{:.1} MB", bytes as f64 / MIB)
    }
}

/// Measured end-to-end Apple M4 footprint & leak release-gate metrics.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReleaseGateMetrics {
    pub deep_dormant_mb: f64,
    /// Post-churn footprint after Rune's fixed atlases are warm; informational ceiling.
    pub deep_dormant_warmed_mb: f64,
    pub warm_dormant_mb: f64,
    pub compact_music_mb: f64,
    /// Settled-sample evidence for [`Self::compact_music_mb`] (late plateau + spread).
    pub compact_music_settlement: StageSettlement,
    pub expanded_mb: f64,
    /// Settled-sample evidence for [`Self::expanded_mb`] (late plateau + spread).
    pub expanded_settlement: StageSettlement,
    /// Settings window visible with the on-demand Memory tab sample; no periodic repaint.
    pub settings_open_mb: f64,
    /// Settled-sample evidence for [`Self::settings_open_mb`].
    pub settings_open_settlement: StageSettlement,
    /// Value the Memory tab showed as `CURRENT FOOTPRINT` when the gate sampled. `None` while
    /// the window is still measuring (first-paint peak withheld), which fails the gate.
    pub settings_displayed_mb: Option<f64>,
    /// Second Settings open, proving the on-demand path does not grow.
    pub settings_open_warm_mb: f64,
    /// Settled-sample evidence for [`Self::settings_open_warm_mb`].
    pub settings_open_warm_settlement: StageSettlement,
    /// True when the settled Settings window has no pending telemetry wake.
    pub settings_idle_no_timer: bool,
    /// True when the last Settings close ran the Rune `on_close` hook, released the
    /// Host/Runtime, and emptied the slot (no hidden Settings runtime parked after close).
    pub settings_host_released: bool,
    /// Idle CPU of the open Settings window after its one-shot settle sample has fired.
    pub settings_idle_cpu_pct: f64,
    pub deep_idle_cpu_pct: f64,
    pub warm_idle_cpu_pct: f64,
    pub post_churn_delta_mb: f64,
    pub fd_delta: i64,
    pub settings_closed_delta_mb: Option<f64>,
    pub artwork_peak_bytes: u64,
    pub shelf_thumbnails_peak_bytes: u64,
}

/// Which release-gate contract is running.
///
/// The functional gate is safe on a busy host: it runs every stage and reports all memory
/// evidence, but it must not certify any memory ceiling. `Final` is the quiet-host release
/// acceptance and certifies every ceiling.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GateMode {
    /// Every stage, memory evidence only; all memory checks are informational.
    Functional,
    /// The quiet-host release acceptance with all v1 ceilings.
    #[default]
    Final,
}

impl GateMode {
    /// Parses `GLANCE_GATE_MODE`; an absent or unknown value stays the conservative `Final`.
    pub fn from_env_value(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some(value) if value.eq_ignore_ascii_case("functional") => Self::Functional,
            _ => Self::Final,
        }
    }

    /// Whether this mode may certify memory ceilings.
    pub const fn certifies_memory(self) -> bool {
        matches!(self, Self::Final)
    }

    /// Stable machine-readable label for `GATE_MODE`/`GATE_SUMMARY`.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Functional => "functional",
            Self::Final => "final",
        }
    }
}

/// Result of evaluating one individual v1 release-gate invariant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GateCheck {
    pub name: &'static str,
    pub measured: String,
    pub ceiling: String,
    pub passed: bool,
}

impl GateCheck {
    /// Functional invariants that a busy-host functional run must still pass.
    ///
    /// Everything else is memory/CPU evidence: reported by a functional run but certified only
    /// by `--final` on a quiet host.
    pub fn is_functional_invariant(&self) -> bool {
        matches!(
            self.name,
            "Settings Idle Telemetry Timer"
                | "Settings Host Released on Close"
                | "Open File Descriptor Delta"
                | "Compact Settled Sample Frames"
                | "Expanded Settled Sample Frames"
                | "Settings Settled Sample Frames"
                | "Settings Warm Settled Sample Frames"
        )
    }

    /// The inverse of [`Self::is_functional_invariant`].
    pub fn is_memory_evidence(&self) -> bool {
        !self.is_functional_invariant()
    }
}

/// One memory measurement against its approved range, for the `GATE_RANGE` log lines and the
/// above-floor block. Every range row emits one, including rows below the floor.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryRangeEvidence {
    /// The matching gate row (`Check::name`), for the table's above-floor status.
    pub check_name: &'static str,
    /// The stable machine-readable name in `GATE_RANGE name=...`.
    pub name: &'static str,
    pub measured_mb: f64,
    pub range: MemoryRange,
    pub verdict: MemoryVerdict,
}

impl MemoryRangeEvidence {
    /// The one machine-readable line for this measurement, including its distance to the
    /// floor (`over_floor_mb` or `under_floor_mb`).
    pub fn gate_line(&self) -> String {
        self.range.gate_line(self.name, self.measured_mb)
    }
}

/// Full release-gate evaluation outcome.
#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseGateResult {
    pub passed: bool,
    pub checks: Vec<GateCheck>,
    /// Every memory-range measurement, in the same order as its gate row.
    pub ranges: Vec<MemoryRangeEvidence>,
}

/// Builds one memory row and its range evidence from the approved floor/maximum.
fn memory_rows(
    checks: &mut Vec<GateCheck>,
    ranges: &mut Vec<MemoryRangeEvidence>,
    check_name: &'static str,
    name: &'static str,
    range: MemoryRange,
    measured_mb: f64,
) {
    let verdict = range.classify(measured_mb);
    ranges.push(MemoryRangeEvidence {
        check_name,
        name,
        measured_mb,
        range,
        verdict,
    });
    checks.push(GateCheck {
        name: check_name,
        measured: format!("{measured_mb:.2} MB"),
        ceiling: format!("{:.1}-{:.1} MB", range.floor_mb, range.max_mb),
        passed: verdict.passed(),
    });
}

/// Builds the gate check that guards the settled-sample contract for one stage.
fn settlement_check(name: &'static str, settlement: &StageSettlement) -> GateCheck {
    let spread = settlement
        .spread_mb
        .map_or_else(|| String::from("n/a"), |spread| format!("{spread:.2} MB"));
    let presents = settlement.presented_frames;
    let measured = if settlement.settled {
        format!(
            "settled {:.2} MB, spread {spread} @ {} ms, 0 presents",
            settlement.measured_mb, settlement.elapsed_ms
        )
    } else if settlement.elapsed_ms == 0 {
        String::from("no late sample")
    } else if presents > 0 {
        format!(
            "unsettled: {presents} notch frame(s) presented between the early and late readings, spread {spread} @ {} ms",
            settlement.elapsed_ms
        )
    } else {
        format!("unsettled, spread {spread} @ {} ms", settlement.elapsed_ms)
    };
    GateCheck {
        name,
        measured,
        ceiling: format!(
            ">= {:.0} s, <= {:.1} MB spread, 0 presents",
            GATE_SETTLE_MIN_MS as f64 / 1000.0,
            GATE_SETTLE_TOLERANCE_MB
        ),
        passed: settlement.settled,
    }
}

/// Builds the gate check that fails a settled stage whose measurement window drew a frame.
///
/// This row is a functional invariant: the present count does not depend on host load, and a
/// read-only observer must not disturb the memory it measures. It fails in both gate modes.
fn settlement_frames_check(name: &'static str, settlement: &StageSettlement) -> GateCheck {
    let measured = match settlement.presented_frames {
        0 => String::from("none"),
        1 => String::from("1 frame"),
        frames => format!("{frames} frames"),
    };
    GateCheck {
        name,
        measured,
        ceiling: String::from("0 frames"),
        passed: settlement.presented_frames == 0,
    }
}

impl ReleaseGateMetrics {
    /// Evaluates every hard v1.0.0 ceiling and returns a detailed pass/fail breakdown.
    ///
    /// Memory rows are ranges: at or below the floor is the development goal, up to and
    /// including the maximum passes with an above-floor report, and above the maximum fails.
    pub fn evaluate(&self) -> ReleaseGateResult {
        let mut checks = Vec::new();
        let mut ranges = Vec::new();
        memory_rows(
            &mut checks,
            &mut ranges,
            "Deep Dormant Footprint",
            "deep_dormant",
            V1MemoryCeilings::DEEP_DORMANT_RANGE,
            self.deep_dormant_mb,
        );
        memory_rows(
            &mut checks,
            &mut ranges,
            "Warmed Deep Dormant Footprint",
            "warmed_deep_dormant",
            V1MemoryCeilings::WARMED_DEEP_DORMANT_RANGE,
            self.deep_dormant_warmed_mb,
        );
        memory_rows(
            &mut checks,
            &mut ranges,
            "Warm Dormant Footprint",
            "warm_dormant",
            V1MemoryCeilings::WARM_DORMANT_RANGE,
            self.warm_dormant_mb,
        );
        memory_rows(
            &mut checks,
            &mut ranges,
            "Compact Live Music Footprint",
            "compact_music",
            V1MemoryCeilings::COMPACT_MUSIC_RANGE,
            self.compact_music_mb,
        );
        checks.push(settlement_check(
            "Compact Settled Sample",
            &self.compact_music_settlement,
        ));
        checks.push(settlement_frames_check(
            "Compact Settled Sample Frames",
            &self.compact_music_settlement,
        ));
        memory_rows(
            &mut checks,
            &mut ranges,
            "Expanded Notch Footprint",
            "expanded",
            V1MemoryCeilings::EXPANDED_RANGE,
            self.expanded_mb,
        );
        checks.push(settlement_check(
            "Expanded Settled Sample",
            &self.expanded_settlement,
        ));
        checks.push(settlement_frames_check(
            "Expanded Settled Sample Frames",
            &self.expanded_settlement,
        ));
        memory_rows(
            &mut checks,
            &mut ranges,
            "Settings Open Footprint",
            "settings_open",
            V1MemoryCeilings::SETTINGS_OPEN_RANGE,
            self.settings_open_mb,
        );
        checks.push(settlement_check(
            "Settings Settled Sample",
            &self.settings_open_settlement,
        ));
        checks.push(settlement_frames_check(
            "Settings Settled Sample Frames",
            &self.settings_open_settlement,
        ));
        if let Some(displayed_mb) = self.settings_displayed_mb {
            memory_rows(
                &mut checks,
                &mut ranges,
                "Settings Displayed Footprint",
                "settings_displayed",
                V1MemoryCeilings::SETTINGS_OPEN_RANGE,
                displayed_mb,
            );
        } else {
            checks.push(GateCheck {
                name: "Settings Displayed Footprint",
                measured: String::from("measuring"),
                ceiling: format!(
                    "{:.1}-{:.1} MB",
                    V1MemoryCeilings::SETTINGS_OPEN_FLOOR_MB,
                    V1MemoryCeilings::SETTINGS_OPEN_MB
                ),
                passed: false,
            });
        }
        memory_rows(
            &mut checks,
            &mut ranges,
            "Settings Open (warm) Footprint",
            "settings_open_warm",
            V1MemoryCeilings::SETTINGS_OPEN_RANGE,
            self.settings_open_warm_mb,
        );
        checks.push(settlement_check(
            "Settings Warm Settled Sample",
            &self.settings_open_warm_settlement,
        ));
        checks.push(settlement_frames_check(
            "Settings Warm Settled Sample Frames",
            &self.settings_open_warm_settlement,
        ));
        checks.push(GateCheck {
            name: "Settings Idle Telemetry Timer",
            measured: if self.settings_idle_no_timer {
                String::from("none")
            } else {
                String::from("pending")
            },
            ceiling: String::from("none"),
            passed: self.settings_idle_no_timer,
        });
        checks.push(GateCheck {
            name: "Settings Host Released on Close",
            measured: if self.settings_host_released {
                String::from("released")
            } else {
                String::from("retained")
            },
            ceiling: String::from("released"),
            passed: self.settings_host_released,
        });
        checks.push(GateCheck {
            name: "Settings Idle CPU",
            measured: format!("{:.4}%", self.settings_idle_cpu_pct),
            ceiling: format!("< {:.2}%", V1MemoryCeilings::IDLE_CPU_PCT),
            passed: self.settings_idle_cpu_pct < V1MemoryCeilings::IDLE_CPU_PCT,
        });
        checks.push(GateCheck {
            name: "Deep Dormant Idle CPU",
            measured: format!("{:.4}%", self.deep_idle_cpu_pct),
            ceiling: format!("< {:.2}%", V1MemoryCeilings::IDLE_CPU_PCT),
            passed: self.deep_idle_cpu_pct < V1MemoryCeilings::IDLE_CPU_PCT,
        });
        checks.push(GateCheck {
            name: "Warm Dormant Idle CPU",
            measured: format!("{:.4}%", self.warm_idle_cpu_pct),
            ceiling: format!("< {:.2}%", V1MemoryCeilings::IDLE_CPU_PCT),
            passed: self.warm_idle_cpu_pct < V1MemoryCeilings::IDLE_CPU_PCT,
        });
        checks.push(GateCheck {
            name: "Post-Churn Footprint Delta (10+ cycles)",
            measured: format!("{:+.2} MB", self.post_churn_delta_mb),
            ceiling: format!("< {:.1} MB", V1MemoryCeilings::CHURN_DELTA_MB),
            passed: self.post_churn_delta_mb < V1MemoryCeilings::CHURN_DELTA_MB,
        });
        checks.push(GateCheck {
            name: "Open File Descriptor Delta",
            measured: format!("{:+}", self.fd_delta),
            ceiling: format!("<= {}", V1MemoryCeilings::FD_LEAK_MAX),
            passed: self.fd_delta <= V1MemoryCeilings::FD_LEAK_MAX,
        });
        checks.push(GateCheck {
            name: "Album Artwork RGBA Gauge Peak",
            measured: format_compact_bytes(self.artwork_peak_bytes),
            ceiling: format!(
                "<= {}",
                format_compact_bytes(V1MemoryCeilings::ARTWORK_MAX_BYTES)
            ),
            passed: self.artwork_peak_bytes <= V1MemoryCeilings::ARTWORK_MAX_BYTES,
        });
        checks.push(GateCheck {
            name: "Shelf Thumbnails LRU Gauge Peak",
            measured: format_compact_bytes(self.shelf_thumbnails_peak_bytes),
            ceiling: format!(
                "<= {}",
                format_compact_bytes(V1MemoryCeilings::SHELF_THUMBNAILS_MAX_BYTES)
            ),
            passed: self.shelf_thumbnails_peak_bytes
                <= V1MemoryCeilings::SHELF_THUMBNAILS_MAX_BYTES,
        });

        if let Some(settings_delta) = self.settings_closed_delta_mb {
            checks.push(GateCheck {
                name: "Settings Open/Close Residual Delta",
                measured: format!("{settings_delta:+.2} MB"),
                ceiling: format!("< {:.1} MB", V1MemoryCeilings::CHURN_DELTA_MB),
                passed: settings_delta < V1MemoryCeilings::CHURN_DELTA_MB,
            });
        }

        let passed = checks.iter().all(|c| c.passed);
        ReleaseGateResult {
            passed,
            checks,
            ranges,
        }
    }
}

impl ReleaseGateResult {
    /// Whether every check that `mode` may certify passed.
    ///
    /// Functional mode keeps all memory/CPU readings in the result as evidence but does not
    /// fail the run on them; final mode requires every check. Functional invariants (timer,
    /// host release, FD leak) must pass in both modes.
    pub fn passed_for(&self, mode: GateMode) -> bool {
        self.checks
            .iter()
            .all(|check| check.passed || (!mode.certifies_memory() && check.is_memory_evidence()))
    }

    /// Whether this result is a release certification under `mode`.
    ///
    /// A functional run can never certify, even when every informational ceiling happens to be
    /// clean; the quiet-host distinction is part of the contract.
    pub fn certified(&self, mode: GateMode) -> bool {
        mode.certifies_memory() && self.passed
    }

    /// Every memory row's machine-readable `GATE_RANGE` line, including rows below the floor.
    /// Each carries the distance to the floor (`over_floor_mb` or `under_floor_mb`).
    pub fn range_lines(&self) -> Vec<String> {
        self.ranges
            .iter()
            .map(MemoryRangeEvidence::gate_line)
            .collect()
    }

    /// The rows above the floor: reported with their number, never a failure by themselves.
    pub fn above_floor_rows(&self) -> Vec<&MemoryRangeEvidence> {
        self.ranges
            .iter()
            .filter(|evidence| evidence.verdict == MemoryVerdict::AboveFloor)
            .collect()
    }

    /// Renders a clean GitHub-flavored Markdown summary table for CI/release logs.
    pub fn to_markdown_table(&self) -> String {
        self.to_markdown_table_for(GateMode::Final)
    }

    /// Renders the table for `mode`; over-ceiling memory evidence reads `INFO` in a functional
    /// run, and a passing row above its floor reads `PASS (above floor)`.
    pub fn to_markdown_table_for(&self, mode: GateMode) -> String {
        let mut out = String::from(
            "| Gate Metric | Measured | v1 Range | Status |\n| --- | --- | --- | --- |\n",
        );
        for check in &self.checks {
            let above_floor = self.ranges.iter().any(|evidence| {
                evidence.check_name == check.name && evidence.verdict == MemoryVerdict::AboveFloor
            });
            let status = if check.passed && above_floor {
                "PASS (above floor)"
            } else if check.passed {
                "PASS"
            } else if !mode.certifies_memory() && check.is_memory_evidence() {
                "INFO"
            } else {
                "FAIL"
            };
            out.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                check.name, check.measured, check.ceiling, status
            ));
        }
        out
    }
}

#[cfg(test)]
mod seq_tests {
    use super::*;

    #[test]
    fn same_values_ignores_sample_seq() {
        let base = MemoryTelemetry {
            footprint_bytes: 20 << 20,
            resident_bytes: 30 << 20,
            cpu_pct: 0.5,
            sample_seq: 1,
            ..MemoryTelemetry::default()
        };
        let mut next = base.clone();
        next.sample_seq = 2;
        assert!(base.same_values(&next));
        next.cpu_pct = 0.6;
        assert!(!base.same_values(&next));
    }
}
