//! Pure memory telemetry models, v1 Apple M4 release-gate ceiling evaluation,
//! and static `procwatch::Gauge` hooks for Glance's bounded media/shelf caches.

use procwatch::Gauge;
use serde::{Deserialize, Serialize};

use crate::machine::NotchPhase;
use crate::media::ARTWORK_MAX_BYTES;
use crate::shelf::THUMBNAIL_MAX_TOTAL_BYTES;

/// Bytes in one binary mebibyte (`1,048,576`).
pub const MIB: f64 = 1024.0 * 1024.0;

/// Label for the settled, current physical footprint shown by the Memory tab.
pub const CURRENT_FOOTPRINT_LABEL: &str = "CURRENT FOOTPRINT";

/// Label for the process lifetime maximum, kept textually separate from the current footprint.
pub const LIFETIME_PEAK_LABEL: &str = "Lifetime peak";

/// Exact `procwatch::Gauge` name tracking the single reused album artwork `Pixels` slot.
pub const GAUGE_ARTWORK_RGBA: &str = "artwork_rgba";

/// Exact `procwatch::Gauge` name tracking the 16-item QuickLook thumbnail LRU cache.
pub const GAUGE_SHELF_THUMBNAILS: &str = "shelf_thumbnails";

static ARTWORK_RGBA_GAUGE: Gauge = Gauge::new(GAUGE_ARTWORK_RGBA);
static SHELF_THUMBNAILS_GAUGE: Gauge = Gauge::new(GAUGE_SHELF_THUMBNAILS);

/// Updates the process-wide `procwatch` gauge for the single reused album artwork RGBA slot.
pub fn set_artwork_rgba_bytes(bytes: usize) {
    ARTWORK_RGBA_GAUGE.set(bytes);
}

/// Reads the current byte count reported by the `"artwork_rgba"` `procwatch::Gauge`.
pub fn artwork_rgba_bytes() -> u64 {
    ARTWORK_RGBA_GAUGE.get().max(0) as u64
}

/// Updates the process-wide `procwatch` gauge for the bounded QuickLook thumbnail LRU cache.
pub fn set_shelf_thumbnail_bytes(bytes: usize) {
    SHELF_THUMBNAILS_GAUGE.set(bytes);
}

/// Reads the current byte count reported by the `"shelf_thumbnails"` `procwatch::Gauge`.
pub fn shelf_thumbnail_bytes() -> u64 {
    SHELF_THUMBNAILS_GAUGE.get().max(0) as u64
}

/// Hard Glance v1.0.0 memory, idle CPU, leak, and subsystem cache ceilings on Apple Silicon.
pub struct V1MemoryCeilings;

impl V1MemoryCeilings {
    pub const DEEP_DORMANT_MB: f64 = 18.0;
    pub const WARM_DORMANT_MB: f64 = 22.0;
    pub const COMPACT_MUSIC_MB: f64 = 30.0;
    /// Expanded notch ceiling. The app's own surfaces, caches and live heap fit under 41 MB;
    /// the extra 4 MB is Rune's immutable `2048x2048` CPU glyph-atlas page, which the framework
    /// allocates on the first text mask and never returns while the overlay stays warm.
    pub const EXPANDED_MB: f64 = 46.0;
    /// Settings-window transient footprint ceiling, sampled on open before any repaint. This is
    /// deliberately separate from the notch-state budgets above.
    pub const SETTINGS_OPEN_MB: f64 = 55.0;
    /// Warmed Deep Dormant ceiling (after media/shelf/Settings have populated Rune's fixed
    /// 4 MB glyph and 1 MB image atlases). The cold Deep Dormant ceiling stays 18 MB.
    pub const WARMED_DEEP_DORMANT_MB: f64 = 30.0;
    pub const IDLE_CPU_PCT: f64 = 0.05;
    pub const CHURN_DELTA_MB: f64 = 2.0;
    pub const FD_LEAK_MAX: i64 = 0;
    pub const ARTWORK_MAX_BYTES: u64 = ARTWORK_MAX_BYTES as u64;
    pub const SHELF_THUMBNAILS_MAX_BYTES: u64 = THUMBNAIL_MAX_TOTAL_BYTES as u64;

