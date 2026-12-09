//! #170: per-interaction work-count budgets (budgets, never ADR 0006 ceilings).
//!
//! The fixtures use the real emitted line shapes, verified against the product and the
//! dylib sources:
//!
//! - `t=<ms> lvl=info code=settings.key stage=commit generation=7` — the commit observer's
//!   diagnostic (settings_window/views.rs), emitted before the key request decision;
//! - `t=<ms> lvl=info code=settings.key stage=handover generation=7 active=false` — emitted
//!   only after `makeKeyWindow` succeeded (same file);
//! - `t=<ms> lvl=info code=settings.key stage=open active=false decision=keys_stay_with_user_app`
//!   — the declined inactive open (settings_window.rs `makeKeyDeferred`);
//! - `t=<ms> lvl=info code=settings.focus key_window=1|0` — AppKit become/resign key;
//! - `t=<ms> lvl=debug code=settings.level level=3` — emitted only after a real `setLevel:`;
//! - `vp.jsonl` one JSON object per line (`vp_log.m`), with `event=focus_key` /
//!   `event=activate_called` / `event=focus_installed` (`vp_focus.m`);
//! - `GATE_COMPACT_PLAYING_EVIDENCE presents=... wakes=... seconds=... idle_cpu_pct=...`
//!   (verify-release-gate.sh) and the app's `GATE_COMPACT_PLAYING ...` line (glance-app).
//!
//! Premise correction pinned here (#155): one shipped first click emits TWO `settings.key`
//! lines (commit, then handover) but exactly ONE actual become-key transition. Counting
//! raw `settings.key` lines would fail the shipped behaviour at the dispatched `<= 1`
//! budget and would also count the declined-open diagnostic as a transition. The counter
//! therefore counts actual transitions (`focus_key` / `settings.focus key_window=1`, with
//! `stage=handover` only as a fallback), keeping the dispatched numeric budgets strict.

use glance_gate::work_budget::{
    Counter, CounterStability, IDLE_OPEN_NOTCH, SETTINGS_CLOSE, SETTINGS_FIRST_CLICK,
    SETTINGS_OPEN_INACTIVE, WORK_BUDGETS, budget_by_name, classify_stability, evaluate_all,
    evaluate_budget, evaluate_budget_with_stability, parse_counts, parse_counts_open_phase,
};

const SHIPPED_OPEN_INACTIVE_GLANCE: &str = "\
t=1767000000000 lvl=info code=settings.show active=false key=false panel=true keys=false\n\
t=1767000000010 lvl=info code=settings.key stage=open active=false decision=keys_stay_with_user_app\n\
t=1767000000011 lvl=info code=settings.state hash=abc level=0\n";

const SHIPPED_OPEN_INACTIVE_VP: &str = "\
{\"event\":\"focus_installed\",\"pid\":123,\"seq\":1,\"ts\":1.0}\n\
{\"event\":\"cmd_open\",\"pid\":123,\"seq\":2,\"ts\":1.1}\n";

/// Pre-#155 (914edea-like): the inactive open takes the keyboard and activation.
const PRE155_OPEN_GLANCE: &str = "\
t=1767000000000 lvl=info code=settings.show active=false key=true panel=true keys=true\n\
t=1767000000010 lvl=info code=settings.focus key_window=1\n\
t=1767000000011 lvl=debug code=settings.level level=3\n";

const PRE155_OPEN_VP: &str = "\
{\"event\":\"focus_installed\",\"pid\":123,\"seq\":1,\"ts\":1.0}\n\
{\"event\":\"focus_key\",\"app_active\":false,\"nonactivating\":true,\"pid\":123,\"seq\":2,\"ts\":1.1,\"window\":240412}\n\
{\"event\":\"activate_called\",\"kind\":\"NSApp.activate\",\"pid\":123,\"seq\":3,\"ts\":1.2}\n";

/// Shipped #155 first click: commit diagnostic, one become-key, one level change, handover.
const SHIPPED_FIRST_CLICK_GLANCE: &str = "\
t=1767000001000 lvl=info code=settings.key stage=commit generation=7\n\
t=1767000001010 lvl=info code=settings.focus key_window=1\n\
t=1767000001011 lvl=debug code=settings.level level=3\n\
t=1767000001020 lvl=info code=settings.key stage=handover generation=7 active=false\n";

