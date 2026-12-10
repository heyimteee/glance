//! Away runner tests: the user's Glance lifecycle, guard stops, signals, exact process cleanup
//! and the no-retry rule, all against a fake executor, guard, clock and user-app seam.

mod support;

use std::path::PathBuf;

use glance_gate::away::{AwayFacts, AwayReport, AwayRun, run_away};
use glance_gate::executor::StopMode;
use glance_gate::guard::WatcherHealth;
use glance_gate::plan::{AwayApproval, HostOs, Mode, Plan, Request, StageTable, plan};
use glance_gate::run::run;
use glance_gate::stage::{Phase, Tier};
use glance_gate::user_app::{
    RunningUserGlance, UserGlance, UserGlanceError, UserGlancePlan, UserGlanceState,
    plan_user_glance, quit_command, reopen_command,
};
use glance_gate::verdict::{EXIT_ENVIRONMENT, EXIT_HARNESS, EXIT_PRODUCT, StageOutcome, Verdict};

use support::{
    FakeExecution, FakeExecutor, FakeUserGlance, RecordingJournal, ScriptedGuard, VirtualClock,
    healthy, host, stage,
};

fn approval() -> AwayApproval {
    AwayApproval::new_at("the user said away", 1_766_000_000_000).expect("approval")
}

fn away_plan(stages: Vec<glance_gate::stage::Stage>) -> Plan {
    plan(
        &StageTable {
            preflight: Vec::new(),
            stages,
            deferred: Vec::new(),
        },
        &Request {
            mode: Mode::Away,
            approval: Some(approval()),
            run_id: "away".to_owned(),
        },
        &host(HostOs::MacOs),
    )
    .expect("away plan")
}

fn run_with(
    plan: &Plan,
    executor: &mut FakeExecutor,
    clock: &mut VirtualClock,
    guard: &mut ScriptedGuard,
    user: &mut FakeUserGlance,
) -> AwayReport {
    let approval = approval().allowing_quitting_user_glance();
    run_with_approval(plan, &approval, executor, clock, guard, user)
}

fn run_with_approval(
    plan: &Plan,
    approval: &AwayApproval,
    executor: &mut FakeExecutor,
    clock: &mut VirtualClock,
    guard: &mut ScriptedGuard,
    user: &mut FakeUserGlance,
) -> AwayReport {
    run_away(
        AwayRun {
            plan,
            approval,
            facts: AwayFacts::default(),
            out_dir: std::path::PathBuf::from("/tmp/glance-away-test"),
            estimate_ms: 0,
            now_ms: 1_766_000_000_000,
            diagnostic: false,
            watch: None,
        },
        executor,
        clock,
        guard,
        &mut RecordingJournal::default(),
        user,
    )
}

fn production_glance() -> RunningUserGlance {
    RunningUserGlance {
        pid: 4242,
        executable: PathBuf::from("/Applications/Glance.app/Contents/MacOS/Glance"),
    }
}

fn temp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "glance-gate-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

#[test]
fn the_watch_state_names_the_app_bundle_for_an_away_run() {
    // Finding 2: the helper's liveness prefix and `open -g -a` take a bundle. The away runner
    // must write the bundle it quit, not the executable inside it.
    let out = temp_dir("watch-reopen");
    let mut watch = glance_gate::watch::Watch::create(&out, std::process::id(), out.join("watch"))
        .expect("watch state");
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));
    let mut user = FakeUserGlance::running(production_glance());
    let approval = approval().allowing_quitting_user_glance();
    let report = run_away(
        AwayRun {
            plan: &plan,
            approval: &approval,
            facts: AwayFacts::default(),
            out_dir: out.clone(),
            estimate_ms: 0,
            now_ms: 1_766_000_000_000,
            diagnostic: false,
            watch: Some(&mut watch),
        },
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
        &mut user,
    );
    assert_eq!(report.report.verdict, Verdict::pass());
    let state: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(out.join("watch-state.json")).expect("state"),
    )
    .expect("json");
    assert_eq!(
        state["app"], "/Applications/Glance.app",
        "the watch state must name the bundle, not .../Contents/MacOS/Glance"
    );
    drop(std::fs::remove_dir_all(&out));
}

#[test]
fn the_user_glance_policy_refuses_a_production_app_without_explicit_permission() {
    let state = UserGlanceState::Running(production_glance());
    let error = plan_user_glance(&state, &approval()).expect_err("needs permission");
    assert!(error.environment);
    assert!(error.message.contains("/Applications"));
    assert!(error.message.contains("allow"));
}

