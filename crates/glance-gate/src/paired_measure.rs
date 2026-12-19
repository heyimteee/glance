//! Paired shorter-measurements proof (#172): 6s vs 14s Settings memory and 10s vs
//! 30s idle CPU per pane, recorded next to today's readings in the same runs.
//!
//! This module only records and judges paired evidence. It never activates shorter
//! measurements and never changes a ceiling: ADR 0006 (which records the approved
//! values in `release.toml`) can be amended only with the user's explicit yes, and a
//! passing study (`MethodDecision::EligibleForProposal`) is exactly the evidence that
//! may be put to the user. Every doubt -- too few pairs, fewer than three visible
//! pairs, a memory delta over 0.10 MB on any single pair, a CPU verdict flip on any
//! pane of any pair, or a malformed/duplicate record -- is `KeepCurrent`.
//!
//! Memory agreement is judged in decimal, not binary floating point. The JSON inputs
//! are decimal MB readings (the Settings gate prints them at two decimals), and
//! binary subtraction misjudges the boundary: `26.10 - 26.00` in `f64` is
//! `0.10000000000000142`, which would false-fail a true 0.10 MB delta. So each input
//! is converted through its shortest round-trip decimal representation into an exact
//! scaled integer, and deltas are compared as integers against 0.10. There is no
//! tolerance band: a delta of 0.1000000001 MB fails. The summary's reported deltas
//! are those exact decimal differences converted back to `f64` for display.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Minimum number of paired runs before shorter measurements may even be proposed.
pub const MIN_PAIRED_RUNS: usize = 20;

/// Minimum number of visible-tier pairs within the study.
pub const MIN_VISIBLE_PAIRS: usize = 3;

/// Largest allowed |short - long| memory delta per pair, in MB.
pub const MAX_MEMORY_DELTA_MB: f64 = 0.10;

/// Today's Settings idle-CPU ceiling in percent: the Settings gate fails a pane whose
/// measured `cpu_pct` exceeds 0.1 (`crates/glance-app/src/main.rs`, target5).
pub const IDLE_CPU_CEILING_PCT: f64 = 0.1;

/// The study never activates anything on its own; this stays `true` on every verdict,
/// pass or fail. Shorter measurements additionally require the user's yes and an
/// ADR 0006 amendment before either is used.
pub const REQUIRES_USER_YES_AND_ADR_0006: bool = true;

/// Which display tier a paired run was measured on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PairedTier {
    /// Hidden tier (virtual display): structural evidence, never a memory certification.
    Hidden,
    /// Visible tier (real display): the tier that certifies memory under ADR 0006.
    Visible,
}

impl PairedTier {
    /// The exact lowercase JSON/CLI label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hidden => "hidden",
            Self::Visible => "visible",
        }
    }

    /// Parse the exact lowercase label; anything else (including other cases) is refused.
    pub fn parse(label: &str) -> Option<Self> {
        match label {
            "hidden" => Some(Self::Hidden),
            "visible" => Some(Self::Visible),
            _ => None,
        }
    }
}

/// One run's memory pair: today's 14s settle readings next to the proposed 6s ones.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryPair {
    /// Settings-open footprint after 6s, MB.
    pub open_6s_mb: f64,
    /// Settings-open footprint at today's settled plateau (>= 14s), MB.
    pub open_14s_mb: f64,
    /// Settings-closed footprint after 6s, MB.
    pub close_6s_mb: f64,
    /// Settings-closed footprint at today's settle, MB.
    pub close_14s_mb: f64,
}

/// One pane's idle-CPU pair: the proposed 10s window next to today's 30s window,
/// judged against the stored per-pane ceiling.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdleCpuPair {
    /// Settings pane index: 0, 1 or 2.
    pub pane_id: u8,
    /// Idle CPU over 10s, percent.
    pub cpu_10s_pct: f64,
    /// Idle CPU over 30s (today's window), percent.
    pub cpu_30s_pct: f64,
    /// The ceiling both durations are judged against, percent.
    pub ceiling_pct: f64,
}

