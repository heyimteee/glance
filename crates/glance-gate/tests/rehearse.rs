//! Rehearsal tests. Each test either replays a recorded mistake of 2026-12-07 (see
//! `docs/gates-rehearsal.md`) or proves a property of the whole path: no app is started, every
//! problem is reported at once, and a token only unlocks identical inputs on a host whose facts
//! were checked.

#![cfg(unix)]

mod fixture;

use std::fs;

use fixture::{Fixture, check_stage, stage};
use glance_gate::away::{AwayFacts, AwayPlan, AwayRequest, AwaySettings, plan_away};
use glance_gate::plan::HostOs;
use glance_gate::rehearse::{
    BuiltPath, HostFacts, Outcome, PathRequest, ProcessFact, Request, Scope, build_path, rehearse,
    release_plan, require_start, verify,
};
use glance_gate::schedule::ScheduleOptions;
use glance_gate::stage::{Action, ArtifactCheck, CommandSpec, Stage};

fn request_with<'a>(
    fixture: &'a Fixture,
    scope: Scope,
    plan: &'a glance_gate::plan::Plan,
    facts: &'a dyn HostFacts,
    now_ms: u64,
    token_path: Option<&'a std::path::Path>,
) -> Request<'a> {
    Request {
        scope,
        plan,
        settings: fixture.settings(),
        approval: fixture.approval(),
        root: &fixture.root,
        token_path,
        now_ms,
        facts,
        schedule: ScheduleOptions::default(),
    }
}

fn request<'a>(
    fixture: &'a Fixture,
    scope: Scope,
    plan: &'a glance_gate::plan::Plan,
) -> Request<'a> {
    request_with(fixture, scope, plan, &fixture.facts, fixture.now_ms, None)
}

fn run(fixture: &Fixture, scope: Scope, plan: &glance_gate::plan::Plan) -> Outcome {
    rehearse(&request(fixture, scope, plan))
}

fn scene_later(path: &str) -> Stage {
    stage(
        "away.later",
        2,
        Action::Command {
            command: CommandSpec::new(fixture::true_program()),
        },
        Some(path.to_owned()),
    )
}

fn has(outcome: &Outcome, code: &str) -> bool {
    outcome.findings.iter().any(|finding| finding.code == code)
}

fn note(outcome: &Outcome, code: &str) -> bool {
    outcome.notes.iter().any(|note| note.code == code)
}

fn complete_facts(_fixture: &Fixture) -> AwayFacts {
    AwayFacts {
        app_commit: fixture::APP_COMMIT.to_owned(),
        app_code_sha256: "fixed-sha".to_owned(),
        app_bundle_id: "com.heyimteee.glance.dev".to_owned(),
        settings_open_mb: "28.0".to_owned(),
        settings_closed_mb: "24.4".to_owned(),
    }
}

fn build(fixture: &Fixture, settings: &AwaySettings, run_id: &str, now_ms: u64) -> BuiltPath {
    let facts = complete_facts(fixture);
    let host = fixture::host(fixture.root.clone(), fixture.home.clone(), fixture.facts.os);
    build_path(&PathRequest {
        scope: Scope::Away,
        host: &host,
        approval: fixture.approval(),
        settings,
        facts: &facts,
        run_id: run_id.to_owned(),
        require_facts: true,
        now_ms,
    })
    .expect("rehearsal path")
}

fn pair(fixture: &Fixture) -> (BuiltPath, BuiltPath, std::path::PathBuf) {
    let rehearsal_settings = AwaySettings {
        out_dir: fixture.temp.join("rehearsal-out"),
        ..fixture.settings().clone()
    };
    let run_settings = AwaySettings {
        out_dir: fixture.temp.join("run-out"),
        ..fixture.settings().clone()
    };
    let rehearsal = build(fixture, &rehearsal_settings, "rehearsal", fixture.now_ms);
    let run = build(fixture, &run_settings, "run", fixture.now_ms + 3_600_000);
    let token = fixture.temp.join("rehearsal-token.json");
    (rehearsal, run, token)
}

fn start_request<'a>(
    fixture: &'a Fixture,
    path: &'a BuiltPath,
    token: &'a std::path::Path,
    now_ms: u64,
) -> Request<'a> {
    Request {
        scope: Scope::Away,
        plan: &path.plan,
        settings: &path.away.settings,
        approval: &path.away.approval,
        root: &fixture.root,
        token_path: Some(token),
        now_ms,
        facts: &fixture.facts,
        schedule: ScheduleOptions::default(),
    }
}

fn release(fixture: &Fixture) -> glance_gate::plan::Plan {
    let away = AwayPlan {
        plan: fixture.plan(),
        approval: fixture.approval().clone(),
        settings: fixture.settings().clone(),
        facts: complete_facts(fixture),
        estimate_ms: 0,
        deferred_ms: 0,
    };
    release_plan(&away.plan.host, &away, fixture.approval())
}

fn rehearsed(fixture: &Fixture) -> (BuiltPath, BuiltPath, std::path::PathBuf) {
    let (rehearsal, run, token) = pair(fixture);
    let outcome = rehearse(&Request {
        scope: Scope::Away,
        plan: &rehearsal.plan,
        settings: &rehearsal.away.settings,
        approval: &rehearsal.away.approval,
        root: &fixture.root,
        token_path: Some(&token),
        now_ms: fixture.now_ms,
        facts: &fixture.facts,
        schedule: ScheduleOptions::default(),
    });
    assert!(outcome.passed(), "findings: {:#?}", outcome.findings);
    assert!(
        outcome
            .token
            .as_ref()
            .is_some_and(|token| token.host_verified)
    );
    let request = start_request(fixture, &run, &token, fixture.now_ms + 3_600_000);
    require_start(&request).expect("identical inputs are accepted");
    (rehearsal, run, token)
}

#[test]
fn a_rehearsal_unlocks_the_identical_path_end_to_end() {
    let fixture = Fixture::mac();
    let _ = rehearsed(&fixture);
}

#[test]
fn a_rehearsal_refuses_a_changed_script() {
    let fixture = Fixture::mac();
    let (_, run, token) = rehearsed(&fixture);
    fixture.write(
        "scripts/gate-settings.sh",
        "#!/bin/sh
set -eu
# changed after the rehearsal
",
        true,
    );
    let error = require_start(&start_request(
        &fixture,
        &run,
        &token,
        fixture.now_ms + 3_600_000,
    ))
    .expect_err("a changed script invalidates the token");
    assert!(
        error.iter().any(|finding| finding.code == "token.missing"),
        "findings: {:#?}",
        error
    );
}

#[test]
fn a_rehearsal_refuses_a_rebuilt_tool() {
    let fixture = Fixture::mac();
    let (_, run, token) = rehearsed(&fixture);
    fixture.write(
        "tools/vsession/build/vsessionctl",
        "#!/bin/sh
# rebuilt
exit 0
",
        true,
    );
    assert!(
        require_start(&start_request(
            &fixture,
            &run,
            &token,
            fixture.now_ms + 3_600_000,
        ))
        .is_err()
    );
}

