//! Shipped-app boundary guard (#123/#124).
//!
//! The shipped `glance-app` source must carry no scene fixtures, no headless/soak/probe/
//! live-e2e drivers and no behavioural `GLANCE_*` environment reads. Harness code lives in
//! `crates/glance-harness`, which links this library through the public `host` builder hooks.
//! The frozen `src/main.rs` comment anchors (for `glance-core` regression guards) are
//! comments, so comments are stripped before scanning code.

use std::fs;
use std::path::PathBuf;

fn source_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")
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
                // A lifetime (`'static`) is not a char literal; only enter char mode when the
                // next char is not an identifier or another quote.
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

fn shipped_code() -> Vec<(String, String)> {
    let mut files = Vec::new();
    let entries = fs::read_dir(source_dir()).expect("read glance-app/src");
    for entry in entries {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_owned();
        let raw = fs::read_to_string(&path).expect("read source file");
        files.push((name, strip_comments(&raw)));
    }
    files.sort();
    assert!(!files.is_empty(), "src directory has Rust sources");
    files
}

#[test]
fn shipped_app_code_contains_no_scene_fixtures() {
    let fixture_symbols = [
        "notch_app_spec",
        "scene_week_bounds",
        "SCENE_DAY_START_UTC",
        "SCENE_WEEK_START_UTC",
        "SCENE_NOW_UTC",
        "sample_calendar_scene_snapshot",
        "sample_busy_calendar_scene_snapshot",
        "sample_truncated_calendar_scene_snapshot",
        "sample_empty_calendar_scene_snapshot",
        "sample_shelf_photo_thumbnail",
        "sample_shelf_pdf_thumbnail",
        "sample_populated_shelf_scene",
        "sample_horizon_artwork",
        "sample_amber_artwork",
        "sample_soak_artwork",
        "sample_soak_shelf_scene",
        "sample_playing_track",
        "sample_paused_track",
        "sample_system_track",
        "sample_unknown_system_track",
        "sample_calendar_scene_for_week",
        "scene_table",
    ];
    for (file, code) in shipped_code() {
        for symbol in fixture_symbols {
            assert!(
                !code.contains(symbol),
                "shipped glance-app/src/{file} must not carry scene fixture symbol `{symbol}`"
            );
        }
    }
}

#[test]
fn shipped_app_code_contains_no_headless_soak_probe_or_live_e2e_runners() {
    let runner_symbols = [
        "mod live_e2e",
        "live_e2e::",
        "live_e2e::maybe_spawn",
        "harness_active",
        "harness_name",
        "enforce_harness_data_isolation",
        "pacing_probe_enabled",
        "spawn_release_gate",
        "spawn_soak",
        "spawn_pacing_probe",
        "spawn_wake_autopilot",
        "spawn_dormant_probe",
        "spawn_compact_live_probe",
        "spawn_compact_time_probe",
        "spawn_media_time_probe",
        "spawn_startup_peak_sampler",
        "spawn_gate_settings_harness",
        "spawn_close_memory_harness",
        "spawn_shell_probe",
        "spawn_focus_ab_harness",
        "spawn_real_input",
        "spawn_settings_qa",
        "spawn_settings_soak",
        "spawn_cold_open",
        "spawn_open_settings",
        "release_gate",
        "settings_soak",
        "settings_qa",
        "GateFocusProbe",
        "StagePeakSampler",
        "gate_peer_bundle",
        "gate_heap_bytes",
        "GLANCE_SETTINGS_QA",
        "GLANCE_SOAK",
        "GLANCE_RELEASE_GATE",
        "GLANCE_GATE_MODE",
        "GLANCE_BACKGROUND",
        "GLANCE_LIVE_E2E",
        "GLANCE_PACING_PROBE",
        "GLANCE_COMPACT_LIVE_PROBE",
        "GLANCE_COMPACT_TIME_PROBE",
        "GLANCE_MEDIA_TIME_PROBE",
        "GLANCE_DORMANT_PROBE",
        "GLANCE_WAKE_AUTOPILOT",
        "GLANCE_GATE_PEER_BUNDLE",
        "GLANCE_COLD_ACTIVE",
        "GLANCE_VHIDDEN",
        "GLANCE_SETTINGS_SOAK",
        "GLANCE_SETTINGS_MEASURE",
        "GLANCE_SETTINGS_SHELL",
        "GLANCE_SETTINGS_ABOVE_DISCORD",
        "GLANCE_FOCUS_PROBE",
        "GLANCE_GATE_OUT",
        "GLANCE_GATE_HOLD_MS",
        "GLANCE_GATE_OPEN_MB",
        "GLANCE_GATE_CLOSE_MB",
        "GLANCE_GATE_FAST",
        "GLANCE_GATE_HIDDEN",
        "GLANCE_GATE_SWITCH",
        "GLANCE_GATE_PANE_SAMPLE",
        "GLANCE_SETTINGS_SOAK",
        "GLANCE_SETTINGS_CAPTURE_ONCE",
        "GLANCE_WAKE_AUTOPILOT_WARM",
        "GLANCE_DEEP_DORMANT_MS",
        "GLANCE_HOVER_DELAY_MS",
    ];
    for (file, code) in shipped_code() {
        for symbol in runner_symbols {
            assert!(
                !code.contains(symbol),
                "shipped glance-app/src/{file} must not carry harness runner/env symbol `{symbol}`"
            );
        }
    }
}

#[test]
fn shipped_app_code_contains_no_behavioural_glance_env_reads() {
    // The only diagnostic/isolation switches permitted in shipped product source (ADR 0009).
    // GLANCE_DATA_DIR is read by glance-core's data-root guard, not literally here.
    let allowed = [
        "GLANCE_DATA_DIR",
        "GLANCE_LOG",
        "GLANCE_DIAG_JSON",
        "GLANCE_DIAG_REVEAL_PRIVATE",
    ];
    for (file, code) in shipped_code() {
        let mut remaining = code.as_str();
        while let Some(index) = remaining.find("GLANCE_") {
            let tail = &remaining[index..];
            let name: String = tail
                .chars()
                .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
                .collect();
            assert!(
                allowed.contains(&name.as_str()),
                "shipped glance-app/src/{file} reads behavioural env var `{name}`"
            );
            remaining = &tail[name.len()..];
        }
        for call in ["env::var(", "env::var_os(", "env::args()"] {
            if let Some(position) = code.find(call) {
                let context = &code[position..code.len().min(position + 160)];
                if call != "env::args()" && context.contains("GLANCE_") {
                    let has_allowed = allowed.iter().any(|name| context.contains(name));
                    assert!(
                        has_allowed,
                        "shipped glance-app/src/{file} has a non-diagnostic env read: {context}"
                    );
                }
            }
        }
    }
}

#[test]
fn shipped_main_entry_remains_thin_and_has_no_harness_entrypoints() {
    let main = fs::read_to_string(source_dir().join("main.rs")).expect("read main.rs");
    let code = strip_comments(&main);
    assert!(
        code.contains("glance_app::run()"),
        "main must call glance_app::run()"
    );
    assert!(
        code.lines().filter(|line| !line.trim().is_empty()).count() <= 12,
        "main.rs must stay a thin entry point"
    );
    for forbidden in [
        "--glance-harness",
        "--scene",
        "--harness-socket",
        "mod live_e2e",
    ] {
        assert!(
            !code.contains(forbidden),
            "shipped main.rs must not dispatch harness mode {forbidden}"
        );
    }
}
