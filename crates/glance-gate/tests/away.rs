//! Away-mode tests at the gate runner's interface: the plan is pure, so the order, switches,
//! estimates, approval rules and deferred items are all checked on Linux without a Mac.

mod support;

use std::path::PathBuf;

use glance_gate::away::{
    AwayFacts, AwayRequest, AwaySettings, plan_away, render_switches, switched_off_checks,
};
use glance_gate::plan::{AwayApproval, HostOs, Mode, PlanError, Request, StageTable, plan};
use glance_gate::stage::{Exclusivity, Phase, Tier};

use support::{host, host_with, stage};

fn approval() -> AwayApproval {
    AwayApproval::new_at("the user said away", 1_766_000_000_000).expect("approval")
}

fn facts() -> AwayFacts {
    AwayFacts {
        app_commit: "abc123".to_owned(),
        app_code_sha256: "fixed-sha".to_owned(),
        app_bundle_id: "com.heyimteee.glance.dev".to_owned(),
        old_app: Some(PathBuf::from("/tmp/GlanceE2EPre.app")),
        old_app_bundle_id: "com.heyimteee.glance.dev.e2epre".to_owned(),
        old_app_code_sha256: Some("old-sha".to_owned()),
        settings_open_mb: "28.0".to_owned(),
        settings_closed_mb: "24.4".to_owned(),
    }
}

fn settings() -> AwaySettings {
    AwaySettings {
        out_dir: PathBuf::from("/tmp/glance-away"),
        ..AwaySettings::default()
    }
}

fn request() -> AwayRequest {
    AwayRequest {
        approval: approval(),
        settings: settings(),
        facts: facts(),
        run_id: "away-test".to_owned(),
        require_facts: true,
        now_ms: 1_766_000_000_000,
    }
}

fn away_plan() -> glance_gate::away::AwayPlan {
    plan_away(&host(HostOs::MacOs), &request()).expect("away plan")
}

fn ids(plan: &glance_gate::away::AwayPlan) -> Vec<&str> {
    plan.plan
        .stages
        .iter()
        .map(|planned| planned.stage.id.as_str())
        .collect()
}

#[test]
fn settings_latency_is_the_first_visible_stage_after_one_quiet_window() {
    let away = away_plan();
    let ids = ids(&away);
    assert_eq!(ids[0], "away.quiet");
    assert_eq!(ids[1], "away.settings.visible");
    assert_eq!(away.plan.mode, Mode::Away);
    assert_eq!(
        away.plan.stages[1].stage.tier,
        Tier::Visible,
        "the Settings latency stage is visible"
    );
    assert_eq!(
        away.plan
            .stages
            .iter()
            .find(|planned| planned.stage.tier == Tier::Visible)
            .map(|planned| planned.stage.id.as_str()),
        Some("away.settings.visible"),
        "Settings latency is the first visible stage"
    );
    assert_eq!(
        ids.iter().filter(|id| **id == "away.quiet").count(),
        1,
        "exactly one quiet window per run"
    );
}

#[test]
fn the_away_order_is_the_documented_order() {
    let away = away_plan();
    assert_eq!(
        ids(&away),
        vec![
            "away.quiet",
            "away.settings.visible",
            "away.settings.visible.check",
            "away.focus.start",
            "away.focusprobe.start",
            "away.oracle",
            "away.peer.build",
            "away.peer.tie",
            "away.fidelity",
            "away.hidden.chain",
            "away.real.build",
            "away.real.install",
            "away.real.current",
            "away.real.check",
            "away.reg154.rounds",
            "away.reg154.check",
            "away.settings.hidden",
            "away.settings.hidden.check",
            "away.settings.compare",
            "away.settings.memory",
            "away.focusprobe.mid",
            "away.focus.end",
            "away.focusprobe.end",
            "away.front.check",
            "away.current.check",
            "away.record.calibration",
        ]
    );
}

#[test]
fn the_estimate_includes_the_quiet_window_and_scales_the_real_cursor_rounds() {
    let away = away_plan();
    let default_estimate = away.estimate_ms;
    assert!(
        default_estimate >= 600_000 + 238_000,
        "the default quiet window and real-cursor rounds are in the estimate"
    );

    let mut three = request();
    three.settings.real_cursor_rounds = 3;
    let away_three = plan_away(&host(HostOs::MacOs), &three).expect("three-round plan");
    assert_eq!(
        default_estimate - away_three.estimate_ms,
        7 * 23_800,
        "each removed real-cursor round saves its measured 23.8 s"
    );

    let mut short = request();
    short.settings.quiet_seconds = 180;
    let short_plan = plan_away(&host(HostOs::MacOs), &short).expect("short quiet plan");
    assert_eq!(default_estimate - short_plan.estimate_ms, 420_000);
}