#[test]
fn the_user_glance_policy_quits_only_when_the_approval_allows_it() {
    let state = UserGlanceState::Running(production_glance());
    let allowed = approval().allowing_quitting_user_glance();
    assert_eq!(
        plan_user_glance(&state, &allowed).expect("allowed"),
        UserGlancePlan::QuitAndReopen
    );
    assert_eq!(
        plan_user_glance(&UserGlanceState::NotRunning, &allowed).expect("not running"),
        UserGlancePlan::Leave
    );
    assert_eq!(
        plan_user_glance(
            &UserGlanceState::Running(RunningUserGlance {
                pid: 7,
                executable: PathBuf::from(
                    "/Users/teee/dev/glance/t84/dist/Glance.app/Contents/MacOS/Glance"
                ),
            }),
            &approval()
        )
        .expect("dev app"),
        UserGlancePlan::Leave
    );
}

#[test]
fn a_glance_production_instance_is_quit_and_reopened_by_its_bundle() {
    // The installed executable is GlanceProduction; its pid is quit exactly and its bundle
    // (`/Applications/Glance.app`) is what the background reopen names.
    let running = RunningUserGlance {
        pid: 35449,
        executable: PathBuf::from("/Applications/Glance.app/Contents/MacOS/GlanceProduction"),
    };
    let state = UserGlanceState::Running(running.clone());
    let allowed = approval().allowing_quitting_user_glance();
    assert_eq!(
        plan_user_glance(&state, &allowed).expect("allowed"),
        UserGlancePlan::QuitAndReopen
    );
    assert_eq!(quit_command(&running).args, vec!["35449"]);
    assert_eq!(
        reopen_command(&running).args,
        vec!["-g", "-a", "/Applications/Glance.app"]
    );
    assert_eq!(
        running.app_bundle(),
        Some(PathBuf::from("/Applications/Glance.app"))
    );
}

#[test]
fn the_polite_quit_and_background_reopen_never_use_a_kill() {
    let running = production_glance();
    let quit = quit_command(&running);
    let reopen = reopen_command(&running);
    assert!(!quit.program.contains("kill"));
    assert!(!quit.args.iter().any(|arg| arg.contains("kill")));
    assert!(!quit.program.contains("osascript"));
    assert_eq!(
        quit.args,
        vec!["4242"],
        "the NSRunningApplication helper gets the exact pid"
    );
    assert!(quit.program.ends_with("quit-glance"));
    assert_eq!(reopen.program, "/usr/bin/open");
    assert!(
        reopen.args.iter().any(|arg| arg == "-g"),
        "background reopen"
    );
}

#[test]
fn a_production_glance_without_permission_stops_before_any_stage_or_quit() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default();
    let mut user = FakeUserGlance::running(production_glance());
    let report = run_with_approval(
        &plan,
        &approval(),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert!(report.report.verdict.is_environment());
    assert_eq!(report.report.exit_code, EXIT_ENVIRONMENT);
    assert_eq!(executor.start_priority.len(), 0);
    assert_eq!(user.quit_calls, 0);
    assert_eq!(user.reopen_calls, 0);
}

#[test]
fn a_running_production_glance_is_quit_and_reopened_on_a_pass() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));
    let mut user = FakeUserGlance::running(production_glance());
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert_eq!(report.report.verdict, Verdict::pass());
    assert_eq!(user.quit_calls, 1);
    assert_eq!(user.reopen_calls, 1);
    assert_eq!(user.quit_pids, vec![4242]);
    assert_eq!(user.reopen_pids, vec![4242]);
    assert_eq!(executor.cleanup_calls, 1);
    assert_eq!(executor.session_stop_calls.len(), 1);
}

#[test]
fn a_product_failure_still_reopens_the_users_glance() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::fail(1));
    let mut user = FakeUserGlance::running(production_glance());
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert_eq!(report.report.exit_code, EXIT_PRODUCT);
    assert_eq!(user.reopen_calls, 1);
    assert_eq!(executor.cleanup_calls, 1);
}

#[test]
fn a_discord_guard_stop_is_environment_stops_our_process_and_reopens_glance() {
    let mut snapshot = healthy();
    snapshot.discord_process = Some(77);
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default();
    let mut user = FakeUserGlance::running(production_glance());
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::with_samples(vec![snapshot]),
        &mut user,
    );
    assert!(report.report.verdict.is_environment());
    assert_eq!(report.report.exit_code, EXIT_ENVIRONMENT);
    assert_eq!(executor.start_priority.len(), 0);
    assert_eq!(executor.cleanup_calls, 1);
    assert_eq!(executor.session_stop_calls.len(), 0);
    assert_eq!(user.inspect_calls, 0, "the app is not even inspected");
    assert_eq!(user.quit_calls, 0);
    assert_eq!(user.reopen_calls, 0);
}

