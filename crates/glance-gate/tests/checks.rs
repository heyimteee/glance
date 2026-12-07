//! Pure artifact checks copied from the away bundle's inline blocks. They read only the
//! documents the real tools wrote; no process, no log scraping beyond the tool's own summary.

use std::collections::BTreeMap;

use glance_gate::checks::evaluate;
use glance_gate::stage::ArtifactCheck;

fn contents(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
        .collect()
}

fn real(restored: &str, windows: bool, ok: bool) -> String {
    format!(
        "noise\nREAL_SUMMARY runs=10 key=10 click=10 row2=10 row0=10 tab=10 esc=10 gear=10 menu=10\n\
         REAL restored cursor=10.0,20.0 cursor_now={restored} user_windows_unchanged={windows} user_ok={ok}\nfront=com.test.front\n"
    )
}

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
    let pass = evaluate(
        &ArtifactCheck::HiddenSettingsSummary {
            summary: "summary.json".to_owned(),
            gate_log: "gate.log".to_owned(),
        },
        &contents(&[
            (
                "summary.json",
                r#"{"passed":false,"structural":[],"failures":["target1 first_frame slow"]}"#,
            ),
            ("gate.log", "GATE done\n"),
        ]),
    );
    assert!(pass.iter().all(|check| check.ok), "{pass:?}");

    let fail = evaluate(
        &ArtifactCheck::HiddenSettingsSummary {
            summary: "summary.json".to_owned(),
            gate_log: "gate.log".to_owned(),
        },
        &contents(&[
            (
                "summary.json",
                r#"{"passed":false,"structural":["missing row"],"failures":[]}"#,
            ),
            ("gate.log", "GATE done\n"),
        ]),
    );
    assert!(fail.iter().any(|check| !check.ok));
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