#[test]
fn a_rehearsal_refuses_a_replaced_app() {
    let fixture = Fixture::mac();
    let (_, run, token) = rehearsed(&fixture);
    fixture.write_app(
        "fixed test app",
        &fixture.home.join("dev/glance-v13/t84/dist/Glance.app"),
        "com.heyimteee.glance.dev",
    );
    assert!(
        require_start(&start_request(
            &fixture,
            &run,
            &token,
            fixture.now_ms + 3_600_000,
        ))
        .is_err()
    );
}

#[test]
fn a_rehearsal_refuses_a_changed_switch() {
    let fixture = Fixture::mac();
    let (_, _run, token) = rehearsed(&fixture);
    let switched = AwaySettings {
        quiet_seconds: 180,
        ..fixture.settings().clone()
    };
    let path = build(&fixture, &switched, "switched", fixture.now_ms + 3_600_000);
    assert!(
        require_start(&start_request(
            &fixture,
            &path,
            &token,
            fixture.now_ms + 3_600_000,
        ))
        .is_err()
    );
}

#[test]
fn a_rehearsal_refuses_changed_lane_settings() {
    let fixture = Fixture::mac();
    let (_, run, token) = rehearsed(&fixture);
    for change in 0..3 {
        let mut request = start_request(&fixture, &run, &token, fixture.now_ms + 3_600_000);
        match change {
            0 => request.schedule.lanes = 2,
            1 => request.schedule.session_slots = 2,
            _ => request.schedule.session_pointers = true,
        }
        assert!(
            require_start(&request).is_err(),
            "lane setting {change} must invalidate the token"
        );
    }
}

#[test]
fn a_linux_rehearsal_token_is_refused_at_start() {
    let fixture = Fixture::new();
    let (rehearsal, run, token) = pair(&fixture);
    let outcome = rehearse(&Request {
        scope: Scope::Away,
        plan: &rehearsal.plan,
        settings: &rehearsal.away.settings,
        approval: &rehearsal.away.approval,
        root: &fixture.root,
        token_path: Some(&token),
        now_ms: fixture.now_ms,
        facts: &fixture.facts,
        schedule: ScheduleOptions::default(),
    });
    assert!(outcome.passed(), "findings: {:#?}", outcome.findings);
    assert!(
        outcome
            .token
            .as_ref()
            .is_some_and(|token| !token.host_verified)
    );
    let error = require_start(&start_request(
        &fixture,
        &run,
        &token,
        fixture.now_ms + 3_600_000,
    ))
    .expect_err("a Linux token never unlocks a run");
    assert!(
        error.iter().any(|finding| finding.code == "token.missing"),
        "findings: {:#?}",
        error
    );
}

