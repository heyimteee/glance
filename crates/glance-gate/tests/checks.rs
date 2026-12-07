//! Pure artifact checks copied from the away bundle's inline blocks. They read only the
//! documents the real tools wrote; no process, no log scraping beyond the tool's own summary.

use std::collections::BTreeMap;
use std::path::PathBuf;

use glance_gate::checks::evaluate;
use glance_gate::stage::ArtifactCheck;

fn contents(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
        .collect()
}

/// The `REAL_SUMMARY` line from `scripts/real_input_gate.swift` on renewal/integration
/// (scripts/real_input_gate.swift:1581 there): runs=, keeps= and takes= replaced key=.
fn real(restored: &str, windows: bool, ok: bool) -> String {
    format!(
        "noise\nREAL_SUMMARY runs=10 keeps=10 takes=10 click=10 row2=10 row0=10 tab=10 esc=10 gear=10 menu=10\n\
         REAL restored cursor=10.0,20.0 cursor_now={restored} user_windows_unchanged={windows} user_ok={ok}\nfront=com.test.front\n"
    )
}

/// Today's form (scripts/real_input_gate.swift:1540 in this checkout), still printed until
/// renewal/integration is merged.
fn real_today(restored: &str, windows: bool, ok: bool) -> String {
    format!(
        "noise\nREAL_SUMMARY runs=10 key=10 click=10 row2=10 row0=10 tab=10 esc=10 gear=10 menu=10\n\
         REAL restored cursor=10.0,20.0 cursor_now={restored} user_windows_unchanged={windows} user_ok={ok}\nfront=com.test.front\n"
    )
}

/// The scenario tool's document: tools/vsession/scenario/Sources/main.swift:107-111 writes
/// `{"scenarios": [{"checks": [{"id", "ok", ...}]}], ...}` via JSONSerialization.
fn hidden_chain(checks: &[(&str, bool)]) -> String {
    let scenarios: Vec<serde_json::Value> = checks
        .iter()
        .map(|(id, ok)| {
            serde_json::json!({
                "scenarios": [],
                "checks": [{"id": id, "ok": ok}],
            })
        })
        .collect();
    let merged = serde_json::json!({
        "scenarios": [{
            "checks": checks.iter().map(|(id, ok)| serde_json::json!({"id": id, "ok": ok})).collect::<Vec<_>>()
        }],
        "unused": scenarios.len(),
    });
    format!(
        "log line\n\n{}\n",
        serde_json::to_string_pretty(&merged).expect("fixture JSON")
    )
}

#[test]
fn the_real_cursor_check_accepts_the_recorded_restore_and_windows() {
    let checks = evaluate(
        &ArtifactCheck::RealCursorReport {
            path: "real-current.txt".to_owned(),
        },
        &contents(&[("real-current.txt", &real("10.4,20.4", true, true))]),
    );
    assert!(checks.iter().all(|check| check.ok), "{checks:?}");
    assert!(
        checks
            .iter()
            .any(|check| check.id == "real_cursor_unchanged")
    );
    assert!(
        checks
            .iter()
            .any(|check| check.id == "user_windows_unchanged")
    );
}

#[test]
fn a_cursor_more_than_one_pixel_away_or_a_changed_user_window_fails() {
    for (restored, windows, ok) in [
        ("12.5,20.0", true, true),
        ("10.0,20.0", false, true),
        ("10.0,20.0", true, false),
    ] {
        let checks = evaluate(
            &ArtifactCheck::RealCursorReport {
                path: "real-current.txt".to_owned(),
            },
            &contents(&[("real-current.txt", &real(restored, windows, ok))]),
        );
        assert!(
            checks.iter().any(|check| !check.ok),
            "{restored} {windows} {ok}: {checks:?}"
        );
    }
}

#[test]
fn a_missing_real_cursor_summary_is_a_harness_failure_not_a_pass() {
    let checks = evaluate(
        &ArtifactCheck::RealCursorReport {
            path: "real-current.txt".to_owned(),
        },
        &contents(&[("real-current.txt", "ABORT: no summary")]),
    );
    assert!(checks.iter().any(|check| !check.ok));
    assert!(checks.iter().any(|check| check.id == "real_cursor_report"));
}