#[test]
fn a_signal_interrupt_is_environment_stops_the_exact_stage_and_reopens_glance() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor {
        interrupt_once: Some(glance_gate::executor::Interrupt::new(15)),
        interrupt_after_calls: 3,
        ..FakeExecutor::default()
    }
    .with_execution(FakeExecution {
        output: String::new(),
        exit: glance_gate::executor::ExitStatus::success(0),
        running_polls: 70,
    });
    let mut user = FakeUserGlance::running(production_glance());
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert!(report.report.verdict.is_environment());
    assert_eq!(report.report.exit_code, EXIT_ENVIRONMENT);
    assert_eq!(executor.stop_calls.len(), 1);
    assert_eq!(executor.stop_calls[0].0.pid, 100);
    assert_eq!(executor.stop_calls[0].1, StopMode::ProcessGroup);
    assert_eq!(executor.cleanup_calls, 1);
    assert_eq!(executor.session_stop_calls.len(), 1);
    assert_eq!(user.reopen_calls, 1);
    assert!(
        report
            .report
            .stages
            .last()
            .map(|stage| matches!(
                stage.status,
                glance_gate::verdict::StageOutcome::Fail { .. }
            ))
            .unwrap_or(false),
        "the interrupted stage is recorded as an environment result, not a pass"
    );
}

#[test]
fn a_not_running_user_glance_is_never_opened() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));
    let mut user = FakeUserGlance::not_running();
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert_eq!(report.report.verdict, Verdict::pass());
    assert_eq!(user.inspect_calls, 1);
    assert_eq!(user.quit_calls, 0);
    assert_eq!(user.reopen_calls, 0);
}

#[test]
fn a_dev_glance_is_left_untouched() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));
    let mut user = FakeUserGlance::running(RunningUserGlance {
        pid: 8,
        executable: PathBuf::from(
            "/Users/teee/dev/glance/t84/dist/Glance.app/Contents/MacOS/Glance",
        ),
    });
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert_eq!(report.report.verdict, Verdict::pass());
    assert_eq!(user.quit_calls, 0);
    assert_eq!(user.reopen_calls, 0);
}

#[test]
fn a_slow_quit_that_finishes_late_reopens_the_users_glance() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default();
    let mut user = FakeUserGlance::running(production_glance());
    user.quit_error = Some(UserGlanceError::environment(
        "Glance did not quit within 6 s",
    ));
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert!(report.report.verdict.is_environment());
    assert_eq!(executor.start_priority.len(), 0);
    assert_eq!(
        user.reopen_calls, 1,
        "a quit that finished late must still reopen"
    );
    assert_eq!(report.restore_failure, None);
}

#[test]
fn a_quit_that_leaves_glance_running_is_left_alone() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default();
    let mut user = FakeUserGlance::running(production_glance());
    user.quit_error = Some(UserGlanceError::environment("Glance is still running"));
    user.quit_leaves_running = true;
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert!(report.report.verdict.is_environment());
    assert_eq!(
        user.reopen_calls, 0,
        "a reopen event on a running app can show a window"
    );
    assert!(
        report
            .user_glance
            .iter()
            .any(|note| note.contains("still running"))
    );
}

#[test]
fn a_failed_reopen_turns_a_pass_into_a_harness_failure() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));
    let mut user = FakeUserGlance::running(production_glance());
    user.reopen_error = Some(UserGlanceError::harness("open failed"));
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert_eq!(report.report.exit_code, EXIT_HARNESS);
    assert_eq!(report.report.verdict.class_name(), "harness");
}

#[test]
fn the_away_runner_never_retries_a_failed_stage() {
    let plan = away_plan(vec![
        stage("first", Tier::Visible, Phase::Normal, 5, 100),
        stage("second", Tier::Visible, Phase::Normal, 4, 100),
    ]);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::fail(5));
    let mut user = FakeUserGlance::not_running();
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert_eq!(report.report.stages.len(), 1);
    assert_eq!(executor.start_priority.len(), 1);
}