const SHIPPED_FIRST_CLICK_VP: &str = "\
{\"event\":\"focus_installed\",\"pid\":123,\"seq\":1,\"ts\":2.0}\n\
{\"event\":\"focus_key\",\"app_active\":false,\"nonactivating\":true,\"pid\":123,\"seq\":2,\"ts\":2.1,\"window\":240412}\n";

/// Dispatch-defined pre-#155 first-click shape: open already took key (extra transition),
/// activation requested, and the level applied twice across open + click.
const PRE155_FIRST_CLICK_GLANCE: &str = "\
t=1767000001000 lvl=info code=settings.focus key_window=1\n\
t=1767000001001 lvl=debug code=settings.level level=3\n\
t=1767000001010 lvl=info code=settings.focus key_window=1\n\
t=1767000001011 lvl=debug code=settings.level level=3\n";

const PRE155_FIRST_CLICK_VP: &str = "\
{\"event\":\"focus_installed\",\"pid\":123,\"seq\":1,\"ts\":2.0}\n\
{\"event\":\"focus_key\",\"app_active\":false,\"nonactivating\":true,\"pid\":123,\"seq\":2,\"ts\":2.1,\"window\":240412}\n\
{\"event\":\"activate_called\",\"kind\":\"NSApp.activate\",\"pid\":123,\"seq\":3,\"ts\":2.2}\n\
{\"event\":\"focus_key\",\"app_active\":false,\"nonactivating\":true,\"pid\":123,\"seq\":4,\"ts\":2.3,\"window\":240412}\n";

const SHIPPED_CLOSE_GLANCE: &str = "\
t=1767000002000 lvl=info code=settings.focus key_window=0\n";

/// REG-195 shipped close: the sanctioned yield to the user app, no activation request.
const SHIPPED_CLOSE_VP: &str = "\
{\"event\":\"focus_installed\",\"pid\":123,\"seq\":1,\"ts\":3.0}\n\
{\"event\":\"focus_resign_key\",\"pid\":123,\"seq\":2,\"ts\":3.1,\"window\":240412}\n\
{\"event\":\"yield_activation\",\"pid\":123,\"seq\":3,\"to_pid\":999,\"ts\":3.2}\n";

const RED_CLOSE_VP: &str = "\
{\"event\":\"focus_installed\",\"pid\":123,\"seq\":1,\"ts\":3.0}\n\
{\"event\":\"yield_activation\",\"pid\":123,\"seq\":2,\"to_pid\":999,\"ts\":3.1}\n\
{\"event\":\"activate_called\",\"kind\":\"NSRunningApplication.activateWithOptions\",\"options\":0,\"pid\":999,\"seq\":3,\"ts\":3.2}\n";

fn failure_counters(verdict: &glance_gate::work_budget::BudgetVerdict) -> Vec<Counter> {
    verdict
        .failures
        .iter()
        .map(|failure| failure.counter)
        .collect()
}

#[test]
fn shipped_open_inactive_passes_and_the_declined_line_is_not_a_transition() {
    let counts = parse_counts(
        SHIPPED_OPEN_INACTIVE_GLANCE,
        Some(SHIPPED_OPEN_INACTIVE_VP),
        None,
    );
    assert_eq!(
        counts.key_transitions, 0,
        "declined stage=open must not count"
    );
    assert_eq!(counts.activation_requests, 0);
    assert_eq!(counts.level_changes, 0);
    let verdict = evaluate_budget(&counts, &SETTINGS_OPEN_INACTIVE);
    assert!(verdict.passed, "{verdict:?}");
    assert!(verdict.failures.is_empty());
}

#[test]
fn pre155_open_fails_settings_open_inactive() {
    let counts = parse_counts(PRE155_OPEN_GLANCE, Some(PRE155_OPEN_VP), None);
    assert_eq!(counts.key_transitions, 1);
    assert_eq!(counts.activation_requests, 1);
    assert_eq!(counts.level_changes, 1);
    let verdict = evaluate_budget(&counts, &SETTINGS_OPEN_INACTIVE);
    assert!(!verdict.passed, "{verdict:?}");
    let failed = failure_counters(&verdict);
    assert!(failed.contains(&Counter::KeyTransitions), "{failed:?}");
    assert!(failed.contains(&Counter::ActivationRequests), "{failed:?}");
    assert!(!failed.contains(&Counter::LevelChanges), "{failed:?}");
}