#[test]
fn the_removal_switches_default_to_todays_behaviour() {
    let away = away_plan();
    let ids = ids(&away);
    assert!(ids.contains(&"away.reg154.rounds"));
    assert!(ids.contains(&"away.settings.hidden"));

    let reg154 = away
        .switches
        .iter()
        .find(|switch| switch.id == "old-build-reg154")
        .expect("reg154 switch");
    assert!(!reg154.switched_off);
    assert!(reg154.now.contains("run 6"));
    let hidden = away
        .switches
        .iter()
        .find(|switch| switch.id == "hidden-settings-gate")
        .expect("hidden switch");
    assert!(!hidden.switched_off);
    let rounds = away
        .switches
        .iter()
        .find(|switch| switch.id == "real-cursor-rounds")
        .expect("rounds switch");
    assert_eq!(rounds.now, "10");
    assert!(!rounds.reduced);
    assert_eq!(switched_off_checks(&away.switches), Vec::<String>::new());
}

#[test]
fn the_removal_switches_drop_the_stages_and_the_report_names_them() {
    let mut request = request();
    request.settings.remove_old_build_reg154 = true;
    request.settings.remove_hidden_settings_gate = true;
    let away = plan_away(&host(HostOs::MacOs), &request).expect("removal plan");
    let ids = ids(&away);
    assert!(!ids.contains(&"away.reg154.rounds"));
    assert!(!ids.contains(&"away.reg154.check"));
    assert!(!ids.contains(&"away.settings.hidden"));
    assert!(!ids.contains(&"away.settings.hidden.check"));
    assert_eq!(
        switched_off_checks(&away.switches),
        vec![
            "old-build REG-154 rounds".to_owned(),
            "hidden Settings gate".to_owned()
        ]
    );
    let rendered = render_switches(&away.switches);
    assert!(rendered.contains("SWITCHED OFF: old-build REG-154 rounds"));
    assert!(rendered.contains("SWITCHED OFF: hidden Settings gate"));
    assert!(
        away.plan
            .deferred
            .iter()
            .any(|entry| entry.change.contains("vsession-calibration.py")),
        "a switched-off check names the shared-file change that still expects its evidence"
    );
}

#[test]
fn three_real_cursor_rounds_are_a_switch_not_a_silent_shortening() {
    let mut req = request();
    req.settings.real_cursor_rounds = 3;
    let away = plan_away(&host(HostOs::MacOs), &req).expect("three-round plan");
    let stage = away
        .plan
        .stage("away.real.current")
        .expect("real-cursor stage");
    assert_eq!(stage.stage.name, "real-cursor current build (3 runs)");
    assert_eq!(
        stage.stage.action.command_args().last(),
        Some(&"3".to_owned())
    );
    let rounds = away
        .switches
        .iter()
        .find(|switch| switch.id == "real-cursor-rounds")
        .expect("rounds switch");
    assert_eq!(rounds.now, "3");
    assert!(rounds.reduced);
    assert!(render_switches(&away.switches).contains("REDUCED: real-cursor rounds 3"));
}

#[test]
fn an_away_approval_carries_the_users_words_and_a_time() {
    assert_eq!(
        AwayApproval::new("no time")
            .expect("legacy")
            .approved_at_ms(),
        None
    );
    assert_eq!(
        AwayApproval::new_at("", 1).expect_err("empty words"),
        PlanError::InvalidAwayApproval
    );
    assert_eq!(
        AwayApproval::new_at("--user-approved-away", 1).expect_err("flag words"),
        PlanError::InvalidAwayApproval
    );
    assert_eq!(
        AwayApproval::new_at("ok", 0).expect_err("zero time"),
        PlanError::ApprovalNeedsTime
    );
    let approval = approval();
    assert_eq!(approval.words(), "the user said away");
    assert_eq!(approval.approved_at_ms(), Some(1_766_000_000_000));
    assert!(!approval.allows_quitting_user_glance());
    assert!(
        approval
            .clone()
            .allowing_quitting_user_glance()
            .allows_quitting_user_glance()
    );
}

#[test]
fn the_away_plan_refuses_a_legacy_approval_without_a_time() {
    let legacy = AwayApproval::new("legacy-token").expect("legacy");
    assert_eq!(legacy.approved_at_ms(), None);
    let mut req = request();
    req.approval = legacy;
    assert_eq!(
        plan_away(&host(HostOs::MacOs), &req).expect_err("no time"),
        PlanError::ApprovalNeedsTime
    );
}

