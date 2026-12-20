//! Pure artifact checks. These are the away bundle's inline `python3` checks expressed as data:
//! they read only the documents the real tools wrote, and they never run a tool or certify a
//! measurement. A failure here is a finding, not a replacement for the tool run that produced
//! the document.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::stage::ArtifactCheck;
pub use crate::stage::CheckFinding;

/// One parsed `REAL_SUMMARY` line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RealSummary {
    fields: BTreeMap<String, i64>,
    present: bool,
}

impl RealSummary {
    pub fn get(&self, key: &str) -> Option<i64> {
        self.fields.get(key).copied()
    }

    pub fn present(&self) -> bool {
        self.present
    }

    pub fn runs(&self) -> Option<i64> {
        self.get("runs")
    }
}

/// Parse the first `REAL_SUMMARY` line with the given required key (the away bundle's regexes
/// differ between the current and REG-154 summaries only in which counts they read).
pub fn parse_real_summary(text: &str, required: &str) -> RealSummary {
    for line in text.lines() {
        let Some(index) = line.find("REAL_SUMMARY ") else {
            continue;
        };
        let rest = &line[index + "REAL_SUMMARY ".len()..];
        let fields = parse_fields(rest);
        if fields.contains_key(required) {
            return RealSummary {
                fields,
                present: true,
            };
        }
    }
    RealSummary::default()
}

fn parse_fields(text: &str) -> BTreeMap<String, i64> {
    text.split_whitespace()
        .filter_map(|token| {
            let (key, value) = token.split_once('=')?;
            value
                .parse::<i64>()
                .ok()
                .map(|value| (key.to_owned(), value))
        })
        .collect()
}

fn cursor_pair(text: &str, key: &str) -> Option<(f64, f64)> {
    let marker = format!("{key}=");
    let start = text.find(&marker)? + marker.len();
    let rest = &text[start..];
    let end = rest
        .find(|c: char| {
            !(c.is_ascii_digit() || c == '-' || c == '.' || c == ',' || c.is_ascii_whitespace())
        })
        .unwrap_or(rest.len());
    let pair = &rest[..end];
    let (x, y) = pair.split_once(',')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

/// Every document a check needs. The executor reads exactly these paths.
pub fn paths(check: &ArtifactCheck) -> Vec<&str> {
    match check {
        ArtifactCheck::RealCursorReport { path }
        | ArtifactCheck::Reg154Report { path }
        | ArtifactCheck::HiddenMemoryDeferred { compare: path }
        | ArtifactCheck::Contains { path, .. } => vec![path],
        ArtifactCheck::FrontRestored { start, end } => vec![start, end],
        ArtifactCheck::HiddenSettingsSummary { summary, gate_log } => vec![summary, gate_log],
        ArtifactCheck::VisibleSettingsOutcome { log, .. }
        | ArtifactCheck::SettingsVerdict { log, .. } => vec![log],
        ArtifactCheck::SettingsCompareDeferred { path } => vec![path],
    }
}

/// Evaluate one check against the documents the executor read. The map must contain one entry
/// for every path the check names; the executor reports a missing file as an executor error.
pub fn evaluate(check: &ArtifactCheck, documents: &BTreeMap<String, String>) -> Vec<CheckFinding> {
    match check {
        ArtifactCheck::RealCursorReport { path } => real_cursor(read(documents, path)),
        ArtifactCheck::Reg154Report { path } => reg154(read(documents, path)),
        ArtifactCheck::FrontRestored { start, end } => {
            front_restored(read(documents, start), read(documents, end))
        }
        ArtifactCheck::HiddenMemoryDeferred { compare } => {
            hidden_memory_deferred(read(documents, compare))
        }
        ArtifactCheck::HiddenSettingsSummary { summary, gate_log } => {
            hidden_settings(read(documents, summary), read(documents, gate_log))
        }
        ArtifactCheck::VisibleSettingsOutcome {
            log,
            open_ceiling_mb,
            closed_ceiling_mb,
        } => visible_settings(read(documents, log), open_ceiling_mb, closed_ceiling_mb),
        ArtifactCheck::SettingsVerdict {
            log,
            relative_timing,
        } => settings_verdict(read(documents, log), *relative_timing),
        ArtifactCheck::SettingsCompareDeferred { path } => {
            settings_compare_deferred(read(documents, path))
        }
        ArtifactCheck::Contains { path, needles } => contains(read(documents, path), needles),
    }
}

fn read<'a>(documents: &'a BTreeMap<String, String>, path: &str) -> &'a str {
    documents.get(path).map(String::as_str).unwrap_or("")
}

fn finding(id: &str, ok: bool, detail: impl Into<String>) -> CheckFinding {
    CheckFinding {
        id: id.to_owned(),
        ok,
        warn: false,
        detail: detail.into(),
    }
}