#[test]
fn a_required_stage_variable_that_no_stage_declares_is_reported() {
    let fixture = Fixture::new();
    let plan = fixture.plan_with_stages(vec![fixture::stage(
        "away.step",
        1,
        Action::Command {
            command: CommandSpec::new(fixture.root.join("scripts/needs-out.sh").to_string_lossy()),
        },
        Some(
            fixture
                .settings()
                .out_dir
                .join("step.log")
                .to_string_lossy()
                .into_owned(),
        ),
    )]);

    let outcome = run(&fixture, Scope::Away, &plan);

    assert!(
        outcome.findings.iter().any(|finding| {
            finding.code == "script.env"
                && finding.problem.contains("GLANCE_OUT")
                && finding.fix.contains("GLANCE_OUT")
                && finding
                    .incident
                    .as_deref()
                    .is_some_and(|incident| incident.contains("17:25"))
        }),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn a_clean_rehearsal_passes_under_ten_seconds_and_writes_a_host_verified_token() {
    let fixture = Fixture::mac();
    let plan = fixture.plan();
    let outcome = run(&fixture, Scope::Away, &plan);
    eprintln!(
        "rehearsal elapsed {} ms, {} stages, {} checks",
        outcome.elapsed_ms, outcome.stages, outcome.checks
    );
    assert!(
        outcome.findings.is_empty(),
        "findings: {:#?}",
        outcome.findings
    );
    assert!(outcome.elapsed_ms < 10_000, "{} ms", outcome.elapsed_ms);
    let token = outcome.token.expect("a passing rehearsal writes a token");
    assert!(token.host_verified);
    assert!(
        fixture
            .root
            .join("target/glance-gate/rehearsal-away.json")
            .is_file()
    );
    verify(&request_with(
        &fixture,
        Scope::Away,
        &plan,
        &fixture.facts,
        fixture.now_ms,
        Some(&fixture.root.join("target/glance-gate/rehearsal-away.json")),
    ))
    .expect("the token covers the same inputs");
    require_start(&request_with(
        &fixture,
        Scope::Away,
        &plan,
        &fixture.facts,
        fixture.now_ms,
        Some(&fixture.root.join("target/glance-gate/rehearsal-away.json")),
    ))
    .expect("the clean host passes the start check");
}

#[test]
fn a_linux_rehearsal_writes_a_token_that_cannot_unlock_a_run() {
    let fixture = Fixture::new();
    let plan = fixture.plan();
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        outcome.findings.is_empty(),
        "findings: {:#?}",
        outcome.findings
    );
    let token = outcome.token.expect("a token is written for inspection");
    assert!(!token.host_verified);
    let error = verify(&request_with(
        &fixture,
        Scope::Away,
        &plan,
        &fixture.facts,
        fixture.now_ms,
        Some(&fixture.root.join("target/glance-gate/rehearsal-away.json")),
    ))
    .expect_err("a Linux token never unlocks a run");
    assert!(error.to_string().contains("host fact"), "error: {error}");
}

#[test]
fn a_valid_token_still_rechecks_a_gate_running_at_start() {
    let fixture = Fixture::mac();
    let plan = fixture.plan();
    assert!(run(&fixture, Scope::Away, &plan).passed());
    let mut facts = fixture::facts_with_gate("glance-gate run --mode away", 4242);
    facts.os = HostOs::MacOs;
    facts.environment = fixture.facts.environment.clone();
    facts.calibration = fixture.facts.calibration.clone();
    let error = require_start(&request_with(
        &fixture,
        Scope::Away,
        &plan,
        &facts,
        fixture.now_ms,
        Some(&fixture.root.join("target/glance-gate/rehearsal-away.json")),
    ))
    .expect_err("a gate that started after the rehearsal stops the run");
    assert!(
        error
            .iter()
            .any(|finding| finding.code == "lock.gate-running" && finding.problem.contains("4242")),
        "findings: {:#?}",
        error
    );
}

#[test]
fn a_stale_approval_is_reported() {
    let fixture = Fixture::mac();
    let plan = fixture.plan();
    let outcome = rehearse(&request_with(
        &fixture,
        Scope::Away,
        &plan,
        &fixture.facts,
        fixture.now_ms + 13 * 60 * 60 * 1_000,
        None,
    ));
    assert!(
        has(&outcome, "approval.time"),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn the_user_glance_running_needs_quit_permission() {
    let fixture = Fixture::mac();
    let plan = fixture.plan();
    let mut facts = fixture::facts_with_process(ProcessFact {
        pid: 1310,
        command: "/Applications/Glance.app/Contents/MacOS/Glance".to_owned(),
    });
    facts.os = HostOs::MacOs;
    facts.environment = fixture.facts.environment.clone();
    facts.calibration = fixture.facts.calibration.clone();
    let outcome = rehearse(&request_with(
        &fixture,
        Scope::Away,
        &plan,
        &facts,
        fixture.now_ms,
        None,
    ));
    assert!(
        outcome.findings.iter().any(|finding| {
            finding.code == "approval.scope"
                && finding.problem.contains("1310")
                && finding
                    .incident
                    .as_deref()
                    .is_some_and(|incident| incident.contains("08:55"))
        }),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn a_stage_host_ignores_the_console_users_glance_in_approval_scope() {
    let fixture = Fixture::mac();
    let mut facts = fixture::facts_with_process(ProcessFact {
        pid: 1310,
        command: "/Applications/Glance.app/Contents/MacOS/Glance".to_owned(),
    });
    facts.os = HostOs::MacOs;
    facts.environment = fixture.facts.environment.clone();
    facts.calibration = fixture.facts.calibration.clone();

    let outcome_for = |profile: glance_gate::plan::HostProfile| {
        let mut plan = fixture.plan();
        plan.host.profile = profile;
        rehearse(&Request {
            scope: Scope::Away,
            plan: &plan,
            settings: fixture.settings(),
            approval: fixture.approval(),
            root: &fixture.root,
            token_path: None,
            now_ms: fixture.now_ms,
            facts: &facts,
            schedule: ScheduleOptions::default(),
        })
    };

    let stage_outcome = outcome_for(glance_gate::plan::HostProfile::Stage);
    assert!(
        !stage_outcome
            .findings
            .iter()
            .any(|finding| finding.code == "approval.scope"),
        "Stage Host must ignore the cross-session console Glance: {:#?}",
        stage_outcome.findings
    );
    assert!(
        !stage_outcome
            .notes
            .iter()
            .any(|note| note.code == "approval.quit"),
        "Stage Host must not schedule quitting the console Glance: {:#?}",
        stage_outcome.notes
    );

    let console_outcome = outcome_for(glance_gate::plan::HostProfile::Console);
    assert!(
        console_outcome.findings.iter().any(|finding| {
            finding.code == "approval.scope" && finding.problem.contains("1310")
        }),
        "Console Host must still refuse without quit permission: {:#?}",
        console_outcome.findings
    );
}

/// The other half of `approval.scope`: the permission is the only thing that changes the
/// verdict. A standalone `rehearse --for away` with an approval that allows quitting the user's
/// Glance reports a note, not a finding. Prepare's synthetic permission never weakens this.
#[test]
fn the_user_glance_running_is_allowed_with_quit_permission() {
    let fixture = Fixture::mac();
    let plan = fixture.plan();
    let allowed = fixture.approval().clone().allowing_quitting_user_glance();
    let mut facts = fixture::facts_with_process(ProcessFact {
        pid: 1310,
        command: "/Applications/Glance.app/Contents/MacOS/Glance".to_owned(),
    });
    facts.os = HostOs::MacOs;
    facts.environment = fixture.facts.environment.clone();
    facts.calibration = fixture.facts.calibration.clone();
    let outcome = rehearse(&Request {
        scope: Scope::Away,
        plan: &plan,
        settings: fixture.settings(),
        approval: &allowed,
        root: &fixture.root,
        token_path: None,
        now_ms: fixture.now_ms,
        facts: &facts,
        schedule: ScheduleOptions::default(),
    });
    assert!(
        !outcome
            .findings
            .iter()
            .any(|finding| finding.code == "approval.scope"),
        "findings: {:#?}",
        outcome.findings
    );
    assert!(
        outcome
            .notes
            .iter()
            .any(|note| { note.code == "approval.quit" && note.detail.contains("1310") }),
        "notes: {:#?}",
        outcome.notes
    );
}

fn user_glance_outcome(fixture: &Fixture, command: &str, allowed: bool) -> Outcome {
    let plan = fixture.plan();
    let approval = if allowed {
        fixture.approval().clone().allowing_quitting_user_glance()
    } else {
        fixture.approval().clone()
    };
    let mut facts = fixture::facts_with_process(ProcessFact {
        pid: 35449,
        command: command.to_owned(),
    });
    facts.os = HostOs::MacOs;
    facts.environment = fixture.facts.environment.clone();
    facts.calibration = fixture.facts.calibration.clone();
    rehearse(&Request {
        scope: Scope::Away,
        plan: &plan,
        settings: fixture.settings(),
        approval: &approval,
        root: &fixture.root,
        token_path: None,
        now_ms: fixture.now_ms,
        facts: &facts,
        schedule: ScheduleOptions::default(),
    })
}

/// The installed app runs GlanceProduction (its CFBundleExecutable), not only Glance: the
/// rehearsal must treat it as the user's Glance (PID 35449 during v136-rc1-away1).
#[test]
fn the_glance_production_executable_needs_and_uses_quit_permission() {
    let fixture = Fixture::mac();
    let command = "/Applications/Glance.app/Contents/MacOS/GlanceProduction";
    let refused = user_glance_outcome(&fixture, command, false);
    assert!(
        refused.findings.iter().any(|finding| {
            finding.code == "approval.scope" && finding.problem.contains("35449")
        }),
        "findings: {:#?}",
        refused.findings
    );
    let allowed = user_glance_outcome(&fixture, command, true);
    assert!(
        !allowed
            .findings
            .iter()
            .any(|finding| finding.code == "approval.scope"),
        "findings: {:#?}",
        allowed.findings
    );
    assert!(
        allowed
            .notes
            .iter()
            .any(|note| { note.code == "approval.quit" && note.detail.contains("35449") }),
        "notes: {:#?}",
        allowed.notes
    );
}

/// A dev build, a subdirectory executable, or the production path named only as another
/// process's argument is not the user's Glance: the run leaves it alone.
#[test]
fn a_dev_build_or_an_argument_mention_is_not_the_user_glance() {
    let fixture = Fixture::mac();
    for command in [
        "/Users/tristan/dev/glance-v13/phase2/dist/GlanceProduction.app/Contents/MacOS/GlanceProduction",
        "/Applications/Glance.app/Contents/MacOS/sub/GlanceProduction",
        "/usr/bin/editor /Applications/Glance.app/Contents/MacOS/GlanceProduction",
        "/Applications/Other.app/Contents/MacOS/Other",
    ] {
        let outcome = user_glance_outcome(&fixture, command, false);
        assert!(
            !outcome
                .findings
                .iter()
                .any(|finding| finding.code == "approval.scope"),
            "{command}: findings: {:#?}",
            outcome.findings
        );
        assert!(
            !outcome
                .notes
                .iter()
                .any(|note| note.code == "approval.quit"),
            "{command}: notes: {:#?}",
            outcome.notes
        );
    }
}

#[test]
fn a_live_session_lock_names_its_pid() {
    let fixture = Fixture::mac();
    let plan = fixture.plan();
    let run_dir = fixture.temp.join("crashed-session");
    fs::create_dir_all(&run_dir).expect("run dir");
    fs::write(run_dir.join("session.json"), "{\"pid\": 1310}\n").expect("session");
    let marker = plan.host.tools.current_session.clone();
    fs::create_dir_all(marker.parent().expect("cache")).expect("cache");
    fs::write(&marker, format!("{}\n", run_dir.display())).expect("marker");
    let mut facts = fixture::facts_with_pid(
        1310,
        ProcessFact {
            pid: 1310,
            command: "Glance --glance-harness=hidden-flow".to_owned(),
        },
    );
    facts.os = HostOs::MacOs;
    facts.environment = fixture.facts.environment.clone();
    facts.calibration = fixture.facts.calibration.clone();
    let outcome = rehearse(&request_with(
        &fixture,
        Scope::Away,
        &plan,
        &facts,
        fixture.now_ms,
        None,
    ));
    assert!(
        outcome.findings.iter().any(|finding| {
            finding.code == "lock.session-live"
                && finding.problem.contains("1310")
                && finding
                    .incident
                    .as_deref()
                    .is_some_and(|incident| incident.contains("08:55"))
        }),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn a_stale_session_marker_is_reported_with_its_pid() {
    let fixture = Fixture::mac();
    let plan = fixture.plan();
    let run_dir = fixture.temp.join("old-session");
    fs::create_dir_all(&run_dir).expect("run dir");
    fs::write(run_dir.join("session.json"), "{\"pid\": 1310}\n").expect("session");
    let marker = plan.host.tools.current_session.clone();
    fs::create_dir_all(marker.parent().expect("cache")).expect("cache");
    fs::write(&marker, format!("{}\n", run_dir.display())).expect("marker");
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        outcome.findings.iter().any(|finding| {
            finding.code == "lock.session-stale" && finding.problem.contains("1310")
        }),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn a_stale_lock_without_a_current_marker_is_reported() {
    let fixture = Fixture::mac();
    let plan = fixture.plan();
    let cache = plan
        .host
        .tools
        .current_session
        .parent()
        .expect("cache root")
        .to_path_buf();
    fs::create_dir_all(cache.join("lock")).expect("lock");
    fs::write(cache.join("lock/id"), "old-session\n").expect("owner");
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        outcome
            .findings
            .iter()
            .any(|finding| finding.code == "lock.stale" && finding.problem.contains("old-session")),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn a_stale_tool_is_older_than_its_source() {
    let fixture = Fixture::mac();
    let ctl = fixture.root.join("tools/vsession/build/vsessionctl");
    let plan = fixture.plan_with_stages(vec![stage(
        "away.ctl",
        1,
        Action::Command {
            command: CommandSpec::new(ctl.to_string_lossy()),
        },
        None,
    )]);
    let source = fixture.root.join("tools/vsession/ctl/source.swift");
    let mut facts = fixture.facts.clone();
    facts
        .mtimes
        .insert(ctl, glance_gate::rehearse::Fact::Known(1_000));
    facts
        .mtimes
        .insert(source, glance_gate::rehearse::Fact::Known(10_000));
    let outcome = rehearse(&request_with(
        &fixture,
        Scope::Away,
        &plan,
        &facts,
        fixture.now_ms,
        None,
    ));
    assert!(
        outcome
            .findings
            .iter()
            .any(|finding| finding.code == "tool.stale" && finding.problem.contains("vsessionctl")),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn the_real_input_cursor_fixture_failure_is_reported() {
    let fixture = Fixture::mac();
    fixture.write(
        "tools/vsession/build/real-input-gate",
        "#!/bin/sh\ncase \"$*\" in *--reg-t156-fixtures*) echo 'FAIL recorded_cursor_excluded'; exit 1;; esac\nexit 0\n",
        true,
    );
    let mut facts = fixture.facts.clone();
    facts.mtimes.insert(
        fixture.root.join("tools/vsession/build/real-input-gate"),
        glance_gate::rehearse::Fact::Known(2_000),
    );
    facts.mtimes.insert(
        fixture.root.join("scripts/real_input_gate.swift"),
        glance_gate::rehearse::Fact::Known(1_000),
    );
    let plan = fixture.plan_with_stages(vec![Stage {
        evidence: vec![
            fixture
                .root
                .join("tools/vsession/build/real-input-gate")
                .to_string_lossy()
                .into_owned(),
        ],
        ..stage(
            "away.real",
            1,
            Action::Command {
                command: CommandSpec::new(fixture::true_program()),
            },
            None,
        )
    }]);
    let outcome = rehearse(&request_with(
        &fixture,
        Scope::Away,
        &plan,
        &facts,
        fixture.now_ms,
        None,
    ));
    assert!(
        outcome.findings.iter().any(|finding| {
            finding.code == "tool.selftest"
                && finding
                    .incident
                    .as_deref()
                    .is_some_and(|incident| incident.contains("19:55"))
        }),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn a_check_reading_a_later_output_is_reported() {
    let fixture = Fixture::mac();
    let out = fixture.settings().out_dir.to_string_lossy().into_owned();
    let check = check_stage(
        "away.check",
        1,
        ArtifactCheck::Contains {
            path: format!("{out}/later.log"),
            needles: vec!["later".to_owned()],
        },
    );
    let later = stage(
        "away.later",
        2,
        Action::Command {
            command: CommandSpec::new(fixture::true_program()),
        },
        Some(format!("{out}/later.log")),
    );
    let plan = fixture.plan_with_stages(vec![check, later]);
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        outcome
            .findings
            .iter()
            .any(|finding| finding.code == "path.not-produced"
                && finding.problem.contains("later.log")),
        "findings: {:#?}",
        outcome.findings
    );
}

/// The visible Settings stage writes its log through `GLANCE_GATE_OUT`, then the compare stage
/// reads it as a command argument. The file does not exist before the away run, so the walk must
/// derive it from the earlier stage's declared environment instead of checking the filesystem.
#[test]
fn a_document_the_earlier_stage_declares_in_its_environment_is_produced() {
    // The real away out directory is under the checkout; without consulting the producers
    // first, the walk reads the absolute path as a missing checkout file.
    let mut fixture = Fixture::mac();
    fixture.settings_mut().out_dir = fixture.root.join("target/glance-gate/away/prep7");
    let out = fixture.settings().out_dir.to_string_lossy().into_owned();
    let log = format!("{out}/settings-visible.log");
    let mut producer = CommandSpec::new(fixture::true_program());
    producer
        .env
        .insert("GLANCE_GATE_OUT".to_owned(), log.clone());
    let producer = stage(
        "away.settings.visible",
        1,
        Action::Command { command: producer },
        None,
    );
    let consumer = stage(
        "away.settings.compare",
        2,
        Action::Command {
            command: CommandSpec::new(fixture::true_program())
                .args(["--visible".to_owned(), log.clone()]),
        },
        None,
    );
    let plan = fixture.plan_with_stages(vec![producer, consumer]);
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        !outcome.findings.iter().any(|finding| {
            (finding.code == "path.missing" || finding.code == "path.not-produced")
                && finding.problem.contains("settings-visible.log")
        }),
        "findings: {:#?}",
        outcome.findings
    );
}

/// The same rule for a document the earlier stage names only as an output argument.
#[test]
fn a_document_the_earlier_stage_declares_as_an_output_argument_is_produced() {
    let fixture = Fixture::mac();
    let out = fixture.settings().out_dir.to_string_lossy().into_owned();
    let report = format!("{out}/real-current-report.txt");
    let producer = stage(
        "away.real.current",
        1,
        Action::Command {
            command: CommandSpec::new(fixture::true_program())
                .args(["--report-out".to_owned(), report.clone()]),
        },
        None,
    );
    let consumer = stage(
        "away.real.check",
        2,
        Action::Command {
            command: CommandSpec::new(fixture::true_program())
                .args(["--report".to_owned(), report.clone()]),
        },
        None,
    );
    let plan = fixture.plan_with_stages(vec![producer, consumer]);
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        !outcome.findings.iter().any(|finding| {
            (finding.code == "path.missing" || finding.code == "path.not-produced")
                && finding.problem.contains("real-current-report.txt")
        }),
        "findings: {:#?}",
        outcome.findings
    );
}

/// An out-directory file that no earlier stage declares is still a real refusal.
#[test]
fn an_unproduced_file_under_away_out_is_still_refused() {
    // Keep the out directory under the checkout as the real away plan does, so the walk has to
    // report this as `path.missing` rather than hiding it behind the relative-path branch.
    let mut fixture = Fixture::mac();
    fixture.settings_mut().out_dir = fixture.root.join("out");
    let out = fixture.settings().out_dir.to_string_lossy().into_owned();
    let plan = fixture.plan_with_stages(vec![stage(
        "away.settings.compare",
        1,
        Action::Command {
            command: CommandSpec::new(fixture::true_program())
                .args(["--visible".to_owned(), format!("{out}/never-produced.log")]),
        },
        None,
    )]);
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        outcome.findings.iter().any(|finding| {
            finding.code == "path.missing" && finding.problem.contains("never-produced.log")
        }),
        "findings: {:#?}",
        outcome.findings
    );
}

/// The real away plan is the one the Mac runs. Every out-directory document a later stage reads
/// must be produced by an earlier stage: the Settings log, the compare document, the real-cursor
/// reports, the fidelity and calibration evidence, the hidden chain copy and the record.
#[test]
fn every_away_out_document_a_later_stage_reads_has_an_earlier_producer() {
    let mut fixture = Fixture::mac();
    fixture.settings_mut().out_dir = fixture.root.join("target/glance-gate/away/prep7");
    let mut host = fixture::host(fixture.root.clone(), fixture.home.clone(), fixture.facts.os);
    host.app.fixed = fixture.root.join("dist/Glance Dev.app");
    let away = plan_away(
        &host,
        &AwayRequest {
            approval: fixture.approval().clone(),
            settings: fixture.settings().clone(),
            facts: complete_facts(&fixture),
            run_id: "rehearsal".to_owned(),
            require_facts: true,
            now_ms: fixture.now_ms,
        },
    )
    .expect("away plan");
    let outcome = run(&fixture, Scope::Away, &away.plan);
    let out = fixture.settings().out_dir.to_string_lossy().into_owned();
    let bad: Vec<_> = outcome
        .findings
        .iter()
        .filter(|finding| {
            (finding.code == "path.missing" || finding.code == "path.not-produced")
                && finding.problem.contains(&out)
        })
        .collect();
    assert!(bad.is_empty(), "findings under {out}: {bad:#?}");
}

#[test]
fn a_relative_check_reading_a_later_output_is_reported() {
    let mut fixture = Fixture::mac();
    fixture.settings_mut().out_dir = fixture.root.join("out");
    let check = check_stage(
        "away.check",
        1,
        ArtifactCheck::Contains {
            path: "out/later.log".to_owned(),
            needles: vec!["later".to_owned()],
        },
    );
    let later = scene_later("out/later.log");
    let plan = fixture.plan_with_stages(vec![check, later]);
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        outcome
            .findings
            .iter()
            .any(|finding| finding.code == "path.not-produced"
                && finding.problem.contains("later.log")),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn an_away_rehearsal_does_not_require_the_release_or_canary_apps() {
    let fixture = Fixture::mac();
    let plan = fixture.plan();
    fs::remove_dir_all(fixture.root.join("dist/Glance.app")).expect("release app");
    fs::remove_dir_all(fixture.home.join("dev/glance-v13/canary027")).expect("canary 027");
    fs::remove_dir_all(fixture.home.join("dev/glance-v13/e2e-pre076")).expect("canary pre076");
    fs::remove_dir_all(fixture.home.join("dev/glance-v13/t85-canary-activation"))
        .expect("activation canary");
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        outcome.findings.is_empty(),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn a_release_rehearsal_does_require_the_release_app() {
    let fixture = Fixture::mac();
    let away = AwayPlan {
        plan: fixture.plan(),
        approval: fixture.approval().clone(),
        settings: fixture.settings().clone(),
        facts: complete_facts(&fixture),
        estimate_ms: 0,
        deferred_ms: 0,
    };
    let plan = release_plan(&away.plan.host, &away, fixture.approval());
    fs::remove_dir_all(fixture.root.join("dist/Glance.app")).expect("release app");
    let outcome = run(&fixture, Scope::Release, &plan);
    assert!(
        outcome
            .findings
            .iter()
            .any(|finding| finding.code == "app.missing" && finding.problem.contains("release app")),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn a_failed_rehearsal_removes_an_older_token() {
    let fixture = Fixture::mac();
    let plan = fixture.plan();
    assert!(run(&fixture, Scope::Away, &plan).passed());
    let path = fixture.root.join("target/glance-gate/rehearsal-away.json");
    assert!(path.is_file());
    let mut facts = fixture.facts.clone();
    facts.disk = glance_gate::rehearse::Fact::Known(1024 * 1024);
    let outcome = rehearse(&request_with(
        &fixture,
        Scope::Away,
        &plan,
        &facts,
        fixture.now_ms,
        Some(&path),
    ));
    assert!(!outcome.passed());
    assert!(
        !path.exists(),
        "a failed rehearsal left an old token behind"
    );
}

#[test]
fn version_labels_must_all_match_the_workspace() {
    let fixture = Fixture::mac();
    let plan = fixture.plan();

    fixture.write(
        "Cargo.lock",
        "[[package]]\nname = \"glance-core\"\nversion = \"1.3.4\"\n",
        false,
    );
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        has(&outcome, "version.cargo-lock"),
        "findings: {:#?}",
        outcome.findings
    );

    let fixture = Fixture::mac();
    fixture.write(
        "scripts/verify-release-gate.sh",
        "#!/bin/bash\necho \"RELEASE GATE PASSED: All Glance v1.3.4 ceilings verified\"\n",
        true,
    );
    let plan = fixture.plan();
    let away = run(&fixture, Scope::Away, &plan);
    assert!(
        note(&away, "version.gate-banner"),
        "notes: {:#?}",
        away.notes
    );
    assert!(away.token.is_some(), "a label cannot spoil an away run");
    let release_plan = release(&fixture);
    let release = run(&fixture, Scope::Release, &release_plan);
    assert!(
        has(&release, "version.gate-banner"),
        "findings: {:#?}",
        release.findings
    );

    let fixture = Fixture::mac();
    fixture.write("CHANGELOG.md", "## v1.3.4 — 2026-12-07\n", false);
    let plan = fixture.plan();
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        note(&outcome, "version.changelog"),
        "notes: {:#?}",
        outcome.notes
    );

    let fixture = Fixture::mac();
    let plist = fixture
        .home
        .join("dev/glance-v13/t84/dist/Glance.app/Contents/Info.plist");
    let text = fs::read_to_string(&plist).expect("plist");
    fs::write(
        &plist,
        text.replace("<string>1.3.5</string>", "<string>1.3.4</string>"),
    )
    .expect("write plist");
    let plan = fixture.plan();
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        has(&outcome, "version.app-plist"),
        "findings: {:#?}",
        outcome.findings
    );

    let fixture = Fixture::mac();
    fixture.write(
        "scripts/bundle-macos.sh",
        "#!/bin/bash\nset -euo pipefail\nVERSION=\"1.3.5\"\ncat > Info.plist <<'PLIST'\n<key>CFBundleShortVersionString</key>\n<string>1.3.4</string>\n<key>CFBundleVersion</key>\n<string>${VERSION}</string>\nPLIST\n",
        true,
    );
    let plan = fixture.plan();
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        note(&outcome, "version.plist-template"),
        "notes: {:#?}",
        outcome.notes
    );
}

#[test]
fn a_stage_whose_app_bundle_id_does_not_match_is_reported() {
    let fixture = Fixture::mac();
    let mut command = CommandSpec::new(fixture::true_program());
    command.env.insert(
        "GLANCE_REAL_INPUT_APP".to_owned(),
        fixture
            .home
            .join("dev/glance-v13/t84/dist/Glance.app")
            .to_string_lossy()
            .into_owned(),
    );
    command.env.insert(
        "GLANCE_REAL_INPUT_BUNDLE_ID".to_owned(),
        "com.heyimteee.glance.dev.wrong".to_owned(),
    );
    let plan = fixture.plan_with_stages(vec![stage(
        "away.app",
        1,
        Action::Command { command },
        None,
    )]);
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        has(&outcome, "app.identity"),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn a_stale_calibration_commit_blocks_an_away_run() {
    let fixture = Fixture::mac();
    let mut facts = fixture.facts.clone();
    facts.calibration =
        glance_gate::rehearse::Fact::Known(vec![glance_gate::rehearse::CalibrationRecord {
            path: fixture.root.join("tools/vsession/calibration/other.json"),
            app_commit: Some("other-commit".to_owned()),
        }]);
    let outcome = rehearse(&request_with(
        &fixture,
        Scope::Away,
        &fixture.plan(),
        &facts,
        fixture.now_ms,
        None,
    ));
    assert!(
        has(&outcome, "version.calibration-commit"),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn an_app_commit_that_does_not_match_the_plan_is_a_finding() {
    let fixture = Fixture::mac();
    let mut facts = complete_facts(&fixture);
    facts.app_commit = "other-commit".to_owned();
    let host = fixture::host(fixture.root.clone(), fixture.home.clone(), fixture.facts.os);
    let settings = fixture.settings().clone();
    let path = build_path(&PathRequest {
        scope: Scope::Away,
        host: &host,
        approval: fixture.approval(),
        settings: &settings,
        facts: &facts,
        run_id: "commit-test".to_owned(),
        require_facts: true,
        now_ms: fixture.now_ms,
    })
    .expect("path");
    let outcome = rehearse(&Request {
        scope: Scope::Away,
        plan: &path.plan,
        settings: &path.away.settings,
        approval: &path.away.approval,
        root: &fixture.root,
        token_path: None,
        now_ms: fixture.now_ms,
        facts: &fixture.facts,
        schedule: ScheduleOptions::default(),
    });
    assert!(
        has(&outcome, "app.commit-plan"),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn a_quick_build_as_the_fixed_or_release_app_is_a_finding() {
    let fixture = Fixture::mac();
    let fixed = fixture
        .home
        .join("dev/glance-v13/t84/dist/Glance.app/Contents/Resources");
    fs::write(fixed.join("GlanceBuildKind"), "quick\n").expect("quick marker");
    let outcome = run(&fixture, Scope::Away, &fixture.plan());
    assert!(
        outcome.findings.iter().any(|finding| {
            finding.code == "app.quick-build" && finding.problem.contains("fixed test app")
        }),
        "findings: {:#?}",
        outcome.findings
    );

    let fixture = Fixture::mac();
    let release_dir = fixture.root.join("dist/Glance.app/Contents/Resources");
    fs::write(release_dir.join("GlanceBuildKind"), "quick\n").expect("quick marker");
    let plan = release(&fixture);
    let outcome = run(&fixture, Scope::Release, &plan);
    assert!(
        outcome.findings.iter().any(|finding| {
            finding.code == "app.quick-build" && finding.problem.contains("release app")
        }),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn a_taken_tag_is_refused() {
    let fixture = Fixture::mac();
    let mut facts = fixture.facts.clone();
    facts.tags = glance_gate::rehearse::Fact::Known(vec!["v1.3.5".to_owned()]);
    let plan = fixture.plan();
    let away = rehearse(&request_with(
        &fixture,
        Scope::Away,
        &plan,
        &facts,
        fixture.now_ms,
        None,
    ));
    assert!(note(&away, "version.tag-taken"), "notes: {:#?}", away.notes);
    let release_plan = release(&fixture);
    let release = rehearse(&request_with(
        &fixture,
        Scope::Release,
        &release_plan,
        &facts,
        fixture.now_ms,
        None,
    ));
    assert!(
        has(&release, "version.tag-taken"),
        "findings: {:#?}",
        release.findings
    );
}

#[test]
fn the_bash32_empty_array_is_reported() {
    let fixture = Fixture::mac();
    fixture.write(
        "scripts/features.sh",
        "#!/bin/bash\nset -euo pipefail\nFEATURES=()\ncargo build \"${FEATURES[@]}\"\n",
        true,
    );
    let plan = fixture.plan_with_stages(vec![stage(
        "away.features",
        1,
        Action::Command {
            command: CommandSpec::new(fixture.root.join("scripts/features.sh").to_string_lossy()),
        },
        None,
    )]);
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        outcome.findings.iter().any(|finding| {
            finding.code == "script.bash32"
                && finding
                    .incident
                    .as_deref()
                    .is_some_and(|incident| incident.contains("bash 3.2"))
        }),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn the_guarded_bash32_array_is_not_reported() {
    let fixture = Fixture::mac();
    fixture.write(
        "scripts/features.sh",
        "#!/bin/bash\nset -euo pipefail\nFEATURES=()\ncargo build ${FEATURES[@]+\"${FEATURES[@]}\"}\n",
        true,
    );
    let plan = fixture.plan_with_stages(vec![stage(
        "away.features",
        1,
        Action::Command {
            command: CommandSpec::new(fixture.root.join("scripts/features.sh").to_string_lossy()),
        },
        None,
    )]);
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        !has(&outcome, "script.bash32"),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn a_script_syntax_error_is_reported() {
    let fixture = Fixture::mac();
    fixture.write("scripts/broken.sh", "#!/bin/sh\nset -u\nif [; then\n", true);
    let plan = fixture.plan_with_stages(vec![stage(
        "away.broken",
        1,
        Action::Command {
            command: CommandSpec::new(fixture.root.join("scripts/broken.sh").to_string_lossy()),
        },
        None,
    )]);
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        has(&outcome, "script.syntax"),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn every_problem_is_reported_at_once() {
    let mut fixture = Fixture::mac();
    fixture.write(
        "Cargo.lock",
        "[[package]]\nname = \"glance-core\"\nversion = \"1.3.4\"\n",
        false,
    );
    fixture.facts.tags = glance_gate::rehearse::Fact::Known(vec!["v1.3.5".to_owned()]);
    let plan = fixture.plan_with_stages(vec![fixture::stage(
        "away.step",
        1,
        Action::Command {
            command: CommandSpec::new(fixture.root.join("scripts/needs-out.sh").to_string_lossy()),
        },
        None,
    )]);
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        has(&outcome, "script.env"),
        "findings: {:#?}",
        outcome.findings
    );
    assert!(
        has(&outcome, "version.cargo-lock"),
        "findings: {:#?}",
        outcome.findings
    );
    assert!(
        note(&outcome, "version.tag-taken"),
        "notes: {:#?}",
        outcome.notes
    );
    assert!(outcome.token.is_none());
}

#[test]
fn no_stage_process_is_started() {
    let fixture = Fixture::mac();
    let fired = fixture.temp.join("sentinel-fired");
    fixture.write(
        "scripts/sentinel.sh",
        &format!(
            "#!/bin/sh\nset -u\necho started > \"{}\"\n",
            fired.display()
        ),
        true,
    );
    let plan = fixture.plan_with_stages(vec![stage(
        "away.sentinel",
        1,
        Action::Command {
            command: CommandSpec::new(fixture.root.join("scripts/sentinel.sh").to_string_lossy()),
        },
        None,
    )]);
    let _ = run(&fixture, Scope::Away, &plan);
    assert!(!fired.exists(), "the rehearsal executed a stage command");
}

#[test]
fn a_missing_record_stage_is_reported() {
    let fixture = Fixture::mac();
    let plan = fixture.plan_with_stages(vec![fixture::stage(
        "away.step",
        1,
        Action::Command {
            command: CommandSpec::new(fixture::true_program()),
        },
        None,
    )]);
    let outcome = run(&fixture, Scope::Away, &plan);
    assert!(
        has(&outcome, "plan.record-missing"),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn the_token_key_ignores_the_approval_words() {
    let fixture = Fixture::mac();
    let stage_with = |words: &str| {
        let mut command = CommandSpec::new(fixture::true_program());
        command.args = vec!["--user-approved-away".to_owned(), words.to_owned()];
        fixture::stage("away.approval", 1, Action::Command { command }, None)
    };
    let mut first = fixture.plan_with_stages(vec![stage_with("coffee break")]);
    first.approval = Some(fixture.approval().clone());
    let mut second = fixture.plan_with_stages(vec![stage_with("away again")]);
    second.approval = Some(
        glance_gate::plan::AwayApproval::new_at("away again", fixture.now_ms).expect("approval"),
    );
    let key_one = glance_gate::rehearse::key(
        Scope::Away,
        &first,
        fixture.settings(),
        ScheduleOptions::default(),
        &fixture.root,
    );
    let key_two = glance_gate::rehearse::key(
        Scope::Away,
        &second,
        fixture.settings(),
        ScheduleOptions::default(),
        &fixture.root,
    );
    assert_eq!(key_one, key_two, "a fresh approval is not a new input");
}

#[test]
fn the_token_key_matches_default_prepare_words_with_prepared_away_paths() {
    // Regression guard (F2): `prepare --for away` with no `--away-words` uses the literal word
    // "prepare", which is a substring of `prepared-away` paths in the away plan. A global string
    // replace rewrote those paths and made the real `run --mode away` reject the token.
    let fixture = Fixture::mac();
    let host = fixture::host(fixture.root.clone(), fixture.home.clone(), fixture.facts.os);
    let facts = AwayFacts {
        app_commit: fixture::APP_COMMIT.to_owned(),
        app_code_sha256: "fixed-sha".to_owned(),
        app_bundle_id: "com.heyimteee.glance.dev".to_owned(),
        settings_open_mb: "33.0".to_owned(),
        settings_closed_mb: "29.4".to_owned(),
    };
    let prepared_dir = fixture.root.join("target/glance-gate/prepared-away");
    let key_for = |words: &str, out_name: &str, prep: std::path::PathBuf| {
        let settings = glance_gate::away::AwaySettings {
            out_dir: fixture.temp.join(out_name),
            prepared_dir: prep,
            ..fixture.settings().clone()
        };
        let approval =
            glance_gate::plan::AwayApproval::new_at(words, fixture.now_ms).expect("approval");
        let plan = glance_gate::away::plan_away(
            &host,
            &glance_gate::away::AwayRequest {
                run_id: format!("run-{out_name}"),
                approval,
                settings: settings.clone(),
                facts: facts.clone(),
                require_facts: true,
                now_ms: fixture.now_ms,
            },
        )
        .expect("away plan");
        glance_gate::rehearse::key(
            Scope::Away,
            &plan.plan,
            &settings,
            ScheduleOptions::default(),
            &fixture.root,
        )
    };
    let prepare_key = key_for("prepare", "prep", prepared_dir.clone());
    let away_word_key = key_for("away", "away-word", prepared_dir.clone());
    let real_key = key_for("i am away now", "real", prepared_dir.clone());
    let other_prep_key = key_for(
        "i am away now",
        "other-prep",
        fixture.root.join("target/glance-gate/prepared-other"),
    );
    assert_eq!(
        prepare_key, real_key,
        "default `prepare` words must not rewrite `prepared-away` paths"
    );
    assert_eq!(
        away_word_key, real_key,
        "`away` words must not rewrite `prepared-away` paths"
    );
    assert_ne!(
        real_key, other_prep_key,
        "a different prepared directory must still change the key"
    );
}

#[test]
fn a_rehearsal_plan_and_a_run_plan_with_the_same_facts_key_the_same() {
    let fixture = Fixture::mac();
    let host = fixture::host(fixture.root.clone(), fixture.home.clone(), fixture.facts.os);
    let facts = AwayFacts {
        app_commit: fixture::APP_COMMIT.to_owned(),
        app_code_sha256: "fixed-sha".to_owned(),
        app_bundle_id: "com.heyimteee.glance.dev".to_owned(),
        settings_open_mb: "28.0".to_owned(),
        settings_closed_mb: "24.4".to_owned(),
    };
    let rehearsal_settings = glance_gate::away::AwaySettings {
        out_dir: fixture.temp.join("rehearsal-out"),
        ..fixture.settings().clone()
    };
    let rehearsal = plan_away(
        &host,
        &AwayRequest {
            approval: fixture.approval().clone(),
            settings: rehearsal_settings,
            facts: facts.clone(),
            run_id: "rehearsal-1234".to_owned(),
            require_facts: false,
            now_ms: fixture.now_ms,
        },
    )
    .expect("rehearsal plan");
    let run_settings = glance_gate::away::AwaySettings {
        out_dir: fixture.temp.join("away/run-5678"),
        ..fixture.settings().clone()
    };
    let run = plan_away(
        &host,
        &AwayRequest {
            approval: fixture.approval().clone(),
            settings: run_settings,
            facts,
            run_id: "run-5678".to_owned(),
            require_facts: true,
            now_ms: fixture.now_ms,
        },
    )
    .expect("run plan");
    let rehearsal_key = glance_gate::rehearse::key(
        Scope::Away,
        &rehearsal.plan,
        &rehearsal.settings,
        ScheduleOptions::default(),
        &fixture.root,
    );
    let run_key = glance_gate::rehearse::key(
        Scope::Away,
        &run.plan,
        &run.settings,
        ScheduleOptions::default(),
        &fixture.root,
    );
    assert_eq!(
        rehearsal_key, run_key,
        "the token a rehearsal writes must unlock the run it rehearsed"
    );
}

#[test]
fn the_release_scope_walks_the_release_path_and_has_its_own_token() {
    let fixture = Fixture::mac();
    let away = AwayPlan {
        plan: fixture.plan(),
        approval: fixture.approval().clone(),
        settings: fixture.settings().clone(),
        facts: complete_facts(&fixture),
        estimate_ms: 0,
        deferred_ms: 0,
    };
    let plan = release_plan(&away.plan.host, &away, fixture.approval());
    let outcome = run(&fixture, Scope::Release, &plan);
    assert!(
        outcome.findings.is_empty(),
        "findings: {:#?}",
        outcome.findings
    );
    let token = outcome.token.expect("release token");
    assert!(token.host_verified);
    let path = fixture
        .root
        .join("target/glance-gate/rehearsal-release.json");
    assert!(path.is_file());
    verify(&request_with(
        &fixture,
        Scope::Release,
        &plan,
        &fixture.facts,
        fixture.now_ms,
        Some(&path),
    ))
    .expect("release token verifies");
    let error = verify(&request_with(
        &fixture,
        Scope::Away,
        &plan,
        &fixture.facts,
        fixture.now_ms,
        Some(&path),
    ))
    .expect_err("a release token never unlocks away");
    assert!(error.to_string().contains("away"), "error: {error}");
    let missing = fixture.root.join("no-such-token.json");
    let error = require_start(&request_with(
        &fixture,
        Scope::Release,
        &plan,
        &fixture.facts,
        fixture.now_ms,
        Some(&missing),
    ))
    .expect_err("release refuses without a token");
    assert!(
        error.iter().any(|finding| finding.code == "token.missing"),
        "findings: {:#?}",
        error
    );
}

#[test]
fn a_missing_host_fact_blocks_the_token() {
    let fixture = Fixture::mac();
    let plan = fixture.plan();
    let mut facts = fixture.facts.clone();
    facts.environment = glance_gate::rehearse::Fact::Unreadable("no display".to_owned());
    let outcome = rehearse(&request_with(
        &fixture,
        Scope::Away,
        &plan,
        &facts,
        fixture.now_ms,
        None,
    ));
    assert!(outcome.passed(), "findings: {:#?}", outcome.findings);
    assert!(
        outcome
            .token
            .as_ref()
            .is_some_and(|token| !token.host_verified)
    );
    assert!(
        outcome
            .notes
            .iter()
            .any(|note| note.code == "host.environment" && note.line().contains("not checked here")),
        "notes: {:#?}",
        outcome.notes
    );
}

#[test]
fn a_low_disk_is_reported() {
    let fixture = Fixture::mac();
    let mut facts = fixture.facts.clone();
    facts.disk = glance_gate::rehearse::Fact::Known(1024 * 1024 * 1024);
    let plan = fixture.plan();
    let outcome = rehearse(&request_with(
        &fixture,
        Scope::Away,
        &plan,
        &facts,
        fixture.now_ms,
        None,
    ));
    assert!(
        has(&outcome, "disk.low"),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn a_release_without_a_calibration_record_is_refused() {
    let fixture = Fixture::mac();
    let away = AwayPlan {
        plan: fixture.plan(),
        approval: fixture.approval().clone(),
        settings: fixture.settings().clone(),
        facts: complete_facts(&fixture),
        estimate_ms: 0,
        deferred_ms: 0,
    };
    let plan = release_plan(&away.plan.host, &away, fixture.approval());
    let mut facts = fixture.facts.clone();
    facts.calibration = glance_gate::rehearse::Fact::Missing;
    let outcome = rehearse(&request_with(
        &fixture,
        Scope::Release,
        &plan,
        &facts,
        fixture.now_ms,
        None,
    ));
    assert!(
        has(&outcome, "version.calibration-missing"),
        "findings: {:#?}",
        outcome.findings
    );
}

#[test]
fn a_measured_app_with_the_users_own_identity_is_refused() {
    let fixture = Fixture::mac();
    fixture.write_app(
        "release app",
        &fixture.root.join("dist/Glance.app"),
        "com.heyimteee.glance",
    );
    let plan = release(&fixture);
    let outcome = run(&fixture, Scope::Release, &plan);
    assert!(
        outcome
            .findings
            .iter()
            .any(|finding| finding.code == "app.production-id"),
        "findings: {:#?}",
        outcome.findings
    );
}