#[test]
fn shipped_first_click_passes_with_one_actual_transition_despite_two_settings_key_lines() {
    // The fixture carries two raw `settings.key` lines (commit + handover). A raw-line
    // counter at the dispatched <= 1 would fail shipped #155; the actual-transition
    // counter is 1 and passes the same strict budget.
    let raw_key_lines = SHIPPED_FIRST_CLICK_GLANCE
        .lines()
        .filter(|line| line.contains("code=settings.key"))
        .count();
    assert_eq!(raw_key_lines, 2);
    let counts = parse_counts(
        SHIPPED_FIRST_CLICK_GLANCE,
        Some(SHIPPED_FIRST_CLICK_VP),
        None,
    );
    assert_eq!(counts.key_transitions, 1);
    assert_eq!(counts.activation_requests, 0);
    assert_eq!(counts.level_changes, 1);
    let verdict = evaluate_budget(&counts, &SETTINGS_FIRST_CLICK);
    assert!(verdict.passed, "{verdict:?}");
}

#[test]
fn shipped_first_click_glance_only_passes() {
    let counts = parse_counts(SHIPPED_FIRST_CLICK_GLANCE, None, None);
    assert_eq!(counts.key_transitions, 1);
    assert!(evaluate_budget(&counts, &SETTINGS_FIRST_CLICK).passed);
}

#[test]
fn first_click_excerpt_falls_back_to_the_handover_line() {
    // A log excerpt holding only the two settings.key diagnostics (no focus line, no vp):
    // stage=commit never counts, stage=handover is the one transition.
    let excerpt = "\
t=1 lvl=info code=settings.key stage=commit generation=7\n\
t=2 lvl=info code=settings.key stage=handover generation=7 active=false\n";
    let counts = parse_counts(excerpt, None, None);
    assert_eq!(counts.key_transitions, 1);
    assert!(evaluate_budget(&counts, &SETTINGS_FIRST_CLICK).passed);
}

#[test]
fn pre155_first_click_with_extra_transition_fails() {
    let counts = parse_counts(PRE155_FIRST_CLICK_GLANCE, Some(PRE155_FIRST_CLICK_VP), None);
    assert_eq!(counts.key_transitions, 2);
    assert_eq!(counts.activation_requests, 1);
    assert_eq!(counts.level_changes, 2);
    let verdict = evaluate_budget(&counts, &SETTINGS_FIRST_CLICK);
    assert!(!verdict.passed, "{verdict:?}");
    let failed = failure_counters(&verdict);
    assert!(failed.contains(&Counter::KeyTransitions), "{failed:?}");
    assert!(failed.contains(&Counter::ActivationRequests), "{failed:?}");
    assert!(failed.contains(&Counter::LevelChanges), "{failed:?}");
}

#[test]
fn first_click_pure_count_boundaries() {
    let passing = glance_gate::work_budget::InteractionCounts {
        key_transitions: 1,
        level_changes: 1,
        ..Default::default()
    };
    assert!(evaluate_budget(&passing, &SETTINGS_FIRST_CLICK).passed);
    for (counts, counter) in [
        (
            glance_gate::work_budget::InteractionCounts {
                key_transitions: 2,
                ..Default::default()
            },
            Counter::KeyTransitions,
        ),
        (
            glance_gate::work_budget::InteractionCounts {
                activation_requests: 1,
                ..Default::default()
            },
            Counter::ActivationRequests,
        ),
        (
            glance_gate::work_budget::InteractionCounts {
                level_changes: 2,
                ..Default::default()
            },
            Counter::LevelChanges,
        ),
    ] {
        let verdict = evaluate_budget(&counts, &SETTINGS_FIRST_CLICK);
        assert!(!verdict.passed, "{verdict:?}");
        assert!(failure_counters(&verdict).contains(&counter), "{verdict:?}");
    }
}

#[test]
fn idle_open_notch_passes_at_zero_presents_and_zero_wakes() {
    let evidence = "GATE_COMPACT_PLAYING_EVIDENCE presents=0 wakes=0 seconds=3.00 \
                    idle_cpu_pct=0.5000 synth_bars=3 footprint_mb=12.34\n";
    let counts = parse_counts("", None, Some(evidence));
    assert_eq!(counts.presents, 0);
    assert_eq!(counts.wakeups, 0);
    assert!(counts.has_present_evidence);
    // cpu_ms is derived (0.5% of 3 s = 15 ms) and reported only.
    assert_eq!(counts.cpu_ms, 15);
    assert!(evaluate_budget(&counts, &IDLE_OPEN_NOTCH).passed);
}