fn warning(id: &str, detail: impl Into<String>) -> CheckFinding {
    CheckFinding {
        id: id.to_owned(),
        ok: true,
        warn: true,
        detail: detail.into(),
    }
}

fn real_cursor(text: &str) -> Vec<CheckFinding> {
    let summary = parse_real_summary(text, "row2");
    let restored = text
        .lines()
        .find(|line| line.contains("REAL restored"))
        .unwrap_or_default();
    let restored_pair = cursor_pair(restored, "cursor");
    let now_pair = cursor_pair(restored, "cursor_now");
    let windows =
        restored.contains("user_windows_unchanged=true") && restored.contains("user_ok=true");
    let cursor_ok = match (restored_pair, now_pair) {
        (Some((rx, ry)), Some((nx, ny))) => (rx - nx).abs() <= 1.5 && (ry - ny).abs() <= 1.5,
        _ => false,
    };
    vec![
        finding(
            "real_cursor_report",
            summary.present() && restored_pair.is_some() && now_pair.is_some(),
            if summary.present() {
                "REAL_SUMMARY and the restored cursor are present"
            } else {
                "missing REAL_SUMMARY"
            },
        ),
        finding(
            "real_cursor_unchanged",
            cursor_ok,
            format!("{restored_pair:?} -> {now_pair:?}"),
        ),
        finding(
            "real_cursor_popup",
            summary.runs().is_some_and(|runs| runs > 0) && summary.get("popup") == summary.runs(),
            format!("popup={:?} runs={:?}", summary.get("popup"), summary.runs()),
        ),
        finding(
            "user_windows_unchanged",
            windows,
            if windows {
                "user_windows_unchanged=true user_ok=true"
            } else {
                "user windows changed or user_ok is not true"
            },
        ),
    ]
}

fn reg154(text: &str) -> Vec<CheckFinding> {
    let summary = parse_real_summary(text, "click");
    let runs = summary.runs();
    vec![finding(
        "reg154_runs",
        runs.unwrap_or(0) > 0,
        format!("runs={runs:?}"),
    )]
}

fn front_restored(start: &str, end: &str) -> Vec<CheckFinding> {
    let start = serde_json::from_str::<Value>(start).ok();
    let end = serde_json::from_str::<Value>(end).ok();
    let same_pid = start
        .as_ref()
        .and_then(|value| value.get("front_pid"))
        .zip(end.as_ref().and_then(|value| value.get("front_pid")))
        .map(|(left, right)| left == right && !left.is_null())
        .unwrap_or(false);
    let same_bundle = start
        .as_ref()
        .and_then(|value| value.get("front_bundle"))
        .zip(end.as_ref().and_then(|value| value.get("front_bundle")))
        .map(|(left, right)| left == right && left.as_str().is_some_and(|text| !text.is_empty()))
        .unwrap_or(false);
    vec![finding(
        "front_app_unchanged",
        same_pid && same_bundle,
        format!("pid: {same_pid} bundle: {same_bundle}"),
    )]
}

fn hidden_memory_deferred(text: &str) -> Vec<CheckFinding> {
    let value = serde_json::from_str::<Value>(text).ok();
    let memory = value.as_ref().and_then(|value| value.get("memory"));
    let tier = memory
        .and_then(|memory| memory.get("tier"))
        .and_then(Value::as_str);
    let certified = memory
        .and_then(|memory| memory.get("certified"))
        .and_then(Value::as_bool);
    vec![finding(
        "hidden_memory_deferred",
        tier == Some("deferred-to-visible") && certified == Some(false),
        format!("tier={tier:?} certified={certified:?}"),
    )]
}

fn hidden_settings(summary: &str, gate_log: &str) -> Vec<CheckFinding> {
    let value = serde_json::from_str::<Value>(summary).ok();
    // scripts/vsession-gate-classify.py:68-75 writes `structural_failures`; a summary without
    // the key is not this producer's output and never counts as an empty failure list.
    let structural = value
        .as_ref()
        .and_then(|value| value.get("structural_failures"))
        .and_then(Value::as_array)
        .map(Vec::len);
    let done = gate_log.contains("GATE done") || gate_log.contains("GATE PASS");
    vec![
        finding(
            "hidden_settings_summary",
            structural.is_some(),
            format!("structural_failures={structural:?}"),
        ),
        finding(
            "hidden_settings_structural",
            structural == Some(0),
            format!("structural_failures={structural:?}"),
        ),
        finding(
            "hidden_settings_done",
            done,
            if done { "GATE done" } else { "no GATE done" },
        ),
    ]
}