#[test]
fn the_production_guard_requires_the_hidden_watcher_only_for_hidden_mode() {
    // Away mode is visible-guarded even for a hidden-tier stage, so a healthy watcher is
    // refused exactly as it is for any visible stage.
    let mut snapshot = healthy();
    snapshot.hidden_watcher = WatcherHealth::Healthy;
    let plan = away_plan(vec![stage("hidden", Tier::Hidden, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default();
    let report = run(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::with_samples(vec![snapshot]),
        &mut RecordingJournal::default(),
    );
    assert!(report.verdict.is_environment(), "{:?}", report.verdict);
    assert_eq!(executor.start_priority.len(), 0);
}

#[test]
fn a_check_stage_records_typed_findings_instead_of_process_output() {
    let mut check = stage("check", Tier::Visible, Phase::Normal, 5, 100);
    check.action = glance_gate::stage::Action::Check {
        check: glance_gate::stage::ArtifactCheck::Contains {
            path: "report.txt".to_owned(),
            needles: vec!["REAL_SUMMARY".to_owned()],
        },
    };
    let plan = away_plan(vec![check]);
    let mut executor = FakeExecutor {
        check_findings: vec![glance_gate::checks::CheckFinding {
            warn: false,
            id: "current_report_present".to_owned(),
            ok: true,
            detail: "REAL_SUMMARY present".to_owned(),
        }],
        ..FakeExecutor::default()
    };
    let mut user = FakeUserGlance::not_running();
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert_eq!(report.report.verdict, Verdict::pass());
    assert_eq!(report.report.stages[0].checks.len(), 1);
    assert_eq!(
        report.report.stages[0].checks[0].id,
        "current_report_present"
    );
    assert_eq!(executor.start_priority.len(), 0);
}

#[test]
fn a_check_stage_that_reads_no_file_never_starts_a_process() {
    let mut check = stage("check", Tier::Visible, Phase::Normal, 5, 100);
    check.action = glance_gate::stage::Action::Check {
        check: glance_gate::stage::ArtifactCheck::Contains {
            path: "missing.txt".to_owned(),
            needles: Vec::new(),
        },
    };
    let plan = away_plan(vec![check]);
    let mut executor = FakeExecutor::default();
    executor.check_error = Some(glance_gate::executor::ExecutorError::new(
        "missing.txt: not found",
    ));
    let mut user = FakeUserGlance::not_running();
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert_eq!(report.report.exit_code, EXIT_HARNESS);
    assert_eq!(executor.start_priority.len(), 0);
}

#[test]
fn an_away_stage_that_needs_the_watcher_is_not_blocked_by_a_missing_watcher() {
    let mut snapshot = healthy();
    snapshot.hidden_watcher = WatcherHealth::NotRequired;
    let plan = away_plan(vec![stage("hidden", Tier::Hidden, Phase::Normal, 5, 100)]);
    let report = run(
        &plan,
        &mut FakeExecutor::default().with_execution(FakeExecution::pass("")),
        &mut VirtualClock::default(),
        &mut ScriptedGuard::with_samples(vec![snapshot]),
        &mut RecordingJournal::default(),
    );
    assert_eq!(report.verdict, Verdict::pass());
}

#[test]
fn away_mode_is_visible_guarded_even_for_a_hidden_tier_stage() {
    let mut snapshot = healthy();
    snapshot.microphone = glance_gate::guard::DeviceUse::InUse;
    let plan = away_plan(vec![stage("hidden", Tier::Hidden, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default();
    let report = run(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::with_samples(vec![snapshot]),
        &mut RecordingJournal::default(),
    );
    assert!(report.verdict.is_environment());
    assert_eq!(executor.start_priority.len(), 0);
}

#[test]
fn the_clock_is_virtual_and_the_away_report_keeps_the_estimate() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));
    let mut clock = VirtualClock::default();
    let mut user = FakeUserGlance::not_running();
    let report = run_away(
        AwayRun {
            plan: &plan,
            approval: &approval(),
            facts: AwayFacts::default(),
            out_dir: std::path::PathBuf::from("/tmp/glance-away-test"),
            estimate_ms: 123_000,
            now_ms: 1_766_000_000_000,
            diagnostic: false,
            watch: None,
        },
        &mut executor,
        &mut clock,
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
        &mut user,
    );
    assert_eq!(report.estimate_ms, 123_000);
    assert!(clock.sleeps.contains(&50));
}

#[test]
fn the_user_app_seam_is_small_enough_for_a_fake() {
    let mut fake = FakeUserGlance::not_running();
    assert!(fake.inspect().is_ok());
    let _ = &mut fake as &mut dyn UserGlance;
}

#[test]
fn every_guard_condition_refuses_before_the_users_glance_is_quit() {
    for snapshot in [
        glance_gate::guard::GuardSnapshot {
            discord_process: Some(9),
            ..healthy()
        },
        glance_gate::guard::GuardSnapshot {
            microphone: glance_gate::guard::DeviceUse::InUse,
            ..healthy()
        },
        glance_gate::guard::GuardSnapshot {
            camera: glance_gate::guard::DeviceUse::InUse,
            ..healthy()
        },
        glance_gate::guard::GuardSnapshot {
            screen_locked: true,
            ..healthy()
        },
        glance_gate::guard::GuardSnapshot {
            video_playing: true,
            ..healthy()
        },
        glance_gate::guard::GuardSnapshot {
            real_input_since_last: true,
            ..healthy()
        },
    ] {
        let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
        let mut executor = FakeExecutor::default();
        let mut user = FakeUserGlance::running(production_glance());
        let report = run_with(
            &plan,
            &mut executor,
            &mut VirtualClock::default(),
            &mut ScriptedGuard::with_samples(vec![snapshot]),
            &mut user,
        );
        assert!(report.report.verdict.is_environment());
        assert_eq!(report.report.exit_code, EXIT_ENVIRONMENT);
        assert_eq!(executor.start_priority.len(), 0);
        assert_eq!(executor.cleanup_calls, 1);
        assert_eq!(user.inspect_calls, 0);
        assert_eq!(user.quit_calls, 0);
        assert_eq!(user.reopen_calls, 0);
    }
}

#[test]
fn a_guard_stop_during_an_away_stage_reopens_the_users_glance() {
    let mut during = healthy();
    during.real_input_since_last = true;
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution {
        output: String::new(),
        exit: glance_gate::executor::ExitStatus::success(0),
        running_polls: 100,
    });
    let mut user = FakeUserGlance::running(production_glance());
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::with_samples(vec![healthy(), healthy(), during]),
        &mut user,
    );
    assert!(report.report.verdict.is_environment());
    assert_eq!(executor.stop_calls.len(), 1);
    assert_eq!(executor.cleanup_calls, 1);
    assert_eq!(executor.session_stop_calls.len(), 1);
    assert_eq!(user.reopen_calls, 1);
}

#[test]
fn a_warn_only_stage_is_reported_and_does_not_stop_the_run() {
    let mut warn = stage("peer", Tier::Visible, Phase::Normal, 3, 100);
    warn.warn_only = true;
    warn.order = Some(1);
    let mut after = stage("after", Tier::Visible, Phase::Normal, 2, 100);
    after.order = Some(2);
    let plan = away_plan(vec![warn, after]);
    let mut executor = FakeExecutor::default()
        .with_execution(FakeExecution::fail(3))
        .with_execution(FakeExecution::pass(""));
    let mut user = FakeUserGlance::not_running();
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert_eq!(report.report.exit_code, 0);
    assert!(
        !report.certified,
        "this hand-built plan has no certification stages; the warning must still not stop it"
    );
    assert_eq!(report.report.stages.len(), 2);
    assert!(matches!(
        report.report.stages[0].status,
        glance_gate::verdict::StageOutcome::Warn { .. }
    ));
    assert_eq!(
        report.report.stages[1].status,
        glance_gate::verdict::StageOutcome::Pass
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("peer")),
        "the warning is listed: {:?}",
        report.warnings
    );
}