/// One paired run: both durations measured in the same run, on one tier.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairedRun {
    /// Unique id of this paired run within the study file.
    pub run_id: String,
    /// Display tier the run was measured on.
    pub tier: PairedTier,
    /// Commit of the build that was measured.
    pub commit: String,
    /// When the run was recorded, UTC ISO-8601 (`2026-12-10T01:02:03Z`).
    pub timestamp_utc: String,
    /// The 6s/14s memory readings.
    pub memory_pair: MemoryPair,
    /// The 10s/30s idle-CPU pairs, exactly panes 0, 1 and 2, each once.
    pub idle_cpu_pairs: Vec<IdleCpuPair>,
}

/// A refused paired record: the named reason, never a defaulted value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairedError(String);

impl PairedError {
    fn new(reason: impl Into<String>) -> Self {
        Self(reason.into())
    }

    /// The human-readable reason naming what was refused and why.
    pub fn reason(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PairedError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for PairedError {}

fn check_number(field: &str, value: f64) -> Result<(), PairedError> {
    if !value.is_finite() {
        return Err(PairedError::new(format!(
            "{field} must be finite, got {value}"
        )));
    }
    if value < 0.0 {
        return Err(PairedError::new(format!(
            "{field} must be non-negative, got {value}"
        )));
    }
    Ok(())
}

fn valid_timestamp(text: &str) -> bool {
    // Shape: YYYY-MM-DDTHH:MM:SS[.fraction](Z | +HH:MM | -HH:MM), calendar-checked.
    let bytes = text.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return false;
    }
    let digits = |start: usize, end: usize| -> Option<u32> {
        if bytes[start..end].iter().all(|byte| byte.is_ascii_digit()) {
            text[start..end].parse().ok()
        } else {
            None
        }
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        digits(0, 4),
        digits(5, 7),
        digits(8, 10),
        digits(11, 13),
        digits(14, 16),
        digits(17, 19),
    ) else {
        return false;
    };
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if leap {
                29
            } else {
                28
            }
        }
    };
    if day == 0 || day > days_in_month {
        return false;
    }
    let mut rest = &text[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        let digit_len = fraction
            .bytes()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digit_len == 0 {
            return false;
        }
        rest = &fraction[digit_len..];
    }
    if rest == "Z" {
        return true;
    }
    let sign_ok = rest.starts_with('+') || rest.starts_with('-');
    if !sign_ok || rest.len() != 6 || rest.as_bytes()[3] != b':' {
        return false;
    }
    let offset_hour: Result<u32, _> = rest[1..3].parse();
    let offset_minute: Result<u32, _> = rest[4..6].parse();
    matches!((offset_hour, offset_minute), (Ok(h), Ok(m)) if h <= 23 && m <= 59)
}

impl PairedRun {
    /// Validate one record strictly: non-empty identity fields, a real UTC timestamp,
    /// finite non-negative readings, and idle pairs for exactly panes 0, 1 and 2,
    /// each once. Unknown or missing JSON fields are refused by the deserializer
    /// (`deny_unknown_fields` plus required fields) before this runs.
    pub fn validate(&self) -> Result<(), PairedError> {
        if self.run_id.trim().is_empty() {
            return Err(PairedError::new("run_id must be non-empty"));
        }
        if self.commit.trim().is_empty() {
            return Err(PairedError::new(format!(
                "run_id={} commit must be non-empty",
                self.run_id
            )));
        }
        if !valid_timestamp(&self.timestamp_utc) {
            return Err(PairedError::new(format!(
                "run_id={} timestamp_utc must be an ISO-8601 UTC timestamp, got {:?}",
                self.run_id, self.timestamp_utc
            )));
        }
        check_number("memory_pair.open_6s_mb", self.memory_pair.open_6s_mb)?;
        check_number("memory_pair.open_14s_mb", self.memory_pair.open_14s_mb)?;
        check_number("memory_pair.close_6s_mb", self.memory_pair.close_6s_mb)?;
        check_number("memory_pair.close_14s_mb", self.memory_pair.close_14s_mb)?;
        let mut pane_ids: Vec<u8> = self
            .idle_cpu_pairs
            .iter()
            .map(|pair| pair.pane_id)
            .collect();
        pane_ids.sort_unstable();
        if pane_ids != [0, 1, 2] {
            return Err(PairedError::new(format!(
                "run_id={} idle_cpu_pairs must contain panes 0, 1 and 2 exactly once, got {pane_ids:?}",
                self.run_id
            )));
        }
        for pair in &self.idle_cpu_pairs {
            check_number(
                &format!("pane={} cpu_10s_pct", pair.pane_id),
                pair.cpu_10s_pct,
            )?;
            check_number(
                &format!("pane={} cpu_30s_pct", pair.pane_id),
                pair.cpu_30s_pct,
            )?;
            check_number(
                &format!("pane={} ceiling_pct", pair.pane_id),
                pair.ceiling_pct,
            )?;
        }
        Ok(())
    }
}

