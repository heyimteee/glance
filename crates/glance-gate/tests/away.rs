//! Away-mode tests at the gate runner's interface: the plan is pure, so the order, estimates,
//! approval rules and the preparation contract are checked on Linux without a Mac.

mod support;

use std::path::PathBuf;

use glance_gate::away::{
    AwayFacts, AwayRequest, AwaySettings, REAL_CURSOR_MIN_ROUNDS, REAL_CURSOR_ROUND_MS,
    REAL_CURSOR_ROUNDS, diagnostic_plan, plan_away,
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
        settings_open_mb: "28.0".to_owned(),
        settings_closed_mb: "24.4".to_owned(),
    }
}

fn settings() -> AwaySettings {
    AwaySettings {
        out_dir: PathBuf::from("/tmp/glance-away"),
        prepared_dir: PathBuf::from("/tmp/glance-prepared"),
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
fn the_away_order_is_the_documented_order() {
    let away = away_plan();
    assert_eq!(
        ids(&away),
        vec![
            "away.quiet",
            "away.focus.start",
            "away.focusprobe.start",
            "away.settings.visible",
            "away.settings.check",
            "away.settings.compare",
            "away.settings.compare.check",
            "away.window-order",
            "away.real.current",
            "away.real.check",
            "away.oracle",
            "away.peer.tie",
            "away.fidelity.visible",
            "away.hidden.copy",
            "away.focusprobe.mid",
            "away.evidence",
            "away.focus.end",
            "away.focusprobe.end",
            "away.front.check",
            "away.current.check",
            "away.record.calibration",
            "away.final",
        ]
    );
    assert_eq!(away.plan.mode, Mode::Away);
    assert_eq!(
        away.plan
            .stages
            .iter()
            .find(|planned| planned.stage.tier == Tier::Visible)
            .map(|planned| planned.stage.id.as_str()),
        Some("away.settings.visible"),
        "Settings latency is the first visible stage"
    );
}

#[test]
fn the_old_build_rounds_and_the_hidden_settings_gate_are_gone_from_the_away_plan() {
    let away = away_plan();
    let ids = ids(&away);
    for gone in [
        "away.reg154.rounds",
        "away.reg154.check",
        "away.settings.hidden",
        "away.settings.hidden.check",
        "away.settings.memory",
        "away.hidden.chain",
        "away.real.build",
        "away.real.install",
        "away.peer.build",
    ] {
        assert!(
            !ids.contains(&gone),
            "{gone} must not run while the user is away"
        );
    }
    assert!(
        away.plan.deferred.is_empty(),
        "the preparation solves every deferred entry: {:?}",
        away.plan.deferred
    );
}

#[test]
fn the_real_cursor_keeps_ten_rounds_and_the_dry_run_says_so() {
    assert_eq!(
        AwaySettings::default().real_cursor_rounds,
        REAL_CURSOR_ROUNDS
    );
    assert_eq!(REAL_CURSOR_ROUNDS, 10);

    let away = away_plan();
    let stage = away
        .plan
        .stage("away.real.current")
        .expect("real-cursor stage");
    let args = stage.stage.action.command_args();
    assert!(
        args.windows(2).any(|pair| pair == ["--runs", "10"]),
        "{args:?}"
    );
    assert!(
        args.windows(2)
            .any(|pair| pair[0] == "--report-out" && pair[1].ends_with("real-current-report.txt")),
        "the report path is explicit, not a /tmp copy: {args:?}"
    );

    // The default write carries its rounds explicitly to the calibration record.
    let record = away
        .plan
        .stage("away.record.calibration")
        .expect("calibration record stage");
    let record_args = record.stage.action.command_args();
    assert!(
        record_args
            .windows(2)
            .any(|pair| pair == ["--real-cursor-rounds", "10"]),
        "{record_args:?}"
    );

    let mut fewer = request();
    fewer.settings.real_cursor_rounds = 2;
    assert!(matches!(
        plan_away(&host(HostOs::MacOs), &fewer).expect_err("fewer rounds"),
        PlanError::RealCursorRoundsTooFew {
            rounds: 2,
            minimum: 3
        }
    ));
    assert_eq!(REAL_CURSOR_MIN_ROUNDS, 3);
}

#[test]
fn three_rounds_is_an_explicit_switch_that_flows_to_the_record() {
    // #164: default strictly 10; --real-cursor-rounds 3 is the explicit switch and
    // flows to both the real-cursor stage and the calibration write.
    assert_eq!(REAL_CURSOR_ROUNDS, 10);
    assert_eq!(AwaySettings::default().real_cursor_rounds, 10);

    let mut req = request();
    req.settings.real_cursor_rounds = 3;
    let away = plan_away(&host(HostOs::MacOs), &req).expect("three-round plan");
    assert_eq!(away.settings.real_cursor_rounds, 3);

    let real = away
        .plan
        .stage("away.real.current")
        .expect("real-cursor stage");
    let args = real.stage.action.command_args();
    assert!(
        args.windows(2).any(|pair| pair == ["--runs", "3"]),
        "{args:?}"
    );
    assert_eq!(real.stage.cost_ms, 3 * REAL_CURSOR_ROUND_MS);

    let record = away
        .plan
        .stage("away.record.calibration")
        .expect("calibration record stage");
    let record_args = record.stage.action.command_args();
    assert!(
        record_args
            .windows(2)
            .any(|pair| pair == ["--real-cursor-rounds", "3"]),
        "{record_args:?}"
    );
    assert!(
        record_args
            .iter()
            .any(|arg| arg.ends_with("vsession-calibration.py")),
        "{record_args:?}"
    );

    let evidence = away
        .plan
        .stage("away.evidence")
        .expect("calibration evidence stage");
    let evidence_args = evidence.stage.action.command_args();
    assert!(
        evidence_args
            .windows(2)
            .any(|pair| pair == ["--real-cursor-rounds", "3"]),
        "{evidence_args:?}"
    );

    let final_stage = away
        .plan
        .stage("away.final")
        .expect("final release-gate stage");
    let final_cmd = final_stage.stage.action.command().expect("final command");
    assert_eq!(
        final_cmd
            .env
            .get("GLANCE_REAL_CURSOR_ROUNDS")
            .map(String::as_str),
        Some("3")
    );
}

#[test]
fn the_estimate_includes_the_quiet_window_and_the_ten_rounds() {
    let away = away_plan();
    assert_eq!(away.settings.quiet_seconds, 30);
    assert!(
        away.estimate_ms >= 30_000 + 10 * 23_800,
        "quiet and ten real-cursor rounds are in the estimate: {}",
        away.estimate_ms
    );
}

#[test]
fn gate_settings_is_told_the_wait_is_done_and_gets_the_exact_app_pid_path() {
    let away = away_plan();
    let visible = away
        .plan
        .stage("away.settings.visible")
        .expect("settings stage");
    let args = visible.stage.action.command_args();
    assert!(args.iter().any(|arg| arg == "--quiet-done"), "{args:?}");
    assert!(
        !args.iter().any(|arg| arg == "--idle-floor"),
        "the caller waited; gate-settings must not wait again: {args:?}"
    );
    let command = visible.stage.action.command().expect("command");
    assert_eq!(
        command.env.get("GLANCE_GATE_APP_PID").map(String::as_str),
        Some("/tmp/glance-away/settings-app-pid")
    );
    assert_eq!(
        command.env.get("GLANCE_GATE_APP").map(String::as_str),
        Some("/Users/test/dev/glance-v13/t84/dist/Glance.app")
    );
}

#[test]
fn the_visible_memory_stage_is_the_new_visible_only_final_entry_point() {
    let away = away_plan();
    let final_stage = away.plan.stage("away.final").expect("final stage");
    let args = final_stage.stage.action.command_args();
    assert!(args.windows(1).any(|pair| pair == ["--final"]), "{args:?}");
    assert!(
        args.windows(1).any(|pair| pair == ["--visible-only"]),
        "{args:?}"
    );
    assert!(
        args.windows(2)
            .any(|pair| pair[0] == "--user-approved-away" && pair[1] == "the user said away"),
        "{args:?}"
    );
    let command = final_stage.stage.action.command().expect("command");
    assert!(
        command.env.contains_key("GLANCE_GATE_BIN"),
        "the final script requires the proved binary path"
    );
    assert!(final_stage.stage.certification);
}

#[test]
fn the_window_order_stage_runs_the_tool_compiled_beforehand() {
    let away = away_plan();
    let stage = away.plan.stage("away.window-order").expect("window order");
    let command = stage.stage.action.command().expect("command");
    assert_eq!(command.program, "/tmp/glance-prepared/settings-level-order");
    assert!(
        command
            .args
            .windows(2)
            .any(|pair| pair[0] == "--app" && pair[1].ends_with("Glance.app")),
        "{:?}",
        command.args
    );
    assert!(
        stage
            .stage
            .inputs
            .iter()
            .any(|input| matches!(input, glance_gate::stage::Input::Script(path) if path == "scripts/settings-level-order.swift"))
    );
}

#[test]
fn the_comparison_and_record_are_real_stages_after_the_visible_half() {
    let away = away_plan();
    let evidence = away.plan.stage("away.evidence").expect("evidence");
    let command = evidence.stage.action.command().expect("command");
    assert!(command.program == "python3");
    assert!(
        command
            .args
            .iter()
            .any(|arg| arg.ends_with("vsession-calibration-evidence.py")),
        "{:?}",
        command.args
    );
    assert!(evidence.stage.certification);
    let record = away.plan.stage("away.record.calibration").expect("record");
    assert!(record.stage.certification);
    assert_eq!(
        record.stage.storable,
        glance_gate::stage::Storable::Unstorable {
            reason: "writes the release record; always re-run".to_owned()
        }
    );
}

#[test]
fn a_diagnostic_plan_never_writes_the_record_or_the_final_verdict() {
    let away = away_plan();
    let diagnostic = diagnostic_plan(&away.plan);
    let ids: Vec<&str> = diagnostic
        .stages
        .iter()
        .map(|planned| planned.stage.id.as_str())
        .collect();
    assert!(!ids.contains(&"away.record.calibration"));
    assert!(!ids.contains(&"away.final"));
    assert!(!ids.contains(&"away.evidence"));
    assert!(
        diagnostic
            .deferred
            .iter()
            .any(|entry| entry.stage.id == "away.diagnostic.certification")
    );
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
fn the_quiet_setting_defaults_to_30_seconds_and_keeps_the_approved_floor() {
    assert_eq!(AwaySettings::default().quiet_seconds, 30);

    let mut req = request();
    req.settings.quiet_seconds = 29;
    assert!(matches!(
        plan_away(&host(HostOs::MacOs), &req).expect_err("too short"),
        PlanError::QuietWindowTooShort { .. }
    ));

    req.settings.quiet_seconds = 30;
    assert!(plan_away(&host(HostOs::MacOs), &req).is_ok());
}

#[test]
fn a_fact_needed_by_todays_tools_is_refused_instead_of_silently_defaulted() {
    let mut req = request();
    req.facts.app_code_sha256.clear();
    assert_eq!(
        plan_away(&host(HostOs::MacOs), &req).expect_err("app sha"),
        PlanError::MissingFact("app code sha256")
    );
    let mut req = request();
    req.facts.settings_open_mb.clear();
    assert_eq!(
        plan_away(&host(HostOs::MacOs), &req).expect_err("ceiling"),
        PlanError::MissingFact("Settings open ceiling")
    );
}

#[test]
fn an_unknown_app_commit_is_refused_as_a_missing_fact() {
    // Finding 7: "unknown" is a placeholder, not a commit. A real run must refuse it before the
    // user's app is touched instead of failing at the final stage.
    for value in ["unknown", "UNKNOWN", "  unknown  "] {
        let mut req = request();
        req.facts.app_commit = value.to_owned();
        assert_eq!(
            plan_away(&host(HostOs::MacOs), &req).expect_err(value),
            PlanError::MissingFact("app commit"),
            "{value:?}"
        );
    }
    let mut req = request();
    req.facts.app_commit.clear();
    assert_eq!(
        plan_away(&host(HostOs::MacOs), &req).expect_err("empty"),
        PlanError::MissingFact("app commit")
    );
}

#[test]
fn a_dry_run_does_not_require_mac_facts_but_names_them() {
    let mut req = request();
    req.require_facts = false;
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
    let window = away.plan.stage("away.window-order").expect("window order");
    assert_eq!(window.stage.tier, Tier::Visible);
    assert_eq!(window.stage.exclusivity, Exclusivity::VISIBLE);
    let real = away.plan.stage("away.real.current").expect("real cursor");
    assert_eq!(real.stage.tier, Tier::RealCursor);
    let quiet = away.plan.stage("away.quiet").expect("quiet");
    assert_eq!(quiet.stage.tier, Tier::Hidden);
    assert_eq!(quiet.stage.exclusivity, Exclusivity::HIDDEN);
}

#[test]
fn an_approval_older_than_sixty_minutes_is_refused_for_a_real_plan() {
    let mut req = request();
    req.now_ms = 1_766_000_000_000 + 60 * 60 * 1_000 + 1;
    assert!(matches!(
        plan_away(&host(HostOs::MacOs), &req).expect_err("stale"),
        PlanError::ApprovalStale { .. }
    ));
    req.now_ms = 1_766_000_000_000 + 60 * 60 * 1_000;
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
        assert!(
            !stage.stage.storable.is_storable(),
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
}

#[test]
fn the_plan_creates_the_directories_the_away_stages_write() {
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
        temp.join("root/tools/vsession/build"),
    ] {
        assert!(
            declared.contains(&needed.to_string_lossy().as_ref()),
            "the plan must create {needed:?}: {declared:?}"
        );
    }
    assert!(
        !declared
            .iter()
            .any(|path| path.ends_with("settings-hidden") || path.ends_with("reg154-data")),
        "the removed stages do not create directories: {declared:?}"
    );
    glance_gate::away::create_artifact_dirs(&away.plan).expect("create the declared directories");
    assert!(temp.join("out/current-data").is_dir());
    assert!(temp.join("root/tools/vsession/build").is_dir());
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

#[test]
fn the_detached_start_uses_nohup_and_drops_the_parent_only_flag() {
    let args = vec![
        "run".to_owned(),
        "--mode".to_owned(),
        "away".to_owned(),
        "--detach".to_owned(),
    ];
    let argv = glance_gate::away::detach_argv(std::path::Path::new("/bin/glance-gate"), &args);
    assert_eq!(
        argv,
        vec![
            "/bin/glance-gate".to_owned(),
            "run".to_owned(),
            "--mode".to_owned(),
            "away".to_owned()
        ]
    );
    assert_eq!(glance_gate::away::NOHUP, "/usr/bin/nohup");
}

#[test]
fn the_settings_comparison_runs_against_the_prepared_hidden_evidence() {
    let away = away_plan();
    let compare = away
        .plan
        .stage("away.settings.compare")
        .expect("Settings comparison");
    let command = compare.stage.action.command().expect("command");
    assert!(
        command
            .args
            .iter()
            .any(|arg| arg.ends_with("vsession-settings-compare.py")),
        "{:?}",
        command.args
    );
    for (flag, suffix) in [
        ("--visible", "settings-visible.log"),
        ("--hidden", "settings-hidden/gate.log"),
        ("--hidden-load", "settings-hidden/load.log"),
        ("--hidden-summary", "settings-hidden/summary.json"),
    ] {
        let value = command
            .args
            .windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1].as_str())
            .unwrap_or_else(|| panic!("{flag} is missing from {:?}", command.args));
        assert!(value.ends_with(suffix), "{flag}={value}");
        if flag != "--visible" {
            assert!(value.contains("prepared"), "{flag}={value}");
        }
    }
    assert_eq!(compare.stage.allowed_exit_codes, vec![75]);
    let check = away
        .plan
        .stage("away.settings.compare.check")
        .expect("comparison contract check");
    assert!(matches!(
        check.stage.action,
        glance_gate::stage::Action::Check {
            check: glance_gate::stage::ArtifactCheck::SettingsCompareDeferred { .. }
        }
    ));
}

#[test]
fn no_visible_measurement_runs_with_the_settings_level_override() {
    let away = away_plan();
    for id in ["away.settings.visible", "away.window-order", "away.final"] {
        let command = away
            .plan
            .stage(id)
            .unwrap_or_else(|| panic!("{id}"))
            .stage
            .action
            .command()
            .expect("command");
        assert!(
            !command.env.contains_key("GLANCE_SETTINGS_ABOVE_DISCORD"),
            "{id} must test the shipped window levels"
        );
        assert!(
            !command.env.contains_key("GLANCE_PEER_LEVEL"),
            "{id} must not pin the peer level"
        );
    }
    // The harness-only stages keep the old bundle's environment; they test the harness
    // placement, not the shipped Settings levels.
    for id in [
        "away.real.current",
        "away.oracle",
        "away.peer.tie",
        "away.fidelity.visible",
    ] {
        let command = away
            .plan
            .stage(id)
            .unwrap_or_else(|| panic!("{id}"))
            .stage
            .action
            .command()
            .expect("command");
        assert!(
            command.env.contains_key("GLANCE_REAL_INPUT_ABOVE_USER")
                || command.env.contains_key("GLANCE_PEER_LEVEL"),
            "{id} keeps the harness environment"
        );
    }
}

#[test]
fn a_stage_host_swaps_certification_for_the_paired_ab_and_keeps_every_other_away_stage() {
    let console = away_plan();
    let mut stage_host = host(HostOs::MacOs);
    stage_host.profile = glance_gate::plan::HostProfile::Stage;
    let staged = plan_away(&stage_host, &request()).expect("stage away plan");
    assert!(staged.plan.stage("away.quiet").is_none());
    let mut expected: Vec<&str> = ids(&console)
        .into_iter()
        .filter(|id| !matches!(*id, "away.quiet" | "away.record.calibration" | "away.final"))
        .chain(["away.settings.ab"])
        .collect();
    let mut got = ids(&staged);
    expected.sort_unstable();
    got.sort_unstable();
    assert_eq!(got, expected);
}

#[test]
fn only_a_stage_host_judges_settings_timing_relatively() {
    use glance_gate::stage::ArtifactCheck;
    let relative = |plan: &glance_gate::away::AwayPlan| match &plan
        .plan
        .stage("away.settings.check")
        .expect("check")
        .stage
        .action
    {
        glance_gate::stage::Action::Check {
            check:
                ArtifactCheck::SettingsVerdict {
                    relative_timing, ..
                },
            ..
        } => *relative_timing,
        other => panic!("unexpected action {other:?}"),
    };
    assert!(!relative(&away_plan()));
    let mut stage_host = host(HostOs::MacOs);
    stage_host.profile = glance_gate::plan::HostProfile::Stage;
    assert!(relative(
        &plan_away(&stage_host, &request()).expect("stage plan")
    ));
}