fn visible_settings(text: &str, open_ceiling: &str, closed_ceiling: &str) -> Vec<CheckFinding> {
    let pass = text.contains("GATE PASS");
    let open = anchored_value(text, "GATE memory_open_mb=");
    let closed = anchored_value(text, "GATE close10_mb=");
    let within = match (
        open.as_deref().and_then(|value| value.parse::<f64>().ok()),
        closed
            .as_deref()
            .and_then(|value| value.parse::<f64>().ok()),
        open_ceiling.parse::<f64>().ok(),
        closed_ceiling.parse::<f64>().ok(),
    ) {
        (Some(open), Some(closed), Some(open_ceiling), Some(closed_ceiling)) => {
            open <= open_ceiling && closed <= closed_ceiling
        }
        _ => false,
    };
    let detail = if pass {
        format!("GATE PASS; open={open:?} closed={closed:?}")
    } else if within {
        format!(
            "memory PASS (open={open:?} closed={closed:?} <= {open_ceiling}/{closed_ceiling}); \
             timing inconclusive, as today's bundle continues"
        )
    } else {
        format!(
            "timing failed and memory is outside the committed ceilings \
             (open={open:?} closed={closed:?} > {open_ceiling}/{closed_ceiling})"
        )
    };
    if !pass && within {
        vec![warning("visible_settings_outcome", detail)]
    } else {
        vec![finding("visible_settings_outcome", pass || within, detail)]
    }
}

/// The two v1.3.4 Settings failures the lead's morning script tolerates. They are printed as
/// known, not as warnings: they do not block a certification.
pub const KNOWN_SETTINGS_FAILURES: &[&str] = &["target5 pane=", "target7 cycle="];

pub fn is_known_settings_failure(text: &str) -> bool {
    KNOWN_SETTINGS_FAILURES
        .iter()
        .any(|known| text.starts_with(known))
}

/// A Settings failure a Stage Host judges relatively (ADR 0014 and its amendment): timings,
/// main-thread blocks, the absolute open/after footprint, and close-cycle footprint growth (the
/// paired A/B measures `close_growth_mb`). Retained controllers/workers, graphics memory,
/// structural, count and invariant failures are not.
pub fn is_stage_relative_failure(text: &str) -> bool {
    let close_growth = text.starts_with("target7 ")
        && (text.contains("three_cycle_growth=")
            || (text.contains("cycle=") && text.contains("closed_mb=")));
    if close_growth {
        return true;
    }
    let timing = text.split_whitespace().any(|field| {
        let key = field.split('=').next().unwrap_or_default();
        key == "us" || key.ends_with("_ms") || key == "visible_ms" || key == "commit_ms"
    });
    let absolute_memory = text.starts_with("target7 ")
        && text
            .split_whitespace()
            .any(|field| matches!(field.split('=').next(), Some("open_mb" | "after_mb")));
    timing || absolute_memory
}

fn settings_verdict(text: &str, relative_timing: bool) -> Vec<CheckFinding> {
    let done = text
        .lines()
        .any(|line| line.trim_start().starts_with("GATE done"));
    let mut findings = vec![finding(
        "settings_done",
        done,
        if done {
            "GATE done"
        } else {
            "missing GATE done"
        },
    )];
    for line in text.lines() {
        let Some(fail) = line.trim_start().strip_prefix("GATE fail=") else {
            continue;
        };
        if is_known_settings_failure(fail) {
            findings.push(finding(
                &format!("settings_known_{}", fail.replace([' ', '='], "_")),
                true,
                format!("known from v1.3.4, not blocking: fail={fail}"),
            ));
        } else if relative_timing && is_stage_relative_failure(fail) {
            findings.push(finding(
                &format!("settings_relative_{}", fail.replace([' ', '='], "_")),
                true,
                format!(
                    "Stage Host: timing/absolute memory is evidence; away.settings.ab judges it \
                     against the baseline (ADR 0014): fail={fail}"
                ),
            ));
        } else {
            findings.push(finding(
                &format!("settings_unknown_{}", fail.replace([' ', '='], "_")),
                false,
                format!("unexpected Settings failure: fail={fail}"),
            ));
        }
    }
    findings
}

fn settings_compare_deferred(text: &str) -> Vec<CheckFinding> {
    let value = serde_json::from_str::<Value>(text).ok();
    let memory = value.as_ref().and_then(|value| value.get("memory"));
    let tier = memory
        .and_then(|memory| memory.get("tier"))
        .and_then(Value::as_str);
    let certified = memory
        .and_then(|memory| memory.get("certified"))
        .and_then(Value::as_bool);
    vec![finding(
        "settings_compare_memory_deferred",
        tier == Some("deferred-to-visible") && certified == Some(false),
        format!("tier={tier:?} certified={certified:?}"),
    )]
}

