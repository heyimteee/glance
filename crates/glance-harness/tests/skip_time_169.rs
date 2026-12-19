//! Issue #169 acceptance checks: portable ManualClock scenarios run through the compiled
//! harness binary, and none of that harness code leaks into the shipped app sources.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;

const SCENARIOS: [&str; 3] = ["hour-long-track", "midnight-rollover", "dormant-delay"];

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_glance-harness"))
}

#[test]
fn all_three_clock_scenarios_pass_headless_under_two_seconds() {
    let started = Instant::now();
    let output = binary()
        .arg("--glance-harness=clock-scenarios")
        .output()
        .expect("run glance-harness clock-scenarios");
    let elapsed = started.elapsed();
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "all three clock scenarios took {elapsed:?}, expected < 2s"
    );
    let json: Value = serde_json::from_slice(&output.stdout).expect("clock-scenarios JSON");
    assert_eq!(json["ok"], true, "{json}");
    let kept = json["wall_clock_kept"]
        .as_array()
        .expect("wall_clock_kept array");
    assert!(!kept.is_empty(), "wall_clock_kept must be non-empty");
    let scenarios = json["scenarios"].as_array().expect("scenarios array");
    assert_eq!(scenarios.len(), SCENARIOS.len(), "{json}");
    for name in SCENARIOS {
        let scenario = scenarios
            .iter()
            .find(|scenario| scenario["name"] == name)
            .unwrap_or_else(|| panic!("missing scenario {name}: {json}"));
        assert_eq!(scenario["ok"], true, "{name}: {scenario}");
        assert!(
            scenario["detail"].is_object(),
            "{name} detail missing: {scenario}"
        );
    }
}

#[test]
fn a_single_clock_scenario_runs_alone() {
    let output = binary()
        .args([
            "--glance-harness=clock-scenarios",
            "--clock-scenario",
            "midnight-rollover",
        ])
        .output()
        .expect("run glance-harness clock-scenario midnight-rollover");
    assert!(
        output.status.success(),
        "exit {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let json: Value = serde_json::from_slice(&output.stdout).expect("clock-scenario JSON");
    assert_eq!(json["ok"], true, "{json}");
    let scenarios = json["scenarios"].as_array().expect("scenarios array");
    assert_eq!(scenarios.len(), 1, "{json}");
    assert_eq!(scenarios[0]["name"], "midnight-rollover");
    assert_eq!(scenarios[0]["ok"], true);
    assert!(
        json["wall_clock_kept"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
    );
}

#[test]
fn list_clock_scenarios_prints_the_three_names() {
    let output = binary()
        .arg("--list-clock-scenarios")
        .output()
        .expect("run glance-harness --list-clock-scenarios");
    assert!(
        output.status.success(),
        "exit {:?}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines, SCENARIOS, "stdout: {stdout:?}");
}

fn collect_rs_files(dir: &Path, files: &mut Vec<PathBuf>) {
    let entries =
        fs::read_dir(dir).unwrap_or_else(|error| panic!("read {}: {error}", dir.display()));
    for entry in entries {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, files);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            files.push(path);
        }
    }
}

/// Strips `//` and (nested) `/* */` comments while preserving string and char literals.
fn strip_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    let mut in_line = false;
    let mut block_depth = 0usize;
    let mut in_string = false;
    let mut in_char = false;
    let mut escaped = false;

    while let Some(ch) = chars.next() {
        let next = chars.peek().copied();
        if in_line {
            if ch == '\n' {
                in_line = false;
                out.push(ch);
            }
            continue;
        }
        if block_depth > 0 {
            if ch == '/' && next == Some('*') {
                chars.next();
                block_depth += 1;
            } else if ch == '*' && next == Some('/') {
                chars.next();
                block_depth -= 1;
            }
            if ch == '\n' && block_depth == 0 {
                out.push('\n');
            }
            continue;
        }
        if in_string || in_char {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if in_string && ch == '"' {
                in_string = false;
            } else if in_char && ch == '\'' {
                in_char = false;
            }
            continue;
        }
        match ch {
            '/' if next == Some('/') => {
                chars.next();
                in_line = true;
            }
            '/' if next == Some('*') => {
                chars.next();
                block_depth = 1;
            }
            '"' => {
                in_string = true;
                out.push(ch);
            }
            '\'' => {
                let after = chars.peek().copied();
                if after.is_some_and(|c| c != '\\' && c != '\'' && !c.is_alphanumeric()) {
                    in_char = true;
                }
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

#[test]
fn shipped_app_sources_have_no_manual_clock_or_clock_scenario_references() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../glance-app/src");
    let mut files = Vec::new();
    collect_rs_files(&dir, &mut files);
    files.sort();
    assert!(!files.is_empty(), "glance-app/src has Rust sources");
    for path in files {
        let source = fs::read_to_string(&path).expect("read glance-app source");
        let code = strip_comments(&source);
        for needle in ["ManualClock", "clock_scenarios", "--clock-scenario"] {
            assert!(
                !code.contains(needle),
                "shipped app source {} contains {needle} outside comments",
                path.display()
            );
        }
    }
}