/// Validate a whole study file's records: every record valid, no duplicate run_id.
pub fn validate_paired_runs(runs: &[PairedRun]) -> Result<(), PairedError> {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for run in runs {
        run.validate()?;
        *seen.entry(run.run_id.as_str()).or_default() += 1;
    }
    for (run_id, count) in &seen {
        if *count > 1 {
            return Err(PairedError::new(format!(
                "duplicate_run_id: run_id={run_id} appears {count} times"
            )));
        }
    }
    Ok(())
}

/// Parse a paired-study JSONL document strictly: one object per line, no blank
/// lines, no unknown/missing/wrong-typed fields, finite non-negative readings,
/// valid tier, panes exactly 0/1/2, and no duplicate run_id. Any failure names
/// the line. An empty document parses to an empty study (which then keeps current).
pub fn parse_paired_jsonl(text: &str) -> Result<Vec<PairedRun>, PairedError> {
    let mut runs = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            return Err(PairedError::new(format!(
                "line {}: blank line in paired JSONL",
                index + 1
            )));
        }
        let run: PairedRun = serde_json::from_str(line)
            .map_err(|error| PairedError::new(format!("line {}: {error}", index + 1)))?;
        run.validate()
            .map_err(|error| PairedError::new(format!("line {}: {}", index + 1, error.reason())))?;
        runs.push(run);
    }
    validate_paired_runs(&runs)?;
    Ok(runs)
}

/// What the study decided. `EligibleForProposal` only means the paired evidence may
/// be put to the user; it activates nothing (ADR 0006 amendment + user yes remain).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum MethodDecision {
    /// Keep today's measurements. Every doubt lands here.
    KeepCurrent,
    /// The paired evidence agrees; shorter measurements may be proposed to the user.
    EligibleForProposal,
}

/// Summary statistics over the study, computed the same way pass or fail.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct PairedStudySummary {
    /// Total paired runs in the study.
    pub total_pairs: usize,
    /// Hidden-tier pairs.
    pub hidden_pairs: usize,
    /// Visible-tier pairs.
    pub visible_pairs: usize,
    /// Largest |open_6s - open_14s| over the study's valid runs, MB (exact decimal).
    pub max_open_delta_mb: f64,
    /// Largest |close_6s - close_14s| over the study's valid runs, MB (exact decimal).
    pub max_close_delta_mb: f64,
    /// Panes whose 10s and 30s verdicts against their ceiling disagreed.
    pub cpu_verdict_mismatches: usize,
    /// Always `true`: neither pass nor the study itself may activate shorter
    /// measurements; the user's yes and an ADR 0006 amendment remain required.
    pub requires_user_yes_and_adr_0006: bool,
}

/// The mechanical verdict plus every named reason today's method stays (if any),
/// in deterministic order: pair counts, duplicate ids, invalid runs, then per-run
/// memory and CPU failures in input order.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PairedStudyVerdict {
    /// The decision.
    pub decision: MethodDecision,
    /// Summary statistics.
    pub summary: PairedStudySummary,
    /// Named reasons; empty only when the study passes.
    pub reasons: Vec<String>,
}

/// An exact decimal: `mantissa * 10^exponent`.
struct DecimalParts {
    mantissa: i128,
    exponent: i32,
}