#[test]
fn a_legacy_visible_plan_still_accepts_the_old_approval() {
    let stages = vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)];
    let plan = plan(
        &StageTable {
            preflight: Vec::new(),
            stages,
            deferred: Vec::new(),
        },
        &Request {
            mode: Mode::Visible,
            approval: Some(AwayApproval::new("approved-2026-12-08").expect("approval")),
            run_id: "visible".to_owned(),
        },
        &host(HostOs::MacOs),
    )
    .expect("visible plan");
    assert_eq!(plan.stages.len(), 1);
}

#[test]
fn the_quiet_setting_defaults_to_600_seconds_and_keeps_the_approved_floor() {
    assert_eq!(AwaySettings::default().quiet_seconds, 600);
    assert_eq!(AwaySettings::default().real_cursor_rounds, 10);

    let mut req = request();
    req.settings.quiet_seconds = 30;
    assert!(matches!(
        plan_away(&host(HostOs::MacOs), &req).expect_err("too short"),
        PlanError::QuietWindowTooShort { .. }
    ));

    req.settings.quiet_seconds = 180;
    assert!(plan_away(&host(HostOs::MacOs), &req).is_ok());
}

#[test]
fn the_gate_settings_own_quiet_wait_is_a_named_deferred_shared_file_change() {
    let away = away_plan();
    let deferred = away
        .plan
        .deferred
        .iter()
        .find(|entry| entry.stage.id == "away.gate-settings-quiet")
        .expect("gate-settings quiet deferred entry");
    assert!(deferred.change.contains("scripts/gate-settings.sh"));
    assert!(deferred.change.contains("180"));
    let visible = away
        .plan
        .stage("away.settings.visible")
        .expect("settings stage");
    assert!(
        visible
            .stage
            .action
            .command_args()
            .windows(2)
            .any(|pair| pair == ["--idle-floor", "180"])
    );
}

#[test]
fn the_visible_memory_stages_are_typed_deferred_after_the_record() {
    let away = away_plan();
    let memory = away
        .plan
        .deferred
        .iter()
        .find(|entry| entry.stage.id == "away.visible-memory")
        .expect("visible memory deferred");
    assert_eq!(memory.after.as_deref(), Some("away.record.calibration"));
    assert!(memory.change.contains("scripts/verify-release-gate.sh"));
}

#[test]
fn a_fact_needed_by_todays_tools_is_refused_instead_of_silently_defaulted() {
    let mut req = request();
    req.facts.old_app = None;
    assert_eq!(
        plan_away(&host(HostOs::MacOs), &req).expect_err("old app"),
        PlanError::Reg154AppRequired
    );
    let mut req = request();
    req.facts.app_code_sha256.clear();
    assert_eq!(
        plan_away(&host(HostOs::MacOs), &req).expect_err("app sha"),
        PlanError::MissingFact("app code sha256")
    );
}

#[test]
fn a_dry_run_does_not_require_mac_facts_but_names_them() {
    let mut req = request();
    req.require_facts = false;
    req.facts.old_app = None;
    req.facts.app_code_sha256.clear();
    let away = plan_away(&host(HostOs::Linux), &req).expect("dry plan");
    assert!(
        away.plan
            .deferred
            .iter()
            .any(|entry| entry.stage.id == "away.fact.app-code-sha256"),
        "a missing fact is a named deferred item, never a silent placeholder"
    );
}

#[test]
fn away_stages_are_visible_guarded_but_keep_their_real_tier() {
    let away = away_plan();
    let hidden_chain = away.plan.stage("away.hidden.chain").expect("hidden chain");
    assert_eq!(hidden_chain.stage.tier, Tier::Hidden);
    assert_eq!(
        hidden_chain.stage.exclusivity,
        Exclusivity::HIDDEN_SERIAL,
        "the tier stays honest; away mode supplies the full guard"
    );
    let real = away.plan.stage("away.real.current").expect("real cursor");
    assert_eq!(real.stage.tier, Tier::RealCursor);
}

#[test]
fn an_approval_older_than_twelve_hours_is_refused_for_a_real_plan() {
    let mut req = request();
    req.now_ms = 1_766_000_000_000 + 12 * 60 * 60 * 1_000 + 1;
    assert!(matches!(
        plan_away(&host(HostOs::MacOs), &req).expect_err("stale"),
        PlanError::ApprovalStale { .. }
    ));
    req.now_ms = 1_766_000_000_000 + 12 * 60 * 60 * 1_000;
    assert!(plan_away(&host(HostOs::MacOs), &req).is_ok());
}

#[test]
fn an_approval_more_than_a_minute_in_the_future_is_refused() {
    let mut req = request();
    req.now_ms = 1_766_000_000_000 - 61_000;
    assert!(matches!(
        plan_away(&host(HostOs::MacOs), &req).expect_err("future"),
        PlanError::ApprovalInFuture { .. }
    ));
    req.now_ms = 1_766_000_000_000 - 60_000;
    assert!(plan_away(&host(HostOs::MacOs), &req).is_ok());
}