fn anchored_value(text: &str, marker: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.strip_prefix(marker))
        .map(|rest| {
            rest.chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect::<String>()
        })
        .filter(|value: &String| !value.is_empty())
}

fn contains(text: &str, needles: &[String]) -> Vec<CheckFinding> {
    needles
        .iter()
        .map(|needle| {
            finding(
                &format!("contains.{}", needle.replace(['=', ' '], "_")),
                text.contains(needle),
                format!("{needle:?}"),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_stage_host_treats_timing_and_absolute_memory_as_evidence_but_not_structure() {
        use super::is_stage_relative_failure as rel;
        assert!(rel("target3 stage=pane_raster us=10480 ceiling=8000"));
        assert!(rel("target2 tab=1 commit_ms=12 ceiling=10"));
        assert!(rel("target2 preview visible_ms=21 gaps=1 ceilings=18/3"));
        assert!(rel("target3 tab=0 main_block_ms=1 hard-ceiling=0"));
        assert!(rel("target7 open_mb=34.00 ceiling=33.00"));
        assert!(rel("target7 cycle=2 closed_mb=28.99 first_close=26.09"));
        assert!(rel(
            "target7 three_cycle_growth=2.78 first_close=26.09 last=28.88"
        ));
        assert!(!rel("target7 controllers_after_close=1"));
        assert!(!rel("target7 telemetry_workers_after_close=1"));
        assert!(!rel("target7 graphics tag=close2s mb=54.90 ceiling=0.00"));
        assert!(!rel("target4 moves=1"));
        assert!(!rel("target8 layout=open clipped_row"));
        assert!(!rel("target3 order_front_stage_missing"));
        let log = "GATE fail=target3 stage=pane_raster us=10480 ceiling=8000\nGATE fail=target4 moves=1\nGATE done\n";
        let stage = super::settings_verdict(log, true);
        assert!(
            stage
                .iter()
                .any(|f| f.id.starts_with("settings_relative_") && f.ok)
        );
        assert!(
            stage
                .iter()
                .any(|f| f.id.starts_with("settings_unknown_target4") && !f.ok)
        );
        let console = super::settings_verdict(log, false);
        assert!(
            console
                .iter()
                .any(|f| f.id.starts_with("settings_unknown_target3") && !f.ok)
        );
    }

    use super::*;

    #[test]
    fn known_settings_failures_are_printed_as_known_and_do_not_block() {
        let check = ArtifactCheck::SettingsVerdict {
            log: "settings.log".to_owned(),
            relative_timing: false,
        };
        let mut documents = BTreeMap::new();
        documents.insert(
            "settings.log".to_owned(),
            "GATE done\nGATE fail=target5 pane=idle\nGATE fail=target7 cycle=growth\n".to_owned(),
        );
        let findings = evaluate(&check, &documents);
        assert!(findings.iter().all(|finding| finding.ok), "{findings:?}");
        assert!(
            findings
                .iter()
                .any(|finding| finding.detail.contains("known from v1.3.4")),
            "{findings:?}"
        );
        assert!(findings.iter().all(|finding| !finding.warn), "{findings:?}");
    }

    #[test]
    fn an_unknown_settings_failure_or_a_missing_done_stops_the_run() {
        let check = ArtifactCheck::SettingsVerdict {
            log: "settings.log".to_owned(),
            relative_timing: false,
        };
        let mut documents = BTreeMap::new();
        documents.insert(
            "settings.log".to_owned(),
            "GATE fail=latency tab=slow\n".to_owned(),
        );
        let findings = evaluate(&check, &documents);
        assert!(findings.iter().any(|finding| !finding.ok), "{findings:?}");
        assert!(
            findings
                .iter()
                .any(|finding| finding.id == "settings_done" && !finding.ok)
        );
        assert!(
            findings
                .iter()
                .any(|finding| finding.detail.contains("unexpected Settings failure"))
        );
    }

    #[test]
    fn a_summary_line_is_parsed_by_required_key() {
        let text = "REAL_SUMMARY runs=10 key=10 click=10 row2=10 row0=10 popup=10 tab=10 esc=10 gear=10 menu=10\n\
                    REAL_SUMMARY runs=6 click=6 switch=6\n";
        let current = parse_real_summary(text, "row2");
        assert_eq!(current.runs(), Some(10));
        assert_eq!(current.get("tab"), Some(10));
        let reg = parse_real_summary(text, "click");
        assert_eq!(reg.runs(), Some(10), "the first matching line wins");
        let reg_only = parse_real_summary("REAL_SUMMARY runs=6 click=6 switch=6", "switch");
        assert_eq!(reg_only.runs(), Some(6));
        let prefixed = parse_real_summary("log prefix REAL_SUMMARY runs=3 row2=3", "row2");
        assert_eq!(prefixed.runs(), Some(3));
    }
}