    /// Returns the active v1 physical-footprint ceiling in MiB for `phase`.
    pub const fn for_phase(phase: NotchPhase) -> f64 {
        match phase {
            NotchPhase::DeepDormant => Self::DEEP_DORMANT_MB,
            NotchPhase::WarmDormant => Self::WARM_DORMANT_MB,
            NotchPhase::CompactPill => Self::COMPACT_MUSIC_MB,
            NotchPhase::ExpandedNotch => Self::EXPANDED_MB,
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
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettleSample {
    /// Milliseconds since the stage was entered (window open, compact reveal, ...).
    pub elapsed_ms: u64,
    /// `procwatch` physical footprint in MiB.
    pub footprint_mb: f64,
}

/// Evidence for one release-gate stage measured on the settled plateau.
///
/// The legacy early sample is kept so a transient-only excursion (first paint above a
/// ceiling that releases before the plateau) is distinguishable from a stable overage.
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
    /// True when both late readings are at/after [`GATE_SETTLE_MIN_MS`], at least
    /// [`GATE_SETTLE_STEP_MS`] apart, and within [`GATE_SETTLE_TOLERANCE_MB`].
    pub settled: bool,
}

impl StageSettlement {
    /// Evaluates the settled-sample contract for `samples` (oldest first).
    pub fn from_samples(early_mb: Option<f64>, samples: &[SettleSample]) -> Self {
        let Some(last) = samples.last() else {
            return Self {
                early_mb,
                ..Self::default()
            };
        };
        let previous = samples.len().checked_sub(2).map(|idx| samples[idx]);
        let spread_mb = previous.map(|prev| (last.footprint_mb - prev.footprint_mb).abs());
        let settled = previous.is_some_and(|prev| {
            prev.elapsed_ms >= GATE_SETTLE_MIN_MS
                && last.elapsed_ms >= GATE_SETTLE_MIN_MS
                && last.elapsed_ms.saturating_sub(prev.elapsed_ms) >= GATE_SETTLE_STEP_MS
                && spread_mb.is_some_and(|spread| spread <= GATE_SETTLE_TOLERANCE_MB)
        });
        Self {
            early_mb,
            measured_mb: last.footprint_mb,
            spread_mb,
            elapsed_ms: last.elapsed_ms,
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

/// Point-in-time `procwatch` memory & CPU telemetry snapshot displayed in Settings.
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
    pub unaccounted_bytes: Option<i64>,
    pub phase: NotchPhase,
    pub sample_seq: u64,
}

impl MemoryTelemetry {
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

    /// Health against an explicit budget ceiling. Settings uses its 55 MB Settings-open budget
    /// instead of the notch-phase ceiling, because the visible Settings window is included.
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
        )
    }

    /// The inverse of [`Self::is_functional_invariant`].
    pub fn is_memory_evidence(&self) -> bool {
        !self.is_functional_invariant()
    }
}

/// Full release-gate evaluation outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseGateResult {
    pub passed: bool,
    pub checks: Vec<GateCheck>,
}

/// Builds the gate check that guards the settled-sample contract for one stage.
fn settlement_check(name: &'static str, settlement: &StageSettlement) -> GateCheck {
    let spread = settlement
        .spread_mb
        .map_or_else(|| String::from("n/a"), |spread| format!("{spread:.2} MB"));
    let measured = if settlement.settled {
        format!(
            "settled {:.2} MB, spread {spread} @ {} ms",
            settlement.measured_mb, settlement.elapsed_ms
        )
    } else if settlement.elapsed_ms == 0 {
        String::from("no late sample")
    } else {
        format!("unsettled, spread {spread} @ {} ms", settlement.elapsed_ms)
    };
    GateCheck {
        name,
        measured,
        ceiling: format!(
            ">= {:.0} s and <= {:.1} MB spread",
            GATE_SETTLE_MIN_MS as f64 / 1000.0,
            GATE_SETTLE_TOLERANCE_MB
        ),
        passed: settlement.settled,
    }
}

impl ReleaseGateMetrics {
    /// Evaluates every hard v1.0.0 ceiling and returns a detailed pass/fail breakdown.
    pub fn evaluate(&self) -> ReleaseGateResult {
        let mut checks = vec![
            GateCheck {
                name: "Deep Dormant Footprint",
                measured: format!("{:.2} MB", self.deep_dormant_mb),
                ceiling: format!("<= {:.1} MB", V1MemoryCeilings::DEEP_DORMANT_MB),
                passed: self.deep_dormant_mb <= V1MemoryCeilings::DEEP_DORMANT_MB,
            },
            GateCheck {
                name: "Warmed Deep Dormant Footprint",
                measured: format!("{:.2} MB", self.deep_dormant_warmed_mb),
                ceiling: format!("<= {:.1} MB", V1MemoryCeilings::WARMED_DEEP_DORMANT_MB),
                passed: self.deep_dormant_warmed_mb <= V1MemoryCeilings::WARMED_DEEP_DORMANT_MB,
            },
            GateCheck {
                name: "Warm Dormant Footprint",
                measured: format!("{:.2} MB", self.warm_dormant_mb),
                ceiling: format!("<= {:.1} MB", V1MemoryCeilings::WARM_DORMANT_MB),
                passed: self.warm_dormant_mb <= V1MemoryCeilings::WARM_DORMANT_MB,
            },
            GateCheck {
                name: "Compact Live Music Footprint",
                measured: format!("{:.2} MB", self.compact_music_mb),
                ceiling: format!("<= {:.1} MB", V1MemoryCeilings::COMPACT_MUSIC_MB),
                passed: self.compact_music_mb <= V1MemoryCeilings::COMPACT_MUSIC_MB,
            },
            settlement_check("Compact Settled Sample", &self.compact_music_settlement),
            GateCheck {
                name: "Expanded Notch Footprint",
                measured: format!("{:.2} MB", self.expanded_mb),
                ceiling: format!("<= {:.1} MB", V1MemoryCeilings::EXPANDED_MB),
                passed: self.expanded_mb <= V1MemoryCeilings::EXPANDED_MB,
            },
            settlement_check("Expanded Settled Sample", &self.expanded_settlement),
            GateCheck {
                name: "Settings Open Footprint",
                measured: format!("{:.2} MB", self.settings_open_mb),
                ceiling: format!("<= {:.1} MB", V1MemoryCeilings::SETTINGS_OPEN_MB),
                passed: self.settings_open_mb <= V1MemoryCeilings::SETTINGS_OPEN_MB,
            },
            settlement_check("Settings Settled Sample", &self.settings_open_settlement),
            GateCheck {
                name: "Settings Displayed Footprint",
                measured: self
                    .settings_displayed_mb
                    .map_or_else(|| String::from("measuring"), |mb| format!("{mb:.2} MB")),
                ceiling: format!("<= {:.1} MB", V1MemoryCeilings::SETTINGS_OPEN_MB),
                passed: self
                    .settings_displayed_mb
                    .is_some_and(|mb| mb <= V1MemoryCeilings::SETTINGS_OPEN_MB),
            },
            GateCheck {
                name: "Settings Open (warm) Footprint",
                measured: format!("{:.2} MB", self.settings_open_warm_mb),
                ceiling: format!("<= {:.1} MB", V1MemoryCeilings::SETTINGS_OPEN_MB),
                passed: self.settings_open_warm_mb <= V1MemoryCeilings::SETTINGS_OPEN_MB,
            },
            settlement_check(
                "Settings Warm Settled Sample",
                &self.settings_open_warm_settlement,
            ),
            GateCheck {
                name: "Settings Idle Telemetry Timer",
                measured: if self.settings_idle_no_timer {
                    String::from("none")
                } else {
                    String::from("pending")
                },
                ceiling: String::from("none"),
                passed: self.settings_idle_no_timer,
            },
            GateCheck {
                name: "Settings Host Released on Close",
                measured: if self.settings_host_released {
                    String::from("released")
                } else {
                    String::from("retained")
                },
                ceiling: String::from("released"),
                passed: self.settings_host_released,
            },
            GateCheck {
                name: "Settings Idle CPU",
                measured: format!("{:.4}%", self.settings_idle_cpu_pct),
                ceiling: format!("< {:.2}%", V1MemoryCeilings::IDLE_CPU_PCT),
                passed: self.settings_idle_cpu_pct < V1MemoryCeilings::IDLE_CPU_PCT,
            },
            GateCheck {
                name: "Deep Dormant Idle CPU",
                measured: format!("{:.4}%", self.deep_idle_cpu_pct),
                ceiling: format!("< {:.2}%", V1MemoryCeilings::IDLE_CPU_PCT),
                passed: self.deep_idle_cpu_pct < V1MemoryCeilings::IDLE_CPU_PCT,
            },
            GateCheck {
                name: "Warm Dormant Idle CPU",
                measured: format!("{:.4}%", self.warm_idle_cpu_pct),
                ceiling: format!("< {:.2}%", V1MemoryCeilings::IDLE_CPU_PCT),
                passed: self.warm_idle_cpu_pct < V1MemoryCeilings::IDLE_CPU_PCT,
            },
            GateCheck {
                name: "Post-Churn Footprint Delta (10+ cycles)",
                measured: format!("{:+.2} MB", self.post_churn_delta_mb),
                ceiling: format!("< {:.1} MB", V1MemoryCeilings::CHURN_DELTA_MB),
                passed: self.post_churn_delta_mb < V1MemoryCeilings::CHURN_DELTA_MB,
            },
            GateCheck {
                name: "Open File Descriptor Delta",
                measured: format!("{:+}", self.fd_delta),
                ceiling: format!("<= {}", V1MemoryCeilings::FD_LEAK_MAX),
                passed: self.fd_delta <= V1MemoryCeilings::FD_LEAK_MAX,
            },
            GateCheck {
                name: "Album Artwork RGBA Gauge Peak",
                measured: format_compact_bytes(self.artwork_peak_bytes),
                ceiling: format!(
                    "<= {}",
                    format_compact_bytes(V1MemoryCeilings::ARTWORK_MAX_BYTES)
                ),
                passed: self.artwork_peak_bytes <= V1MemoryCeilings::ARTWORK_MAX_BYTES,
            },
            GateCheck {
                name: "Shelf Thumbnails LRU Gauge Peak",
                measured: format_compact_bytes(self.shelf_thumbnails_peak_bytes),
                ceiling: format!(
                    "<= {}",
                    format_compact_bytes(V1MemoryCeilings::SHELF_THUMBNAILS_MAX_BYTES)
                ),
                passed: self.shelf_thumbnails_peak_bytes
                    <= V1MemoryCeilings::SHELF_THUMBNAILS_MAX_BYTES,
            },
        ];

        if let Some(settings_delta) = self.settings_closed_delta_mb {
            checks.push(GateCheck {
                name: "Settings Open/Close Residual Delta",
                measured: format!("{settings_delta:+.2} MB"),
                ceiling: format!("< {:.1} MB", V1MemoryCeilings::CHURN_DELTA_MB),
                passed: settings_delta < V1MemoryCeilings::CHURN_DELTA_MB,
            });
        }

        let passed = checks.iter().all(|c| c.passed);
        ReleaseGateResult { passed, checks }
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

    /// Renders a clean GitHub-flavored Markdown summary table for CI/release logs.
    pub fn to_markdown_table(&self) -> String {
        self.to_markdown_table_for(GateMode::Final)
    }

    /// Renders the table for `mode`; over-ceiling memory evidence reads `INFO` in a functional run.
    pub fn to_markdown_table_for(&self, mode: GateMode) -> String {
        let mut out = String::from(
            "| Gate Metric | Measured | v1 Ceiling | Status |\n| --- | --- | --- | --- |\n",
        );
        for check in &self.checks {
            let status = if check.passed {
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