#[test]
fn the_reg154_check_requires_at_least_one_observed_run() {
    let pass = evaluate(
        &ArtifactCheck::Reg154Report {
            path: "real-reg154.txt".to_owned(),
        },
        &contents(&[(
            "real-reg154.txt",
            "REAL_SUMMARY runs=6 click=6 switch=6\nREG154_APP path=/old bundle=com.test\n",
        )]),
    );
    assert!(pass.iter().all(|check| check.ok), "{pass:?}");

    let fail = evaluate(
        &ArtifactCheck::Reg154Report {
            path: "real-reg154.txt".to_owned(),
        },
        &contents(&[("real-reg154.txt", "REAL_SUMMARY runs=0 click=0 switch=0")]),
    );
    assert!(fail.iter().any(|check| !check.ok));
}

#[test]
fn the_step_comparison_matches_the_bundle_rows() {
    let hidden = hidden_chain(&[
        ("gear_opens_settings", true),
        ("menu_opens_settings", true),
        ("tab_moves_focus", true),
        ("esc_closes_settings", true),
        ("sidebar_hover_changes", true),
    ]);
    let checks = evaluate(
        &ArtifactCheck::StepComparison {
            hidden_chain: "hidden-chain.json".to_owned(),
            real_current: "real-current.txt".to_owned(),
            fidelity: "fidelity.txt".to_owned(),
        },
        &contents(&[
            ("hidden-chain.json", &hidden),
            ("real-current.txt", &real("10.0,20.0", true, true)),
            ("fidelity.txt", "TIMING first_frame_ms=10\n"),
        ]),
    );
    assert!(checks.iter().all(|check| check.ok), "{checks:?}");
    assert_eq!(checks.len(), 5, "one check per compared step");
}

#[test]
fn a_hidden_check_that_is_false_or_a_count_short_of_the_runs_fails_the_comparison() {
    let hidden = hidden_chain(&[
        ("gear_opens_settings", true),
        ("menu_opens_settings", true),
        ("tab_moves_focus", false),
        ("esc_closes_settings", true),
        ("sidebar_hover_changes", true),
    ]);
    let checks = evaluate(
        &ArtifactCheck::StepComparison {
            hidden_chain: "hidden-chain.json".to_owned(),
            real_current: "real-current.txt".to_owned(),
            fidelity: "fidelity.txt".to_owned(),
        },
        &contents(&[
            ("hidden-chain.json", &hidden),
            ("real-current.txt", &real("10.0,20.0", true, true)),
            ("fidelity.txt", ""),
        ]),
    );
    assert!(checks.iter().any(|check| !check.ok));

    let short = evaluate(
        &ArtifactCheck::StepComparison {
            hidden_chain: "hidden-chain.json".to_owned(),
            real_current: "real-current.txt".to_owned(),
            fidelity: "fidelity.txt".to_owned(),
        },
        &contents(&[
            (
                "hidden-chain.json",
                &hidden_chain(&[
                    ("gear_opens_settings", true),
                    ("menu_opens_settings", true),
                    ("tab_moves_focus", true),
                    ("esc_closes_settings", true),
                    ("sidebar_hover_changes", true),
                ]),
            ),
            (
                "real-current.txt",
                "REAL_SUMMARY runs=10 key=10 click=10 row2=10 row0=10 tab=10 esc=10 gear=9 menu=10\n",
            ),
            ("fidelity.txt", ""),
        ]),
    );
    assert!(short.iter().any(|check| !check.ok));
}

/// tools/vsession/ctl/Sources/VSObserve.swift:88-89 writes the focus document as
/// `{"front_pid": N, "front_bundle": "..."}`.
#[test]
fn the_front_app_check_compares_the_recorded_baseline_exactly() {
    let pass = evaluate(
        &ArtifactCheck::FrontRestored {
            start: "focus-start.json".to_owned(),
            end: "focus-end.json".to_owned(),
        },
        &contents(&[
            (
                "focus-start.json",
                r#"{"front_pid":7,"front_bundle":"com.test.front"}"#,
            ),
            (
                "focus-end.json",
                r#"{"front_pid":7,"front_bundle":"com.test.front"}"#,
            ),
        ]),
    );
    assert!(pass.iter().all(|check| check.ok), "{pass:?}");

    let fail = evaluate(
        &ArtifactCheck::FrontRestored {
            start: "focus-start.json".to_owned(),
            end: "focus-end.json".to_owned(),
        },
        &contents(&[
            (
                "focus-start.json",
                r#"{"front_pid":7,"front_bundle":"com.test.front"}"#,
            ),
            (
                "focus-end.json",
                r#"{"front_pid":8,"front_bundle":"com.other.app"}"#,
            ),
        ]),
    );
    assert!(fail.iter().any(|check| !check.ok));
}

