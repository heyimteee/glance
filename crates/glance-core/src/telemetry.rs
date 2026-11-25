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
    pub expanded_mb: f64,
    /// Settings window visible with the on-demand Memory tab sample; no periodic repaint.
    pub settings_open_mb: f64,
    /// Value the Memory tab showed as `CURRENT FOOTPRINT` when the gate sampled. `None` while
    /// the window is still measuring (first-paint peak withheld), which fails the gate.
    pub settings_displayed_mb: Option<f64>,
    /// Second Settings open, proving the on-demand path does not grow.
    pub settings_open_warm_mb: f64,
    /// True when the settled Settings window has no pending telemetry wake.
    pub settings_idle_no_timer: bool,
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

/// Result of evaluating one individual v1 release-gate invariant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GateCheck {
    pub name: &'static str,
    pub measured: String,
    pub ceiling: String,
    pub passed: bool,
}

/// Full release-gate evaluation outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseGateResult {
    pub passed: bool,
    pub checks: Vec<GateCheck>,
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
            GateCheck {
                name: "Expanded Notch Footprint",
                measured: format!("{:.2} MB", self.expanded_mb),
                ceiling: format!("<= {:.1} MB", V1MemoryCeilings::EXPANDED_MB),
                passed: self.expanded_mb <= V1MemoryCeilings::EXPANDED_MB,
            },
            GateCheck {
                name: "Settings Open Footprint",
                measured: format!("{:.2} MB", self.settings_open_mb),
                ceiling: format!("<= {:.1} MB", V1MemoryCeilings::SETTINGS_OPEN_MB),
                passed: self.settings_open_mb <= V1MemoryCeilings::SETTINGS_OPEN_MB,
            },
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
    /// Renders a clean GitHub-flavored Markdown summary table for CI/release logs.
    pub fn to_markdown_table(&self) -> String {
        let mut out = String::from(
            "| Gate Metric | Measured | v1 Ceiling | Status |\n| --- | --- | --- | --- |\n",
        );
        for check in &self.checks {
            let status = if check.passed { "PASS" } else { "FAIL" };
            out.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                check.name, check.measured, check.ceiling, status
            ));
        }
        out
    }
}