#[test]
fn idle_open_notch_fails_on_one_present_and_on_one_wake() {
    for (evidence, counter) in [
        (
            "GATE_COMPACT_PLAYING_EVIDENCE presents=1 wakes=0 seconds=3.00 idle_cpu_pct=0.0 synth_bars=3 footprint_mb=1.0\n",
            Counter::Presents,
        ),
        (
            "GATE_COMPACT_PLAYING_EVIDENCE presents=0 wakes=1 seconds=3.00 idle_cpu_pct=0.0 synth_bars=3 footprint_mb=1.0\n",
            Counter::Wakeups,
        ),
    ] {
        let counts = parse_counts("", None, Some(evidence));
        let verdict = evaluate_budget(&counts, &IDLE_OPEN_NOTCH);
        assert!(!verdict.passed, "{verdict:?}");
        assert!(failure_counters(&verdict).contains(&counter), "{verdict:?}");
    }
}

#[test]
fn idle_open_notch_without_evidence_fails_closed_but_settings_budgets_do_not() {
    let counts = parse_counts(
        SHIPPED_OPEN_INACTIVE_GLANCE,
        Some(SHIPPED_OPEN_INACTIVE_VP),
        None,
    );
    assert!(!counts.has_present_evidence);
    let verdict = evaluate_budget(&counts, &IDLE_OPEN_NOTCH);
    assert!(!verdict.passed, "{verdict:?}");
    assert!(
        verdict
            .failures
            .iter()
            .any(|failure| failure.missing_evidence)
    );
    // The same counts pass the Settings budget they actually evidence.
    assert!(evaluate_budget(&counts, &SETTINGS_OPEN_INACTIVE).passed);
}

#[test]
fn app_gate_compact_playing_line_parses() {
    let glance = "GATE_COMPACT_PLAYING stage=compact_playing seconds=3.00 presents=2 redraws=0 \
                  wakes=3 updates=2 timer=true synth_bars=3 compact=true visible=true \
                  idle_cpu_pct=0.1000 footprint_mb=9.5 ok=false\n";
    let counts = parse_counts(glance, None, None);
    assert_eq!(counts.presents, 2);
    assert_eq!(counts.wakeups, 3);
    assert!(counts.has_present_evidence);
    assert!(!evaluate_budget(&counts, &IDLE_OPEN_NOTCH).passed);
}

#[test]
fn settings_close_passes_without_activation_and_yield_is_not_an_activation_request() {
    let counts = parse_counts(SHIPPED_CLOSE_GLANCE, Some(SHIPPED_CLOSE_VP), None);
    assert_eq!(counts.activation_requests, 0);
    assert_eq!(counts.key_transitions, 0);
    assert!(evaluate_budget(&counts, &SETTINGS_CLOSE).passed);
}

#[test]
fn settings_close_fails_on_an_activation_request() {
    let counts = parse_counts(SHIPPED_CLOSE_GLANCE, Some(RED_CLOSE_VP), None);
    assert_eq!(counts.activation_requests, 1);
    let verdict = evaluate_budget(&counts, &SETTINGS_CLOSE);
    assert!(!verdict.passed, "{verdict:?}");
    assert!(failure_counters(&verdict).contains(&Counter::ActivationRequests));
}

#[test]
fn reported_only_counters_never_fail_even_when_huge() {
    let counts = glance_gate::work_budget::InteractionCounts {
        instructions: u64::MAX,
        cpu_ms: 999_999_999,
        has_present_evidence: true,
        ..Default::default()
    };
    for verdict in evaluate_all(&counts) {
        assert!(verdict.passed, "{verdict:?}");
        assert!(verdict.reported_only.contains(&Counter::Instructions));
        assert!(verdict.reported_only.contains(&Counter::CpuMs));
    }
}

#[test]
fn a_limit_on_a_reported_only_counter_is_reported_not_enforced() {
    const CUSTOM: glance_gate::work_budget::WorkBudget = glance_gate::work_budget::WorkBudget {
        name: "custom_reported_only",
        limits: &[glance_gate::work_budget::BudgetLimit {
            counter: Counter::Instructions,
            max: 5,
        }],
    };
    let counts = glance_gate::work_budget::InteractionCounts {
        instructions: 999_999,
        ..Default::default()
    };
    let verdict = evaluate_budget(&counts, &CUSTOM);
    assert!(verdict.passed, "{verdict:?}");
    assert!(verdict.reported_only.contains(&Counter::Instructions));
}

