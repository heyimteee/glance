//! The authoritative release ceilings (ADR 0006).
//!
//! `release.toml` at the repository root is the user approval. [`COMMITTED`] is compiled from
//! it by `build.rs`, so the product gate cannot disagree with the file, cannot read a local
//! copy, and has no default to fall back to when a key disappears. The shell gate reads the
//! same file with `scripts/release_ceilings.py`.
//!
//! `--final` must not be talked out of a ceiling: [`settings_memory_for_run`] refuses the
//! `GLANCE_GATE_OPEN_MB`/`GLANCE_GATE_CLOSE_MB` overrides in a final run. Development and
//! exploratory runs may still use them; such a run is not a certification.

use std::fmt;

/// Every approved ceiling, in the units its gate compares against (MiB or milliseconds).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ceilings {
    pub settings_open_mb: f64,
    pub settings_closed_mb: f64,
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
    pub notch_warm_dormant_mb: f64,
    pub notch_compact_mb: f64,
    pub notch_expanded_mb: f64,
    pub notch_warmed_deep_dormant_mb: f64,
}

include!(concat!(env!("OUT_DIR"), "/committed_ceilings.rs"));

/// The Settings-memory ceilings a single run measures against.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SettingsMemoryCeilings {
    pub open_mb: f64,
    pub closed_mb: f64,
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
    Ok(Ceilings {
        settings_open_mb: number(&document, "settings.memory.open_mb")?,
        settings_closed_mb: number(&document, "settings.memory.closed_mb")?,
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
        notch_deep_dormant_mb: number(&document, "notch.memory.deep_dormant_mb")?,
        notch_warm_dormant_mb: number(&document, "notch.memory.warm_dormant_mb")?,
        notch_compact_mb: number(&document, "notch.memory.compact_mb")?,
        notch_expanded_mb: number(&document, "notch.memory.expanded_mb")?,
        notch_warmed_deep_dormant_mb: number(&document, "notch.memory.warmed_deep_dormant_mb")?,
    })
}

/// Resolves the Settings-memory ceilings for one run.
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
    Ok(SettingsMemoryCeilings { open_mb, closed_mb })
}
