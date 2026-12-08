//! The authoritative release ceilings (ADR 0006).
//!
//! `release.toml` at the repository root is the user approval. [`COMMITTED`] is compiled from
//! it by `build.rs`, so the product gate cannot disagree with the file, cannot read a local
//! copy, and has no default to fall back to when a key disappears. The shell gate reads the
//! same file with `scripts/release_ceilings.py`.
//!
//! Memory limits are ranges: a **floor** (the development goal) and a **maximum** (what blocks
//! a release). Below the floor is good, never a failure; a reading between the floor and the
//! maximum passes and is reported as above the floor. [`MemoryRange::classify`] is the one
//! classification used by the product gate and the Settings gate.
//!
//! `--final` must not be talked out of a ceiling: [`settings_memory_for_run`] refuses the
//! `GLANCE_GATE_OPEN_MB`/`GLANCE_GATE_CLOSE_MB` overrides in a final run. Development and
//! exploratory runs may still use them; such a run is not a certification.

use std::fmt;

/// One approved memory range in MiB: the floor is the development goal, the maximum the
/// enforced ceiling. A reading below the floor is good and never a failure.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MemoryRange {
    pub floor_mb: f64,
    pub max_mb: f64,
}

/// Where one measurement falls against a [`MemoryRange`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryVerdict {
    /// At or below the floor: the development goal, always a pass.
    Within,
    /// Above the floor but at or below the maximum: a pass, reported with its distance.
    AboveFloor,
    /// Above the maximum: the only failing verdict.
    Over,
}

impl MemoryVerdict {
    /// Whether the measurement may release: within the range and above the floor both pass.
    pub const fn passed(self) -> bool {
        !matches!(self, Self::Over)
    }

    /// Stable machine-readable label for `GATE_RANGE`.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Within => "within",
            Self::AboveFloor => "above_floor",
            Self::Over => "over",
        }
    }
}

impl MemoryRange {
    pub const fn new(floor_mb: f64, max_mb: f64) -> Self {
        Self { floor_mb, max_mb }
    }

    /// The one classification: at or below the floor is within; up to and including the
    /// maximum is above the floor; anything higher is over.
    pub fn classify(&self, measured_mb: f64) -> MemoryVerdict {
        if measured_mb <= self.floor_mb {
            MemoryVerdict::Within
        } else if measured_mb <= self.max_mb {
            MemoryVerdict::AboveFloor
        } else {
            MemoryVerdict::Over
        }
    }

    /// A `GATE_RANGE` line carrying the distance to the floor in either direction and the
    /// verdict. Every memory row emits one, including rows that pass below the floor.
    pub fn gate_line(&self, name: &str, measured_mb: f64) -> String {
        let verdict = self.classify(measured_mb);
        if measured_mb >= self.floor_mb {
            format!(
                "GATE_RANGE name={name} measured_mb={measured_mb:.2} floor_mb={:.2} max_mb={:.2} over_floor_mb={:.2} verdict={}",
                self.floor_mb,
                self.max_mb,
                measured_mb - self.floor_mb,
                verdict.label()
            )
        } else {
            format!(
                "GATE_RANGE name={name} measured_mb={measured_mb:.2} floor_mb={:.2} max_mb={:.2} under_floor_mb={:.2} verdict={}",
                self.floor_mb,
                self.max_mb,
                self.floor_mb - measured_mb,
                verdict.label()
            )
        }
    }
}

/// Every approved ceiling, in the units its gate compares against (MiB or milliseconds).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ceilings {
    pub settings_open_mb: f64,
    pub settings_open_floor_mb: f64,
    pub settings_closed_mb: f64,
    pub settings_closed_floor_mb: f64,
    pub settings_graphics_mb: f64,
    pub settings_first_switch_ms: u64,
    pub settings_first_switch_drops: u64,
    pub settings_first_switch_commit_ms: u64,
    pub standard_switch_ms: u64,
    pub standard_switch_commit_ms: u64,
    pub standard_switch_drops: u64,
    pub settings_preview_ms: u64,
    pub settings_preview_drops: u64,
    pub notch_deep_dormant_mb: f64,
    pub notch_deep_dormant_floor_mb: f64,
    pub notch_warm_dormant_mb: f64,
    pub notch_warm_dormant_floor_mb: f64,
    pub notch_compact_mb: f64,
    pub notch_compact_floor_mb: f64,
    pub notch_expanded_mb: f64,
    pub notch_expanded_floor_mb: f64,
    pub notch_warmed_deep_dormant_mb: f64,
    pub notch_warmed_deep_dormant_floor_mb: f64,
}