#[test]
fn a_dry_run_can_describe_an_old_approval_without_starting_anything() {
    let mut req = request();
    req.require_facts = false;
    req.now_ms = 1_766_000_000_000 + 48 * 60 * 60 * 1_000;
    assert!(plan_away(&host(HostOs::Linux), &req).is_ok());
}

#[test]
fn the_plan_records_the_shared_output_directory_for_resume() {
    let away = away_plan();
    assert_eq!(
        away.plan.out_dir.as_deref(),
        Some(std::path::Path::new("/tmp/glance-away"))
    );
}

#[test]
fn live_state_stages_always_run_and_evidence_paths_are_typed() {
    let away = away_plan();
    for id in [
        "away.quiet",
        "away.focus.start",
        "away.focusprobe.start",
        "away.focusprobe.mid",
        "away.focus.end",
        "away.focusprobe.end",
        "away.front.check",
        "away.current.check",
        "away.record.calibration",
    ] {
        let stage = away.plan.stage(id).expect(id);
        assert_eq!(
            stage.stage.storable,
            glance_gate::stage::Storable::Unstorable {
                reason: match id {
                    "away.quiet" => "one quiet window per attempt".to_owned(),
                    "away.record.calibration" => {
                        "writes the release record; always re-run".to_owned()
                    }
                    "away.front.check" | "away.current.check" => {
                        "typed document check; rerun is cheap".to_owned()
                    }
                    _ => "live focus state; sampled in this attempt".to_owned(),
                }
            },
            "{id} must not be reused"
        );
    }
    let real = away.plan.stage("away.real.current").expect("real");
    assert!(
        real.stage
            .evidence
            .iter()
            .any(|path| path.ends_with("real-current.txt"))
    );
    assert!(
        away.plan
            .stage("away.settings.visible")
            .expect("settings")
            .stage
            .evidence
            .iter()
            .any(|path| path.ends_with("settings-visible.log"))
    );
    assert!(
        away.plan
            .stage("away.settings.hidden")
            .expect("hidden")
            .stage
            .evidence
            .iter()
            .any(|path| path.ends_with("summary.json"))
    );
}

#[test]
fn the_plan_creates_every_directory_the_real_bundle_creates() {
    let temp = std::env::temp_dir().join(format!(
        "glance-gate-away-dirs-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let host = host_with(temp.join("root"), temp.join("home"), HostOs::MacOs);
    let mut request = request();
    request.settings.out_dir = temp.join("out");
    let away = plan_away(&host, &request).expect("away plan");
    let declared: Vec<&str> = away.plan.artifact_dirs.iter().map(String::as_str).collect();
    for needed in [
        temp.join("out/current-data"),
        temp.join("out/reg154-data"),
        temp.join("out/settings-hidden"),
        temp.join("root/tools/vsession/build"),
    ] {
        assert!(
            declared.contains(&needed.to_string_lossy().as_ref()),
            "the plan must create {needed:?}: {declared:?}"
        );
    }
    glance_gate::away::create_artifact_dirs(&away.plan).expect("create the declared directories");
    for needed in [
        temp.join("out/current-data"),
        temp.join("out/settings-hidden"),
        temp.join("root/tools/vsession/build"),
    ] {
        assert!(needed.is_dir(), "{} was not created", needed.display());
    }
    drop(std::fs::remove_dir_all(&temp));
}

#[test]
fn the_quiet_detectors_exit_codes_are_typed_environment_and_harness() {
    use glance_gate::run::run;
    use support::{FakeExecution, FakeExecutor, RecordingJournal, ScriptedGuard, VirtualClock};

    // tools/vsession/user-input/user_input.swift: exit 1 means real user input was seen; exit 2
    // means the event tap could not be created (the harness cannot observe input at all).
    for (code, class, exit) in [
        (1, "environment", glance_gate::verdict::EXIT_ENVIRONMENT),
        (2, "harness", glance_gate::verdict::EXIT_HARNESS),
    ] {
        let away = away_plan();
        let mut executor = FakeExecutor::default().with_execution(FakeExecution::fail(code));
        let report = run(
            &away.plan,
            &mut executor,
            &mut VirtualClock::default(),
            &mut ScriptedGuard::healthy(),
            &mut RecordingJournal::default(),
        );
        assert_eq!(report.stages[0].stage_id, "away.quiet");
        let verdict = match &report.stages[0].status {
            glance_gate::verdict::StageOutcome::Fail { verdict } => verdict.class_name(),
            other => panic!("exit {code} is a failure: {other:?}"),
        };
        assert_eq!(verdict, class, "exit {code}");
        assert_eq!(report.exit_code, exit, "exit {code}");
    }
}