fn decimal_parts(value: f64) -> Option<DecimalParts> {
    if !value.is_finite() {
        return None;
    }
    // Rust's f64 Display is the shortest string that round-trips, so parsing a
    // JSON decimal into f64 and back here recovers that decimal exactly.
    let text = format!("{value}");
    let (text, scientific_exp) = match text.split_once(['e', 'E']) {
        Some((mantissa, exp)) => (mantissa, exp.parse::<i32>().ok()?),
        None => (text.as_str(), 0),
    };
    let (sign, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (-1i128, rest),
        None => (1i128, text.strip_prefix('+').unwrap_or(text)),
    };
    let (int_part, frac_part) = match unsigned.split_once('.') {
        Some((int, frac)) => (int, frac),
        None => (unsigned, ""),
    };
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let digits = format!("{int_part}{frac_part}");
    let mantissa: i128 = digits.parse().ok()?;
    Some(DecimalParts {
        mantissa: sign * mantissa,
        exponent: scientific_exp - i32::try_from(frac_part.len()).ok()?,
    })
}

fn pow10(exponent: u32) -> Option<i128> {
    let mut result: i128 = 1;
    for _ in 0..exponent {
        result = result.checked_mul(10)?;
    }
    Some(result)
}

fn scaled(parts: &DecimalParts, common_exponent: i32) -> Option<i128> {
    let shift = u32::try_from(parts.exponent - common_exponent).ok()?;
    parts.mantissa.checked_mul(pow10(shift)?)
}

/// The exact decimal |a - b| as (mantissa, exponent), or `None` when it cannot be
/// represented exactly (the caller then treats the delta as over the limit).
fn decimal_delta(a: f64, b: f64) -> Option<(i128, i32)> {
    let parts_a = decimal_parts(a)?;
    let parts_b = decimal_parts(b)?;
    let common = parts_a.exponent.min(parts_b.exponent);
    let diff = scaled(&parts_a, common)?.checked_sub(scaled(&parts_b, common)?)?;
    Some((diff.unsigned_abs().try_into().ok()?, common))
}

fn decimal_to_f64(mantissa: i128, exponent: i32) -> f64 {
    mantissa as f64 * 10f64.powi(exponent)
}

fn format_decimal(mantissa: i128, exponent: i32) -> String {
    let digits = mantissa.unsigned_abs().to_string();
    let sign = if mantissa < 0 { "-" } else { "" };
    if exponent >= 0 {
        return format!("{sign}{digits}{}", "0".repeat(exponent as usize));
    }
    let frac_len = (-exponent) as usize;
    if digits.len() > frac_len {
        let split = digits.len() - frac_len;
        format!("{sign}{}.{}", &digits[..split], &digits[split..])
    } else {
        format!("{sign}0.{}{digits}", "0".repeat(frac_len - digits.len()))
    }
}

/// Whether the exact decimal |a - b| exceeds MAX_MEMORY_DELTA_MB. Unrepresentable
/// deltas exceed: doubt keeps current, never passes.
fn delta_exceeds_limit(a: f64, b: f64) -> bool {
    let (Some(parts_a), Some(parts_b), Some(limit)) = (
        decimal_parts(a),
        decimal_parts(b),
        decimal_parts(MAX_MEMORY_DELTA_MB),
    ) else {
        return true;
    };
    let common = parts_a.exponent.min(parts_b.exponent).min(limit.exponent);
    let (Some(scaled_a), Some(scaled_b), Some(scaled_limit)) = (
        scaled(&parts_a, common),
        scaled(&parts_b, common),
        scaled(&limit, common),
    ) else {
        return true;
    };
    let Some(diff) = scaled_a.checked_sub(scaled_b) else {
        return true;
    };
    diff.unsigned_abs() > scaled_limit.unsigned_abs()
}

