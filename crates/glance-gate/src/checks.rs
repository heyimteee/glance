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
        ArtifactCheck::StepComparison {
            hidden_chain,
            real_current,
            fidelity,
        } => vec![hidden_chain, real_current, fidelity],
        ArtifactCheck::FrontRestored { start, end } => vec![start, end],
        ArtifactCheck::HiddenSettingsSummary { summary, gate_log } => vec![summary, gate_log],
        ArtifactCheck::VisibleSettingsOutcome { log, .. } => vec![log],
    }
}

/// Evaluate one check against the documents the executor read. The map must contain one entry
/// for every path the check names; the executor reports a missing file as an executor error.
pub fn evaluate(check: &ArtifactCheck, documents: &BTreeMap<String, String>) -> Vec<CheckFinding> {
    match check {
        ArtifactCheck::RealCursorReport { path } => real_cursor(read(documents, path)),
        ArtifactCheck::Reg154Report { path } => reg154(read(documents, path)),
        ArtifactCheck::StepComparison {
            hidden_chain,
            real_current,
            ..
        } => comparison(read(documents, hidden_chain), read(documents, real_current)),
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

fn comparison(hidden_text: &str, real_text: &str) -> Vec<CheckFinding> {
    let checks = hidden_checks(hidden_text);
    let summary = parse_real_summary(real_text, "row2");
    let runs = summary.get("runs");
    let rows = [
        (
            "compare.hover_gear",
            "hover\u{2192}gear",
            "gear_opens_settings",
            "gear",
        ),
        (
            "compare.menu_settings",
            "menu\u{2192}Settings",
            "menu_opens_settings",
            "menu",
        ),
        ("compare.tab", "Tab", "tab_moves_focus", "tab"),
        ("compare.esc", "Esc", "esc_closes_settings", "esc"),
        (
            "compare.sidebar_hover",
            "sidebar hover",
            "sidebar_hover_changes",
            "row2",
        ),
    ];
    rows.iter()
        .map(|(id, name, hidden_id, count_key)| {
            let hidden = checks.get(*hidden_id).copied().unwrap_or(false);
            let count = summary.get(count_key);
            let ok = hidden && count.is_some() && count == runs && runs.unwrap_or(0) > 0;
            finding(
                id,
                ok,
                format!("{name}: hidden={hidden} real={count:?}/{runs:?}"),
            )
        })
        .collect()
}

fn hidden_checks(text: &str) -> BTreeMap<String, bool> {
    let at = text.find("\n{\n").or_else(|| text.find('{'));
    let Some(at) = at else {
        return BTreeMap::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text[at..]) else {
        return BTreeMap::new();
    };
    let mut checks = BTreeMap::new();
    if let Some(scenarios) = value.get("scenarios").and_then(Value::as_array) {
        for scenario in scenarios {
            if let Some(items) = scenario.get("checks").and_then(Value::as_array) {
                for check in items {
                    if let (Some(id), Some(ok)) = (
                        check.get("id").and_then(Value::as_str),
                        check.get("ok").and_then(Value::as_bool),
                    ) {
                        checks.insert(id.to_owned(), ok);
                    }
                }
            }
        }
    }
    checks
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
    use super::*;

    #[test]
    fn a_summary_line_is_parsed_by_required_key() {
        let text = "REAL_SUMMARY runs=10 key=10 click=10 row2=10 row0=10 tab=10 esc=10 gear=10 menu=10\n\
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