include!(concat!(env!("OUT_DIR"), "/committed_ceilings.rs"));

/// The Settings-memory ranges a single run measures against.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SettingsMemoryCeilings {
    pub open_mb: f64,
    pub open_floor_mb: f64,
    pub closed_mb: f64,
    pub closed_floor_mb: f64,
}

impl SettingsMemoryCeilings {
    /// The open-Settings range. A development override may tighten the maximum below the
    /// approved floor; the range then collapses to that maximum so it stays well-formed.
    pub const fn open_range(&self) -> MemoryRange {
        let floor_mb = if self.open_floor_mb <= self.open_mb {
            self.open_floor_mb
        } else {
            self.open_mb
        };
        MemoryRange::new(floor_mb, self.open_mb)
    }

    /// The closed-Settings range, with the same development-override rule.
    pub const fn closed_range(&self) -> MemoryRange {
        let floor_mb = if self.closed_floor_mb <= self.closed_mb {
            self.closed_floor_mb
        } else {
            self.closed_mb
        };
        MemoryRange::new(floor_mb, self.closed_mb)
    }
}

/// A missing, malformed or refused ceiling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CeilingsError(String);

impl CeilingsError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// The human-readable reason, for a `GATE fail=` line or a script's stderr.
    pub fn reason(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CeilingsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for CeilingsError {}

fn lookup<'a>(document: &'a toml::Value, path: &str) -> Option<&'a toml::Value> {
    path.split('.')
        .try_fold(document, |value, key| value.get(key))
}

fn number(document: &toml::Value, path: &str) -> Result<f64, CeilingsError> {
    let value = lookup(document, path)
        .ok_or_else(|| CeilingsError::new(format!("release.toml is missing the ceiling {path}")))?;
    let number = value
        .as_float()
        .or_else(|| value.as_integer().map(|value| value as f64))
        .ok_or_else(|| {
            CeilingsError::new(format!("release.toml ceiling {path} must be a number"))
        })?;
    if !number.is_finite() || number < 0.0 {
        return Err(CeilingsError::new(format!(
            "release.toml ceiling {path} must be finite and non-negative"
        )));
    }
    Ok(number)
}

fn count(document: &toml::Value, path: &str) -> Result<u64, CeilingsError> {
    let value = lookup(document, path)
        .ok_or_else(|| CeilingsError::new(format!("release.toml is missing the ceiling {path}")))?;
    let number = value.as_integer().ok_or_else(|| {
        CeilingsError::new(format!("release.toml ceiling {path} must be an integer"))
    })?;
    u64::try_from(number).map_err(|_| {
        CeilingsError::new(format!("release.toml ceiling {path} must be non-negative"))
    })
}

/// Reads one floor/maximum pair. A missing key is an error by name; a floor above its maximum
/// is an error naming both keys, never a silently inverted range.
fn range(
    document: &toml::Value,
    table: &str,
    floor_key: &str,
    max_key: &str,
) -> Result<MemoryRange, CeilingsError> {
    let floor_path = format!("{table}.{floor_key}");
    let max_path = format!("{table}.{max_key}");
    let floor_mb = number(document, &floor_path)?;
    let max_mb = number(document, &max_path)?;
    if floor_mb > max_mb {
        return Err(CeilingsError::new(format!(
            "release.toml {floor_path} ({floor_mb}) must not exceed {max_path} ({max_mb})"
        )));
    }
    Ok(MemoryRange::new(floor_mb, max_mb))
}