#[test]
fn an_allowed_inconclusive_exit_is_a_listed_warning_as_in_the_old_bundle() {
    let mut compare = stage("compare", Tier::Visible, Phase::Normal, 3, 100);
    compare.allowed_exit_codes = vec![75];
    let plan = away_plan(vec![compare]);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::fail(75));
    let mut user = FakeUserGlance::not_running();
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert_eq!(report.report.exit_code, 0);
    assert!(!report.certified, "no certification stages in this plan");
    assert!(matches!(
        report.report.stages[0].status,
        glance_gate::verdict::StageOutcome::Warn { .. }
    ));
    assert!(
        report.report.stages[0]
            .note
            .as_deref()
            .unwrap_or_default()
            .contains("allowed exit 75")
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("compare"))
    );
}

#[test]
fn an_away_plan_without_a_time_is_refused_before_the_users_glance_is_touched() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let legacy = AwayApproval::new("legacy").expect("legacy");
    let mut executor = FakeExecutor::default();
    let mut user = FakeUserGlance::running(production_glance());
    let report = run_with_approval(
        &plan,
        &legacy,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert!(report.report.verdict.is_environment());
    assert_eq!(user.inspect_calls, 0);
    assert_eq!(user.quit_calls, 0);
    assert_eq!(executor.start_priority.len(), 0);
}