#[test]
fn huge_reported_only_tokens_in_a_gate_line_do_not_fail_idle() {
    let evidence = "GATE_COMPACT_PLAYING_EVIDENCE presents=0 wakes=0 seconds=3.00 \
                    idle_cpu_pct=0.0 synth_bars=3 footprint_mb=1.0 instructions=999999999 cpu_ms=88888\n";
    let counts = parse_counts("", None, Some(evidence));
    assert_eq!(counts.instructions, 999_999_999);
    assert_eq!(counts.cpu_ms, 88_888);
    let verdict = evaluate_budget(&counts, &IDLE_OPEN_NOTCH);
    assert!(verdict.passed, "{verdict:?}");
    assert!(verdict.reported_only.contains(&Counter::Instructions));
    assert!(verdict.reported_only.contains(&Counter::CpuMs));
}

#[test]
fn classify_stability_demotes_divergent_and_always_demotes_reported_only() {
    let idle = glance_gate::work_budget::InteractionCounts {
        key_transitions: 0,
        presents: 0,
        level_changes: 1,
        activation_requests: 0,
        wakeups: 0,
        instructions: 100,
        cpu_ms: 10,
        has_present_evidence: true,
    };
    let busy = glance_gate::work_budget::InteractionCounts {
        key_transitions: 1,
        presents: 1,
        level_changes: 1,
        activation_requests: 0,
        wakeups: 2,
        instructions: 300,
        cpu_ms: 99,
        has_present_evidence: true,
    };
    let report = classify_stability(&idle, &busy);
    assert_eq!(
        report.stability(Counter::KeyTransitions),
        CounterStability::ReportedOnly
    );
    assert_eq!(
        report.stability(Counter::Presents),
        CounterStability::ReportedOnly
    );
    assert_eq!(
        report.stability(Counter::Wakeups),
        CounterStability::ReportedOnly
    );
    assert_eq!(
        report.stability(Counter::LevelChanges),
        CounterStability::Enforced
    );
    assert_eq!(
        report.stability(Counter::ActivationRequests),
        CounterStability::Enforced
    );
    // Hard rule: reported-only counters stay reported-only even when equal.
    assert_eq!(
        report.stability(Counter::Instructions),
        CounterStability::ReportedOnly
    );
    assert_eq!(
        report.stability(Counter::CpuMs),
        CounterStability::ReportedOnly
    );
    let same = classify_stability(&idle, &idle);
    assert_eq!(
        same.stability(Counter::Instructions),
        CounterStability::ReportedOnly
    );
    assert_eq!(
        same.stability(Counter::CpuMs),
        CounterStability::ReportedOnly
    );
    assert_eq!(
        same.stability(Counter::Presents),
        CounterStability::Enforced
    );
}

#[test]
fn classify_stability_is_total_and_deterministic() {
    for counts in [
        glance_gate::work_budget::InteractionCounts::default(),
        glance_gate::work_budget::InteractionCounts {
            key_transitions: u64::MAX,
            presents: u64::MAX,
            level_changes: u64::MAX,
            activation_requests: u64::MAX,
            wakeups: u64::MAX,
            instructions: u64::MAX,
            cpu_ms: u64::MAX,
            has_present_evidence: true,
        },
    ] {
        let first = classify_stability(&counts, &counts);
        let second = classify_stability(&counts, &counts);
        assert_eq!(first.entries(), second.entries());
        assert_eq!(first.entries().len(), Counter::ALL.len());
        for counter in Counter::ALL {
            assert!(first.entries().iter().any(|(seen, _)| *seen == counter));
        }
    }
}

#[test]
fn a_stability_demoted_counter_does_not_fail_under_evaluate_with_stability() {
    let idle = glance_gate::work_budget::InteractionCounts {
        has_present_evidence: true,
        ..Default::default()
    };
    let busy = glance_gate::work_budget::InteractionCounts {
        presents: 1,
        has_present_evidence: true,
        ..Default::default()
    };
    assert!(!evaluate_budget(&busy, &IDLE_OPEN_NOTCH).passed);
    let report = classify_stability(&idle, &busy);
    let verdict = evaluate_budget_with_stability(&busy, &IDLE_OPEN_NOTCH, &report);
    assert!(verdict.passed, "{verdict:?}");
    assert!(verdict.reported_only.contains(&Counter::Presents));
}