/// Parses a ceilings document. Every key is required; a missing or malformed key is an error,
/// never a default. [`COMMITTED`] is this function applied to the committed file at build time.
pub fn parse(text: &str) -> Result<Ceilings, CeilingsError> {
    let document: toml::Value = toml::from_str(text)
        .map_err(|error| CeilingsError::new(format!("invalid release.toml: {error}")))?;
    let schema = document
        .get("schema")
        .and_then(toml::Value::as_integer)
        .ok_or_else(|| CeilingsError::new("release.toml is missing schema = 1"))?;
    if schema != 1 {
        return Err(CeilingsError::new(format!(
            "release.toml schema must be 1, got {schema}"
        )));
    }
    let settings_open = range(&document, "settings.memory", "open_floor_mb", "open_mb")?;
    let settings_closed = range(&document, "settings.memory", "closed_floor_mb", "closed_mb")?;
    let deep_dormant = range(
        &document,
        "notch.memory",
        "deep_dormant_floor_mb",
        "deep_dormant_mb",
    )?;
    let warm_dormant = range(
        &document,
        "notch.memory",
        "warm_dormant_floor_mb",
        "warm_dormant_mb",
    )?;
    let compact = range(&document, "notch.memory", "compact_floor_mb", "compact_mb")?;
    let expanded = range(
        &document,
        "notch.memory",
        "expanded_floor_mb",
        "expanded_mb",
    )?;
    let warmed_deep_dormant = range(
        &document,
        "notch.memory",
        "warmed_deep_dormant_floor_mb",
        "warmed_deep_dormant_mb",
    )?;
    Ok(Ceilings {
        settings_open_mb: settings_open.max_mb,
        settings_open_floor_mb: settings_open.floor_mb,
        settings_closed_mb: settings_closed.max_mb,
        settings_closed_floor_mb: settings_closed.floor_mb,
        settings_graphics_mb: number(&document, "settings.memory.graphics_mb")?,
        settings_first_switch_ms: count(&document, "settings.latency.first_switch_ms")?,
        settings_first_switch_drops: count(&document, "settings.latency.first_switch_drops")?,
        settings_first_switch_commit_ms: count(
            &document,
            "settings.latency.first_switch_commit_ms",
        )?,
        standard_switch_ms: count(&document, "settings.latency.standard_switch_ms")?,
        standard_switch_commit_ms: count(&document, "settings.latency.standard_switch_commit_ms")?,
        standard_switch_drops: count(&document, "settings.latency.standard_switch_drops")?,
        settings_preview_ms: count(&document, "settings.latency.preview_ms")?,
        settings_preview_drops: count(&document, "settings.latency.preview_drops")?,
        notch_deep_dormant_mb: deep_dormant.max_mb,
        notch_deep_dormant_floor_mb: deep_dormant.floor_mb,
        notch_warm_dormant_mb: warm_dormant.max_mb,
        notch_warm_dormant_floor_mb: warm_dormant.floor_mb,
        notch_compact_mb: compact.max_mb,
        notch_compact_floor_mb: compact.floor_mb,
        notch_expanded_mb: expanded.max_mb,
        notch_expanded_floor_mb: expanded.floor_mb,
        notch_warmed_deep_dormant_mb: warmed_deep_dormant.max_mb,
        notch_warmed_deep_dormant_floor_mb: warmed_deep_dormant.floor_mb,
    })
}

/// Resolves the Settings-memory ranges for one run.
///
/// A final run ignores no ceiling: if either environment override is present, it is an error
/// naming the variable and `release.toml`. A development run may use the overrides; an
/// unparseable development value falls back to the committed one (the old behaviour), and the
/// resulting run cannot certify.
pub fn settings_memory_for_run(
    final_run: bool,
    open_override: Option<&str>,
    close_override: Option<&str>,
) -> Result<SettingsMemoryCeilings, CeilingsError> {
    if final_run {
        let mut present = Vec::new();
        if open_override.is_some() {
            present.push("GLANCE_GATE_OPEN_MB");
        }
        if close_override.is_some() {
            present.push("GLANCE_GATE_CLOSE_MB");
        }
        if !present.is_empty() {
            return Err(CeilingsError::new(format!(
                "{} not allowed in --final; ceilings come from release.toml (ADR 0006)",
                present.join(" and ")
            )));
        }
    }
    let open_mb = open_override
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value >= 0.0)
        .unwrap_or(COMMITTED.settings_open_mb);
    let closed_mb = close_override
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value >= 0.0)
        .unwrap_or(COMMITTED.settings_closed_mb);
    Ok(SettingsMemoryCeilings {
        open_mb,
        open_floor_mb: COMMITTED.settings_open_floor_mb,
        closed_mb,
        closed_floor_mb: COMMITTED.settings_closed_floor_mb,
    })
}