#[test]
fn run_away_refuses_a_plan_that_is_not_away_mode() {
    let plan = plan(
        &StageTable {
            preflight: Vec::new(),
            stages: vec![stage("hidden", Tier::Hidden, Phase::Normal, 5, 100)],
            deferred: Vec::new(),
        },
        &Request::hidden("hidden"),
        &host(HostOs::MacOs),
    )
    .expect("hidden plan");
    let mut executor = FakeExecutor::default();
    let mut user = FakeUserGlance::running(production_glance());
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert!(report.report.verdict.is_environment());
    assert_eq!(user.inspect_calls, 0);
    assert_eq!(executor.start_priority.len(), 0);
}

#[test]
fn a_panic_inside_the_run_still_reopens_the_users_glance() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor {
        panic_on_start: true,
        ..FakeExecutor::default()
    };
    let mut user = FakeUserGlance::running(production_glance());
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_with(
            &plan,
            &mut executor,
            &mut VirtualClock::default(),
            &mut ScriptedGuard::healthy(),
            &mut user,
        )
    }));
    assert!(result.is_err(), "the fixture must unwind");
    assert_eq!(user.reopen_calls, 1, "the guard's Drop reopened Glance");
    assert_eq!(
        executor.session_stop_calls.len(),
        1,
        "the panic path still runs vsessionctl stop"
    );
    assert_eq!(
        user.reopen_pids,
        vec![4242],
        "the exact inspected pid is the one restored"
    );
}

#[test]
fn a_reopen_from_a_different_path_is_reported_as_a_restore_failure() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));
    let mut user = FakeUserGlance::running(production_glance());
    user.reopen_executable = Some(PathBuf::from(
        "/Users/teee/Applications/Glance.app/Contents/MacOS/Glance",
    ));
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert_eq!(report.report.exit_code, EXIT_HARNESS);
    assert!(report.restore_failure.is_some());
    assert!(
        report
            .user_glance
            .iter()
            .any(|note| note.contains("USER GLANCE RESTORE FAILED"))
    );
}

#[test]
fn a_failed_session_stop_does_not_prevent_the_reopen() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor {
        session_stop_error: Some(glance_gate::executor::ExecutorError::new(
            "vsessionctl stop timed out",
        )),
        ..FakeExecutor::default()
    }
    .with_execution(FakeExecution::pass(""));
    let mut user = FakeUserGlance::running(production_glance());
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert_eq!(user.reopen_calls, 1);
    assert_eq!(report.report.exit_code, EXIT_HARNESS);
    assert!(
        report.report.verdict.is_environment() || report.report.verdict.class_name() == "harness"
    );
}

#[test]
fn run_away_refuses_a_stale_approval_before_touching_the_user_app() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let stale_now = 1_766_000_000_000 + 60 * 60 * 1_000 + 1;
    let mut executor = FakeExecutor::default();
    let mut user = FakeUserGlance::running(production_glance());
    let report = run_away(
        AwayRun {
            plan: &plan,
            approval: &approval(),
            facts: AwayFacts::default(),
            out_dir: std::path::PathBuf::from("/tmp/glance-away-test"),
            estimate_ms: 0,
            now_ms: stale_now,
            diagnostic: false,
            watch: None,
        },
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
        &mut user,
    );
    assert!(report.report.verdict.is_environment());
    assert_eq!(user.inspect_calls, 0);
    assert_eq!(user.quit_calls, 0);
    assert_eq!(executor.start_priority.len(), 0);
}

#[test]
fn a_timing_inconclusive_check_is_a_warn_and_is_named_in_the_report() {
    let mut check = stage("settings.outcome", Tier::Visible, Phase::Normal, 5, 100);
    check.action = glance_gate::stage::Action::Check {
        check: glance_gate::stage::ArtifactCheck::Contains {
            path: "settings-visible.log".to_owned(),
            needles: vec!["GATE".to_owned()],
        },
    };
    let plan = away_plan(vec![check]);
    let mut executor = FakeExecutor {
        check_findings: vec![glance_gate::checks::CheckFinding {
            id: "visible_settings_outcome".to_owned(),
            ok: true,
            warn: true,
            detail: "memory PASS; timing inconclusive".to_owned(),
        }],
        ..FakeExecutor::default()
    };
    let mut user = FakeUserGlance::not_running();
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert_eq!(report.report.exit_code, 0);
    assert!(!report.certified, "no certification stages in this plan");
    assert!(matches!(
        report.report.stages[0].status,
        glance_gate::verdict::StageOutcome::Warn { .. }
    ));
    assert!(
        report
            .user_glance
            .iter()
            .any(|note| note.contains("WARN settings.outcome"))
    );
}