#[test]
fn authoritative_vp_counts_win_over_glance_focus_lines() {
    // Contradictory sources, pinned precedence: an authoritative vp log (focus_installed
    // present) is the transition authority in hidden sessions, so the glance focus line
    // for the same window is not double-counted or allowed to override it.
    let vp_zero = "{\"event\":\"focus_installed\",\"pid\":1,\"seq\":1,\"ts\":0.0}\n";
    let counts = parse_counts(PRE155_OPEN_GLANCE, Some(vp_zero), None);
    assert_eq!(counts.key_transitions, 0);
    assert_eq!(counts.activation_requests, 0);
    assert_eq!(
        counts.level_changes, 1,
        "level still comes from the glance log"
    );
}

#[test]
fn parser_ignores_malformed_lines() {
    let glance =
        "not a log line\nt=1 lvl=info code=settings.focus key_window=1 extra\n{\"broken\"\n";
    let vp =
        "{\"event\":\"focus_installed\",\"pid\":1,\"seq\":1,\"ts\":0.0}\nnot json\n{\"event\":5}\n";
    let counts = parse_counts(glance, Some(vp), None);
    // vp is authoritative (focus_installed present) and carries no focus_key.
    assert_eq!(counts.key_transitions, 0);
    let glance_only = parse_counts(glance, None, None);
    assert_eq!(glance_only.key_transitions, 1);
}

// --- Open-phase slicing (#170 round 3): whole-log counts cannot
// distinguish the 914edea open (focus_key right after the gear click)
// from the shipped open (focus_key only after the body click), and a
// harness activation before the gear pollutes whole-log activation
// counts identically on both. The phase window runs from the first
// gear button_down (vp seq) to the first later button_down at a
// different point (body click); vp `ts` is CFAbsoluteTime (seconds
// since 2001-01-01), converted to app.log epoch-ms (+978307200s).
// Gear ts=101.0 -> t=978307301000; body ts=102.0 -> t=978307302000.

const PHASE_914_GLANCE: &str = "\
t=978307301200 lvl=info code=settings.focus key_window=1\n\
t=978307301300 lvl=debug code=settings.level level=3\n\
t=978307302200 lvl=info code=settings.focus key_window=1\n";

const PHASE_914_VP: &str = "\
{\"event\":\"focus_installed\",\"pid\":123,\"seq\":1,\"ts\":100.0}\n\
{\"event\":\"activate_called\",\"kind\":\"NSApp.activate\",\"pid\":123,\"seq\":18,\"ts\":100.5}\n\
{\"event\":\"button_down\",\"pid\":123,\"seq\":156,\"ts\":101.0,\"x\":1146.0,\"y\":956.0}\n\
{\"event\":\"button_down\",\"pid\":123,\"seq\":157,\"ts\":101.01,\"x\":1146.0,\"y\":956.0}\n\
{\"event\":\"focus_key\",\"app_active\":false,\"nonactivating\":true,\"pid\":123,\"seq\":164,\"ts\":101.2,\"window\":240412}\n\
{\"event\":\"button_down\",\"pid\":123,\"seq\":191,\"ts\":102.0,\"x\":700.0,\"y\":600.0}\n\
{\"event\":\"button_down\",\"pid\":123,\"seq\":192,\"ts\":102.01,\"x\":700.0,\"y\":600.0}\n";

const PHASE_FIXED_VP: &str = "\
{\"event\":\"focus_installed\",\"pid\":123,\"seq\":1,\"ts\":100.0}\n\
{\"event\":\"activate_called\",\"kind\":\"NSApp.activate\",\"pid\":123,\"seq\":18,\"ts\":100.5}\n\
{\"event\":\"button_down\",\"pid\":123,\"seq\":156,\"ts\":101.0,\"x\":1146.0,\"y\":956.0}\n\
{\"event\":\"button_down\",\"pid\":123,\"seq\":157,\"ts\":101.01,\"x\":1146.0,\"y\":956.0}\n\
{\"event\":\"button_down\",\"pid\":123,\"seq\":191,\"ts\":102.0,\"x\":700.0,\"y\":600.0}\n\
{\"event\":\"button_down\",\"pid\":123,\"seq\":192,\"ts\":102.01,\"x\":700.0,\"y\":600.0}\n\
{\"event\":\"focus_key\",\"app_active\":false,\"nonactivating\":true,\"pid\":123,\"seq\":195,\"ts\":102.2,\"window\":240412}\n";