/// scripts/vsession-settings-compare.py's memory_tier (vsession_memory_tier.py:84-85) always
/// writes tier deferred-to-visible with certified false.
#[test]
fn hidden_memory_must_stay_deferred_to_visible() {
    let pass = evaluate(
        &ArtifactCheck::HiddenMemoryDeferred {
            compare: "settings-compare.json".to_owned(),
        },
        &contents(&[(
            "settings-compare.json",
            r#"{"memory":{"tier":"deferred-to-visible","certified":false}}"#,
        )]),
    );
    assert!(pass.iter().all(|check| check.ok), "{pass:?}");

    for text in [
        r#"{"memory":{"tier":"visible","certified":false}}"#,
        r#"{"memory":{"tier":"deferred-to-visible","certified":true}}"#,
        r#"{"memory":{}}"#,
    ] {
        let fail = evaluate(
            &ArtifactCheck::HiddenMemoryDeferred {
                compare: "settings-compare.json".to_owned(),
            },
            &contents(&[("settings-compare.json", text)]),
        );
        assert!(fail.iter().any(|check| !check.ok), "{text}");
    }
}

#[test]
fn a_hidden_settings_structural_failure_is_not_swallowed_by_the_timing_warning() {
    // The summary is produced by scripts/vsession-gate-classify.py, not by this test: lines
    // 68-75 of that script write `structural_failures` (and `timing_failures`), never
    // `structural`. Build the fixture by running the real producer with a stub gate log and a
    // stub load log. A passing summary must pass, and a target4 failure must fail.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (gate, wanted) in [
        ("GATE done\n", true),
        ("GATE done\nGATE fail=target4 missing row\n", false),
    ] {
        let temp = std::env::temp_dir().join(format!(
            "glance-gate-classify-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&temp).expect("temp");
        let gate_path = temp.join("gate.log");
        let load_path = temp.join("load.log");
        let summary_path = temp.join("summary.json");
        std::fs::write(&gate_path, gate).expect("gate");
        std::fs::write(&load_path, "GATE_LOAD_SUMMARY samples=10 busy_samples=0\n").expect("load");
        let status = std::process::Command::new("python3")
            .arg(root.join("scripts/vsession-gate-classify.py"))
            .arg("--gate")
            .arg(&gate_path)
            .arg("--load")
            .arg(&load_path)
            .arg("--out")
            .arg(&summary_path)
            .output()
            .expect("run the real classifier");
        let summary = std::fs::read_to_string(&summary_path).expect("classifier wrote summary");
        assert!(
            summary.contains("\"structural_failures\""),
            "the producer's key changed: {summary}"
        );
        let checks = evaluate(
            &ArtifactCheck::HiddenSettingsSummary {
                summary: "summary.json".to_owned(),
                gate_log: "gate.log".to_owned(),
            },
            &contents(&[("summary.json", &summary), ("gate.log", gate)]),
        );
        assert_eq!(
            checks.iter().all(|check| check.ok),
            wanted,
            "producer exit {:?}: {gate:?} -> {summary} {checks:?}",
            status.status.code()
        );
        drop(std::fs::remove_dir_all(&temp));
    }
}

#[test]
fn a_hidden_settings_structural_field_from_an_invented_fixture_is_not_read() {
    // A fixture that invents `structural` must never be read as the producer's answer.
    let checks = evaluate(
        &ArtifactCheck::HiddenSettingsSummary {
            summary: "summary.json".to_owned(),
            gate_log: "gate.log".to_owned(),
        },
        &contents(&[
            (
                "summary.json",
                r#"{"passed":false,"structural":[],"failures":[]}"#,
            ),
            ("gate.log", "GATE done\n"),
        ]),
    );
    assert!(
        checks.iter().any(|check| !check.ok),
        "a summary without structural_failures must not pass: {checks:?}"
    );
}

#[test]
fn a_contains_check_needs_every_needle() {
    let check = ArtifactCheck::Contains {
        path: "real-current.txt".to_owned(),
        needles: vec!["REAL_SUMMARY".to_owned(), "front=".to_owned()],
    };
    assert!(
        evaluate(
            &check,
            &contents(&[("real-current.txt", "REAL_SUMMARY runs=1\nfront=x\n")])
        )
        .iter()
        .all(|finding| finding.ok)
    );
    assert!(
        evaluate(&check, &contents(&[("real-current.txt", "front=x\n")]))
            .iter()
            .any(|finding| !finding.ok)
    );
}

/// The app's own GATE lines: crates/glance-app/src/main.rs:7268 (memory_open_mb),
/// 7331 (close10_mb), 7580 (GATE PASS) and 7584 (GATE done).
#[test]
fn visible_settings_timing_may_be_inconclusive_when_memory_is_inside_the_ceilings() {
    let check = ArtifactCheck::VisibleSettingsOutcome {
        log: "settings-visible.log".to_owned(),
        open_ceiling_mb: "28.0".to_owned(),
        closed_ceiling_mb: "24.4".to_owned(),
    };
    let inconclusive = evaluate(
        &check,
        &contents(&[(
            "settings-visible.log",
            "GATE done\nGATE memory_open_mb=27.9\nGATE close10_mb=24.0\n",
        )]),
    );
    assert!(inconclusive.iter().all(|finding| finding.ok));
    assert!(
        inconclusive[0].warn,
        "inconclusive timing is a Warn, not a Pass"
    );
    assert!(inconclusive[0].detail.contains("timing inconclusive"));

    let passed = evaluate(
        &check,
        &contents(&[(
            "settings-visible.log",
            "GATE PASS\nGATE memory_open_mb=10\nGATE close10_mb=9\n",
        )]),
    );
    assert!(passed.iter().all(|finding| finding.ok));

    let failed = evaluate(
        &check,
        &contents(&[(
            "settings-visible.log",
            "GATE done\nGATE memory_open_mb=40\nGATE close10_mb=30\n",
        )]),
    );
    assert!(failed.iter().any(|finding| !finding.ok));
}

#[test]
fn a_visible_settings_gate_without_memory_fails() {
    let checks = evaluate(
        &ArtifactCheck::VisibleSettingsOutcome {
            log: "settings-visible.log".to_owned(),
            open_ceiling_mb: "28.0".to_owned(),
            closed_ceiling_mb: "24.4".to_owned(),
        },
        &contents(&[("settings-visible.log", "GATE done\n")]),
    );
    assert!(checks.iter().any(|finding| !finding.ok));
}

#[test]
fn an_unanchored_memory_line_does_not_override_the_gate_line() {
    let check = ArtifactCheck::VisibleSettingsOutcome {
        log: "settings-visible.log".to_owned(),
        open_ceiling_mb: "28.0".to_owned(),
        closed_ceiling_mb: "24.4".to_owned(),
    };
    let checks = evaluate(
        &check,
        &contents(&[(
            "settings-visible.log",
            "memory_open_mb=99.0\nclose10_mb=99.0\nGATE done\nGATE memory_open_mb=27.9\nGATE close10_mb=24.0\n",
        )]),
    );
    assert!(checks.iter().all(|finding| finding.ok), "{checks:?}");
    assert!(checks[0].warn);
}

#[test]
fn both_real_summary_forms_are_accepted() {
    // renewal/integration renamed key= to keeps= and added takes=; today's form is still what
    // this checkout prints. Neither parser may depend on the other's key being absent.
    for text in [
        real("10.0,20.0", true, true),
        real_today("10.0,20.0", true, true),
    ] {
        let cursor = evaluate(
            &ArtifactCheck::RealCursorReport {
                path: "real-current.txt".to_owned(),
            },
            &contents(&[("real-current.txt", &text)]),
        );
        assert!(cursor.iter().all(|check| check.ok), "{text}: {cursor:?}");
        let reg = evaluate(
            &ArtifactCheck::Reg154Report {
                path: "real-reg154.txt".to_owned(),
            },
            &contents(&[("real-reg154.txt", &text)]),
        );
        assert!(reg.iter().all(|check| check.ok), "{text}: {reg:?}");
    }
}