#[test]
fn input_arriving_between_two_away_stages_stops_before_the_next_stage() {
    let plan = away_plan(vec![
        stage("first", Tier::Visible, Phase::Normal, 5, 100),
        stage("second", Tier::Visible, Phase::Normal, 4, 100),
    ]);
    let mut input = healthy();
    input.real_input_since_last = true;
    let mut executor = FakeExecutor::default()
        .with_execution(FakeExecution::pass(""))
        .with_execution(FakeExecution::pass(""));
    let report = run_away(
        AwayRun {
            plan: &plan,
            approval: &approval(),
            facts: AwayFacts::default(),
            out_dir: std::path::PathBuf::from("/tmp/glance-away-test"),
            estimate_ms: 0,
            now_ms: 1_766_000_000_000,
            diagnostic: false,
            watch: None,
        },
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::with_samples(vec![healthy(), healthy(), input]),
        &mut RecordingJournal::default(),
        &mut FakeUserGlance::not_running(),
    );
    assert!(report.report.verdict.is_environment());
    assert_eq!(
        executor.start_priority.len(),
        1,
        "second stage never started"
    );
    assert_eq!(report.report.stages.len(), 2);
    assert_eq!(report.report.stages[1].stage_id, "second");
    assert!(matches!(
        report.report.stages[1].status,
        glance_gate::verdict::StageOutcome::Fail { .. }
    ));
}

#[test]
fn input_after_the_final_away_stage_stops_before_the_report_can_pass() {
    let plan = away_plan(vec![stage("only", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut input = healthy();
    input.real_input_since_last = true;
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));
    let report = run_away(
        AwayRun {
            plan: &plan,
            approval: &approval(),
            facts: AwayFacts::default(),
            out_dir: std::path::PathBuf::from("/tmp/glance-away-test"),
            estimate_ms: 0,
            now_ms: 1_766_000_000_000,
            diagnostic: false,
            watch: None,
        },
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::with_samples(vec![healthy(), healthy(), input]),
        &mut RecordingJournal::default(),
        &mut FakeUserGlance::not_running(),
    );
    assert!(report.report.verdict.is_environment());
    assert_eq!(report.report.stages.len(), 1);
    assert_eq!(
        report.report.stages[0].status,
        glance_gate::verdict::StageOutcome::Pass
    );
}

#[test]
fn a_failed_preflight_refuses_before_the_users_glance_is_inspected() {
    let check = glance_gate::preflight::PreflightCheck {
        id: "away.preflight.fixture".to_owned(),
        description: "fixture refusal".to_owned(),
        failure: glance_gate::preflight::PreflightFailure::Environment,
        spec: glance_gate::preflight::PreflightSpec::CommandIfMissing {
            probe: "/definitely/missing".to_owned(),
            command: support::command(support::false_program()),
        },
    };
    let plan = glance_gate::plan::plan(
        &StageTable {
            preflight: vec![check],
            stages: vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)],
            deferred: Vec::new(),
        },
        &Request {
            mode: Mode::Away,
            approval: Some(approval()),
            run_id: "preflight".to_owned(),
        },
        &host(HostOs::MacOs),
    )
    .expect("plan");
    let mut executor = FakeExecutor::default().with_preflight(
        "away.preflight.fixture",
        glance_gate::preflight::PreflightResult::failed("fixture says no"),
    );
    let mut user = FakeUserGlance::running(production_glance());
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert!(report.report.verdict.is_environment());
    assert_eq!(user.inspect_calls, 0);
    assert_eq!(user.quit_calls, 0);
    assert_eq!(executor.start_priority.len(), 0);
}

#[test]
fn a_restore_failure_is_reported_even_when_the_run_already_failed() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::fail(1));
    let mut user = FakeUserGlance::running(production_glance());
    user.reopen_executable = Some(PathBuf::from(
        "/Users/teee/Applications/Glance.app/Contents/MacOS/Glance",
    ));
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert_eq!(report.report.exit_code, EXIT_PRODUCT);
    assert!(report.restore_failure.is_some());
    assert!(
        report
            .user_glance
            .iter()
            .any(|note| note.contains("USER GLANCE RESTORE FAILED"))
    );
}