#[test]
fn open_phase_914_style_fails_open_inactive_and_fixed_style_passes() {
    // Whole-log counts are identical (key=1, activation=1 from the
    // pre-gear harness activation) — only the phase window separates.
    for vp in [PHASE_914_VP, PHASE_FIXED_VP] {
        let whole = parse_counts(PHASE_914_GLANCE, Some(vp), None);
        assert_eq!(whole.key_transitions, 1, "914 fixture whole key");
        assert_eq!(whole.activation_requests, 1, "pre-gear harness activation");
    }

    let counts914 = parse_counts_open_phase(PHASE_914_GLANCE, Some(PHASE_914_VP), None)
        .expect("phase window defined");
    assert_eq!(
        counts914.key_transitions, 1,
        "914 focus_key inside open phase"
    );
    assert_eq!(
        counts914.activation_requests, 0,
        "pre-gear harness activation must not count in phase"
    );
    assert_eq!(counts914.level_changes, 1, "level line inside phase window");
    let verdict = evaluate_budget(&counts914, &SETTINGS_OPEN_INACTIVE);
    assert!(!verdict.passed, "{verdict:?}");
    assert!(failure_counters(&verdict).contains(&Counter::KeyTransitions));

    let fixed = parse_counts_open_phase(PHASE_914_GLANCE, Some(PHASE_FIXED_VP), None)
        .expect("phase window defined");
    assert_eq!(
        fixed.key_transitions, 0,
        "fixed focus_key lands after body click"
    );
    assert_eq!(fixed.activation_requests, 0, "pre-gear activation excluded");
    assert_eq!(
        fixed.level_changes, 1,
        "level at gear+300ms is inside the window"
    );
    let verdict = evaluate_budget(&fixed, &SETTINGS_OPEN_INACTIVE);
    assert!(verdict.passed, "{verdict:?}");
}

#[test]
fn open_phase_is_undefined_without_a_gear_button_down() {
    assert!(parse_counts_open_phase(PHASE_914_GLANCE, None, None).is_none());
    assert!(
        parse_counts_open_phase(PHASE_914_GLANCE, Some(SHIPPED_OPEN_INACTIVE_VP), None).is_none(),
        "no button_down -> no phase window (CLI refuses, 64)"
    );
}

#[test]
fn the_builtin_budgets_are_exactly_the_dispatched_budgets() {
    let names: Vec<&str> = WORK_BUDGETS.iter().map(|budget| budget.name).collect();
    assert_eq!(
        names,
        [
            "settings_open_inactive",
            "settings_first_click",
            "idle_open_notch",
            "settings_close"
        ]
    );
    let limits = |name: &str| {
        budget_by_name(name)
            .expect("builtin budget")
            .limits
            .iter()
            .map(|limit| (limit.counter, limit.max))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        limits("settings_open_inactive"),
        vec![
            (Counter::KeyTransitions, 0),
            (Counter::ActivationRequests, 0),
            (Counter::LevelChanges, 1),
        ]
    );
    assert_eq!(
        limits("settings_first_click"),
        vec![
            (Counter::KeyTransitions, 1),
            (Counter::ActivationRequests, 0),
            (Counter::LevelChanges, 1),
        ]
    );
    assert_eq!(
        limits("idle_open_notch"),
        vec![(Counter::Presents, 0), (Counter::Wakeups, 0)]
    );
    assert_eq!(
        limits("settings_close"),
        vec![
            (Counter::ActivationRequests, 0),
            (Counter::KeyTransitions, 1)
        ]
    );
    assert!(budget_by_name("no_such_budget").is_none());
    // Intrinsic classification: instructions/cpu_ms are always reported-only.
    assert_eq!(
        Counter::Instructions.intrinsic_stability(),
        CounterStability::ReportedOnly
    );
    assert_eq!(
        Counter::CpuMs.intrinsic_stability(),
        CounterStability::ReportedOnly
    );
    for counter in [
        Counter::KeyTransitions,
        Counter::Presents,
        Counter::LevelChanges,
        Counter::ActivationRequests,
        Counter::Wakeups,
    ] {
        assert_eq!(counter.intrinsic_stability(), CounterStability::Enforced);
    }
}