/// Judge a paired study mechanically. See the module docs: any doubt is
/// `KeepCurrent` with named reasons; a pass still requires the user's yes and an
/// ADR 0006 amendment (`summary.requires_user_yes_and_adr_0006` is always `true`).
pub fn evaluate_paired_study(runs: &[PairedRun]) -> PairedStudyVerdict {
    let mut reasons: Vec<String> = Vec::new();
    let visible_pairs = runs
        .iter()
        .filter(|run| run.tier == PairedTier::Visible)
        .count();
    let mut summary = PairedStudySummary {
        total_pairs: runs.len(),
        hidden_pairs: runs.len() - visible_pairs,
        visible_pairs,
        max_open_delta_mb: 0.0,
        max_close_delta_mb: 0.0,
        cpu_verdict_mismatches: 0,
        requires_user_yes_and_adr_0006: REQUIRES_USER_YES_AND_ADR_0006,
    };

    if runs.len() < MIN_PAIRED_RUNS {
        reasons.push(format!(
            "insufficient_pairs: total_pairs={} < {MIN_PAIRED_RUNS}",
            runs.len()
        ));
    }
    if visible_pairs < MIN_VISIBLE_PAIRS {
        reasons.push(format!(
            "insufficient_visible_pairs: visible_pairs={visible_pairs} < {MIN_VISIBLE_PAIRS}"
        ));
    }

    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for run in runs {
        *counts.entry(run.run_id.as_str()).or_default() += 1;
    }
    for (run_id, count) in &counts {
        if *count > 1 {
            reasons.push(format!(
                "duplicate_run_id: run_id={run_id} appears {count} times"
            ));
        }
    }

    for run in runs {
        if let Err(error) = run.validate() {
            reasons.push(format!(
                "invalid_run: run_id={} {}",
                run.run_id,
                error.reason()
            ));
            continue;
        }
        if let Some((mantissa, exponent)) =
            decimal_delta(run.memory_pair.open_6s_mb, run.memory_pair.open_14s_mb)
        {
            let delta = decimal_to_f64(mantissa, exponent);
            if delta > summary.max_open_delta_mb {
                summary.max_open_delta_mb = delta;
            }
            if delta_exceeds_limit(run.memory_pair.open_6s_mb, run.memory_pair.open_14s_mb) {
                reasons.push(format!(
                    "memory_delta_exceeded: run_id={} open delta_mb={} > 0.10",
                    run.run_id,
                    format_decimal(mantissa, exponent)
                ));
            }
        } else {
            reasons.push(format!(
                "memory_delta_exceeded: run_id={} open delta_mb=unrepresentable > 0.10",
                run.run_id
            ));
        }
        if let Some((mantissa, exponent)) =
            decimal_delta(run.memory_pair.close_6s_mb, run.memory_pair.close_14s_mb)
        {
            let delta = decimal_to_f64(mantissa, exponent);
            if delta > summary.max_close_delta_mb {
                summary.max_close_delta_mb = delta;
            }
            if delta_exceeds_limit(run.memory_pair.close_6s_mb, run.memory_pair.close_14s_mb) {
                reasons.push(format!(
                    "memory_delta_exceeded: run_id={} close delta_mb={} > 0.10",
                    run.run_id,
                    format_decimal(mantissa, exponent)
                ));
            }
        } else {
            reasons.push(format!(
                "memory_delta_exceeded: run_id={} close delta_mb=unrepresentable > 0.10",
                run.run_id
            ));
        }
        for pair in &run.idle_cpu_pairs {
            let short_passes = pair.cpu_10s_pct <= pair.ceiling_pct;
            let long_passes = pair.cpu_30s_pct <= pair.ceiling_pct;
            if short_passes != long_passes {
                summary.cpu_verdict_mismatches += 1;
                reasons.push(format!(
                    "cpu_verdict_mismatch: run_id={} pane={} cpu_10s_pct={} cpu_30s_pct={} ceiling_pct={}",
                    run.run_id, pair.pane_id, pair.cpu_10s_pct, pair.cpu_30s_pct, pair.ceiling_pct
                ));
            }
        }
    }

    let decision = if reasons.is_empty() {
        MethodDecision::EligibleForProposal
    } else {
        MethodDecision::KeepCurrent
    };
    PairedStudyVerdict {
        decision,
        summary,
        reasons,
    }
}