#[test]
fn a_check_after_a_warn_says_which_warned_document_it_reads() {
    use glance_gate::stage::ArtifactCheck;

    // The four away documents whose checks/compare/record follow a warn-only producer: visible
    // Settings, hidden Settings, the real-cursor report and the REG-154 report.
    let cases: Vec<(&str, String, ArtifactCheck)> = vec![
        (
            "away.settings.visible",
            "settings-visible.log".to_owned(),
            ArtifactCheck::VisibleSettingsOutcome {
                log: "settings-visible.log".to_owned(),
                open_ceiling_mb: "28.0".to_owned(),
                closed_ceiling_mb: "24.4".to_owned(),
            },
        ),
        (
            "away.settings.hidden",
            "settings-hidden/summary.json".to_owned(),
            ArtifactCheck::HiddenSettingsSummary {
                summary: "settings-hidden/summary.json".to_owned(),
                gate_log: "settings-hidden/gate.log".to_owned(),
            },
        ),
        (
            "away.real.current",
            "real-current.txt".to_owned(),
            ArtifactCheck::RealCursorReport {
                path: "real-current.txt".to_owned(),
            },
        ),
        (
            "away.reg154.rounds",
            "real-reg154.txt".to_owned(),
            ArtifactCheck::Reg154Report {
                path: "real-reg154.txt".to_owned(),
            },
        ),
    ];
    for (producer_id, document, check) in cases {
        let mut producer = stage(producer_id, Tier::Visible, Phase::Prepare, 5, 100);
        producer.warn_only = true;
        producer.evidence = vec![document.clone()];
        let mut review = stage("later.check", Tier::Hidden, Phase::Normal, 5, 100);
        review.action = glance_gate::stage::Action::Check { check };
        let plan = away_plan(vec![producer, review]);
        let mut executor = FakeExecutor::default().with_execution(FakeExecution::fail(1));
        let report = run_with(
            &plan,
            &mut executor,
            &mut VirtualClock::default(),
            &mut ScriptedGuard::healthy(),
            &mut FakeUserGlance::not_running(),
        );
        let check_result = report
            .report
            .stages
            .iter()
            .find(|result| result.stage_id == "later.check")
            .expect("the check ran after the warn");
        assert!(
            matches!(check_result.status, StageOutcome::Pass),
            "the fake check passes: {:?}",
            check_result.status
        );
        let note = check_result.note.as_deref().unwrap_or_default();
        assert!(
            note.contains(producer_id) && note.contains(&document),
            "the check must name the warned input it read: {note:?}"
        );
    }
}

#[test]
fn a_compare_and_record_name_the_warned_stage_their_inputs_came_from() {
    let mut producer = stage(
        "away.settings.visible",
        Tier::Visible,
        Phase::Prepare,
        5,
        100,
    );
    producer.warn_only = true;
    producer.order = Some(1);
    producer.evidence = vec!["out/settings-visible.log".to_owned()];
    let mut compare = stage("away.settings.compare", Tier::Hidden, Phase::Normal, 5, 100);
    compare.order = Some(2);
    compare.action = glance_gate::stage::Action::Command {
        command: glance_gate::stage::CommandSpec::new("python3").args([
            "--visible",
            "out/settings-visible.log",
            "--out",
            "out/settings-compare.json",
        ]),
    };
    let mut record = stage(
        "away.record.calibration",
        Tier::Hidden,
        Phase::Normal,
        5,
        100,
    );
    record.order = Some(3);
    record.action = glance_gate::stage::Action::Command {
        command: glance_gate::stage::CommandSpec::new("python3").args([
            "write",
            "--run-dir",
            "out",
        ]),
    };
    let plan = away_plan(vec![producer, compare, record]);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::fail(1));
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut FakeUserGlance::not_running(),
    );
    for id in ["away.settings.compare", "away.record.calibration"] {
        let result = report
            .report
            .stages
            .iter()
            .find(|result| result.stage_id == id)
            .expect("the stage ran");
        let note = result.note.as_deref().unwrap_or_default();
        assert!(
            note.contains("away.settings.visible") && note.contains("warned"),
            "{id}: {note:?}"
        );
    }
}

#[test]
fn a_stop_with_no_current_session_is_the_desired_state_not_an_error() {
    let plan = away_plan(vec![stage("visible", Tier::Visible, Phase::Normal, 5, 100)]);
    let mut executor = FakeExecutor {
        session_stop_error: Some(glance_gate::executor::ExecutorError::new(
            "vsessionctl stop: no current session",
        )),
        ..FakeExecutor::default()
    }
    .with_execution(FakeExecution::pass(""));
    let mut user = FakeUserGlance::running(production_glance());
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut user,
    );
    assert_eq!(report.report.verdict, Verdict::pass());
    assert_eq!(user.reopen_calls, 1);
    assert!(
        report
            .user_glance
            .iter()
            .any(|note| note.contains("vsessionctl stop: no virtual session left")),
        "{:?}",
        report.user_glance
    );
}
