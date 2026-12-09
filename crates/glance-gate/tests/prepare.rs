//! `prepare --for away` tests: the manifest is bound to the plan, settings and every compiled
//! tool; a missing or stale preparation is a named refusal, never a silent away run.

mod fixture;
mod support;

use glance_gate::away::{AwayFacts, AwayRequest, plan_away};
use glance_gate::prepare::{PrepareRequest, prepare, require_prepared, write_manifest};
use glance_gate::rehearse::{Fact, HostFacts, ProcessFact};
use glance_gate::schedule::ScheduleOptions;
use glance_gate::stage::{AppRole, Tool};

use fixture::Fixture;
use support::{FakeExecution, FakeExecutor, ScriptedGuard, VirtualClock};

fn facts() -> AwayFacts {
    AwayFacts {
        app_commit: fixture::APP_COMMIT.to_owned(),
        app_code_sha256: "fixed-sha".to_owned(),
        app_bundle_id: "com.heyimteee.glance.dev".to_owned(),
        settings_open_mb: "28.0".to_owned(),
        settings_closed_mb: "24.4".to_owned(),
    }
}

fn host(fixture: &Fixture) -> glance_gate::plan::Host {
    let mut host = fixture::host(fixture.root.clone(), fixture.home.clone(), fixture.facts.os);
    host.app.fixed = fixture.root.join("dist/Glance Dev.app");
    host
}

/// The facts a real run resolves from the app preparation just built. Tests start with
/// pre-build request facts, so the expectation after `prepare` uses this.
fn resolved_facts(
    fixture: &Fixture,
    host: &glance_gate::plan::Host,
    mut facts: AwayFacts,
) -> AwayFacts {
    if let Fact::Known(value) = fixture.facts.app_commit(&host.app.fixed) {
        facts.app_commit = value;
    }
    if let Fact::Known(value) = fixture.facts.app_code_sha256(&host.app.fixed) {
        facts.app_code_sha256 = value;
    }
    if let Fact::Known(value) = fixture.facts.app_bundle_id(&host.app.fixed) {
        facts.app_bundle_id = value;
    }
    facts
}

fn request<'a>(
    fixture: &'a Fixture,
    host: &'a glance_gate::plan::Host,
    facts: &'a AwayFacts,
) -> PrepareRequest<'a> {
    PrepareRequest {
        host,
        settings: fixture.settings(),
        approval: fixture.approval(),
        facts,
        run_id: "prepare-test".to_owned(),
        now_ms: fixture.now_ms,
        token_path: fixture.temp.join("rehearsal-away.json"),
        schedule: ScheduleOptions::default(),
        quit_helper_source: fixture.root.join("scripts/quit-glance.swift"),
    }
}

fn plan(
    fixture: &Fixture,
    host: &glance_gate::plan::Host,
    facts: &AwayFacts,
) -> glance_gate::away::AwayPlan {
    plan_away(
        host,
        &AwayRequest {
            approval: fixture.approval().clone(),
            settings: fixture.settings().clone(),
            facts: facts.clone(),
            run_id: "prepare-test".to_owned(),
            require_facts: true,
            now_ms: fixture.now_ms,
        },
    )
    .expect("away plan")
}

#[test]
fn prepare_writes_a_manifest_that_unlocks_the_away_run() {
    let fixture = Fixture::mac();
    let host = host(&fixture);
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let mut executor = FakeExecutor {
        write_to_disk: true,
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    };
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut support::RecordingJournal::default(),
        &fixture.facts,
    );
    assert!(outcome.ready, "{:#?}", outcome.findings);
    let manifest = outcome.manifest.expect("manifest");
    assert!(
        fixture
            .settings()
            .prepared_dir
            .join("prepared-away.json")
            .exists()
    );
    assert!(manifest.key.starts_with("blake3:"));
    assert!(manifest.tools.contains_key("real-input-gate"));
    assert!(manifest.tools.contains_key("settings-level-order"));

    let away = plan(
        &fixture,
        &host,
        &resolved_facts(&fixture, &host, facts.clone()),
    );
    let checked = require_prepared(
        request.host,
        &away.plan,
        request.settings,
        ScheduleOptions::default(),
    )
    .expect("the fresh preparation unlocks the plan");
    assert_eq!(checked.key, manifest.key);

    // Only the bundle that is compared and never launched may carry the user's own identity.
    let production: Vec<_> = executor
        .commands
        .iter()
        .filter(|command| {
            command.args.iter().any(|arg| arg == "--production")
                || command.env.get("GLANCE_BUNDLE_ID").map(String::as_str)
                    == Some("com.heyimteee.glance")
        })
        .map(|command| command.env["GLANCE_APP_NAME"].as_str())
        .collect();
    assert_eq!(production, ["GlanceProduction"]);

    // The hidden chain must run through the shipped focus path (--no-settings-qa, no
    // --activation-debug), never through GLANCE_SETTINGS_QA_DIR (#175).
    let chain = executor
        .commands
        .iter()
        .find(|command| {
            command.program.ends_with("vsession-scenario")
                && command.args.first().map(String::as_str) == Some("chain")
        })
        .expect("prepare ran the hidden chain");
    assert!(
        chain.args.iter().any(|arg| arg == "--no-settings-qa"),
        "prepare hidden chain must pass --no-settings-qa: {:?}",
        chain.args
    );
    assert!(
        !chain.args.iter().any(|arg| arg == "--activation-debug"),
        "prepare hidden chain must not pass --activation-debug: {:?}",
        chain.args
    );
}

/// `app.commit-plan` is checked against the app preparation just built, not against the facts
/// the CLI resolved before the rebuild. Starting with the old commit must not make preparation
/// fail; the plan now records the freshly built app's commit, digest and bundle id while the
/// Settings ceilings survive from the request.
#[test]
fn prepare_refreshes_the_app_facts_the_build_changed() {
    let fixture = Fixture::mac();
    let host = host(&fixture);
    let mut facts = facts();
    facts.app_commit = "old-commit".to_owned();
    facts.app_code_sha256 = "old-sha".to_owned();
    facts.settings_open_mb = "31.5".to_owned();
    facts.settings_closed_mb = "27.5".to_owned();
    let request = request(&fixture, &host, &facts);
    let mut executor = FakeExecutor {
        write_to_disk: true,
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    };
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut support::RecordingJournal::default(),
        &fixture.facts,
    );
    assert!(outcome.ready, "{:#?}", outcome.findings);
    assert!(
        !outcome
            .findings
            .iter()
            .any(|finding| finding.contains("app.commit-plan")),
        "{:#?}",
        outcome.findings
    );

    // The manifest must cover the plan the away run will build after its own fact resolution:
    // new commit, new executable digest, same bundle id, and the request's ceilings unchanged.
    let expected = plan(
        &fixture,
        &host,
        &resolved_facts(&fixture, &host, facts.clone()),
    );
    require_prepared(
        &host,
        &expected.plan,
        fixture.settings(),
        ScheduleOptions::default(),
    )
    .expect("the manifest covers the freshly built app and the request's other facts");
}

/// The refresh runs only after the bundle build succeeded. A builder that exits 0 but leaves no
/// app is still a named refusal, not a refreshed plan over a stale bundle.
#[test]
fn a_build_that_leaves_no_app_still_fails_before_the_facts_refresh() {
    let fixture = Fixture::mac();
    let host = host(&fixture);
    std::fs::remove_dir_all(host.app.fixed.clone()).expect("remove the built app");
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let mut executor = FakeExecutor {
        write_to_disk: true,
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    };
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut support::RecordingJournal::default(),
        &fixture.facts,
    );
    assert!(!outcome.ready);
    assert!(
        outcome
            .findings
            .iter()
            .any(|finding| finding.contains("left no") && finding.contains("Glance Dev.app")),
        "{:#?}",
        outcome.findings
    );
}

/// While the user works, their `/Applications/Glance.app` is naturally running and there is no
/// real away approval yet. Prepare's rehearsal may cover the plan with a synthetic approval, but
/// it must never quit or touch that app.
#[test]
fn prepare_rehearses_beside_a_running_user_glance_without_touching_it() {
    let fixture = Fixture::mac();
    let host = host(&fixture);
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let mut host_facts = fixture.facts.clone();
    host_facts.processes = Fact::Known(vec![ProcessFact {
        pid: 12345,
        command: "/Applications/Glance.app/Contents/MacOS/Glance".to_owned(),
    }]);
    let mut executor = FakeExecutor {
        write_to_disk: true,
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    };
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut support::RecordingJournal::default(),
        &host_facts,
    );
    assert!(outcome.ready, "{:#?}", outcome.findings);
    assert!(
        !outcome
            .findings
            .iter()
            .any(|finding| finding.contains("approval.scope")),
        "prepare's rehearsal must not fail approval.scope: {:#?}",
        outcome.findings
    );

    // Prepare only compiles the quit helper. It never starts it, and it never runs the away
    // runner's user-Glance quit path.
    assert!(
        executor
            .commands
            .iter()
            .all(|command| !command.program.ends_with("quit-glance")),
        "prepare started the quit helper: {:#?}",
        executor
            .commands
            .iter()
            .map(|command| command.program.clone())
            .collect::<Vec<_>>()
    );

    // The synthetic permission is a rehearsal detail only: the real approval still builds the
    // same plan key, so the manifest unlocks the away run; the standalone rehearsal test proves
    // that the real approval still reports approval.scope when it lacks the permission.
    let away = plan(
        &fixture,
        &host,
        &resolved_facts(&fixture, &host, facts.clone()),
    );
    require_prepared(
        &host,
        &away.plan,
        fixture.settings(),
        ScheduleOptions::default(),
    )
    .expect("the synthetic permission does not change the plan key");
}

/// Finding 4a (review item 17): the hidden chain and the hidden fidelity half both drive the
/// fixed app through the same compiled tools, so both must receive the explicit fixed app and
/// tool paths. Removing `VSESSION_FIXED` from prepare's shared environment must fail this test.
#[test]
fn the_hidden_chain_and_fidelity_receive_the_fixed_app_and_its_tools() {
    let fixture = Fixture::mac();
    let host = host(&fixture);
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let mut executor = FakeExecutor {
        write_to_disk: true,
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    };
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut support::RecordingJournal::default(),
        &fixture.facts,
    );
    assert!(outcome.ready, "{:#?}", outcome.findings);

    let chain = executor
        .commands
        .iter()
        .find(|command| {
            command.program.ends_with("vsession-scenario")
                && command.args.iter().any(|arg| arg == "chain")
        })
        .expect("the hidden chain command");
    let fidelity = executor
        .commands
        .iter()
        .find(|command| {
            command.program == "python3" && command.args.iter().any(|arg| arg == "--hidden-only")
        })
        .expect("the hidden fidelity command");

    let expected = [
        ("VSESSION_FIXED", host.app(AppRole::Fixed)),
        ("VSESSION_CTL", host.tool(Tool::Ctl)),
        ("VSESSION_DYLIB", host.tool(Tool::Dylib)),
        ("VSESSION_SCENARIO", host.tool(Tool::Scenario)),
    ];
    for (key, value) in expected {
        assert_eq!(
            chain.env.get(key),
            Some(&value),
            "the hidden chain does not run the fixed app's {key}"
        );
        assert_eq!(
            fidelity.env.get(key),
            Some(&value),
            "the hidden fidelity half does not run the fixed app's {key}"
        );
    }
}

#[test]
fn a_changed_compiled_tool_invalidates_the_preparation() {
    let fixture = Fixture::mac();
    let host = host(&fixture);
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let mut executor = FakeExecutor {
        write_to_disk: true,
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    };
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut support::RecordingJournal::default(),
        &fixture.facts,
    );
    assert!(outcome.ready, "{:#?}", outcome.findings);
    std::fs::write(
        fixture.settings().prepared_dir.join("settings-level-order"),
        "#!/bin/sh\necho changed\n",
    )
    .expect("change the tool");
    let away = plan(&fixture, &host, &facts);
    let problems = require_prepared(
        request.host,
        &away.plan,
        request.settings,
        ScheduleOptions::default(),
    )
    .expect_err("changed tool");
    assert!(
        problems.iter().any(|problem| problem.contains("changed")),
        "{problems:?}"
    );
}

#[test]
fn a_changed_setting_invalidates_the_preparation() {
    let fixture = Fixture::mac();
    let host = host(&fixture);
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let mut executor = FakeExecutor {
        write_to_disk: true,
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    };
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut support::RecordingJournal::default(),
        &fixture.facts,
    );
    assert!(outcome.ready, "{:#?}", outcome.findings);
    let mut changed = fixture.settings().clone();
    changed.quiet_seconds = 60;
    let changed_request = PrepareRequest {
        host: request.host,
        settings: &changed,
        approval: request.approval,
        facts: request.facts,
        run_id: request.run_id.clone(),
        now_ms: request.now_ms,
        token_path: request.token_path.clone(),
        schedule: request.schedule,
        quit_helper_source: request.quit_helper_source.clone(),
    };
    let away = plan(&fixture, changed_request.host, changed_request.facts);
    let problems = require_prepared(
        request.host,
        &away.plan,
        &changed,
        ScheduleOptions::default(),
    )
    .expect_err("changed setting");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("does not cover these inputs")),
        "{problems:?}"
    );
}

#[test]
fn a_missing_tool_source_is_named_before_anything_starts() {
    let fixture = Fixture::mac();
    std::fs::remove_file(fixture.root.join("scripts/real_input_gate.swift"))
        .expect("remove source");
    let host = host(&fixture);
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let mut executor = FakeExecutor {
        write_to_disk: true,
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    };
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut support::RecordingJournal::default(),
        &fixture.facts,
    );
    assert!(!outcome.ready);
    assert!(
        outcome
            .findings
            .iter()
            .any(|finding| finding.contains("real_input_gate.swift")),
        "{:#?}",
        outcome.findings
    );
}

#[test]
fn a_failed_hidden_stage_makes_the_preparation_not_ready() {
    let fixture = Fixture::mac();
    let host = host(&fixture);
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let mut executor = FakeExecutor {
        fail_program: Some("vsession-scenario".to_owned()),
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    };
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut support::RecordingJournal::default(),
        &fixture.facts,
    );
    assert!(!outcome.ready);
    assert!(
        outcome
            .findings
            .iter()
            .any(|finding| finding.contains("hidden gate")),
        "{:#?}",
        outcome.findings
    );
    assert!(outcome.manifest.is_none());
}

#[test]
fn a_manifest_without_its_key_is_not_a_preparation() {
    let root = std::env::temp_dir().join(format!(
        "glance-gate-prepare-empty-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&root).expect("root");
    let fixture = Fixture::mac();
    let host = host(&fixture);
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let away = plan(&fixture, &host, &facts);
    let path = request.settings.prepared_dir.join("prepared-away.json");
    write_manifest(
        &path,
        &glance_gate::prepare::PreparedManifest {
            schema: 1,
            key: String::new(),
            created_ms: 0,
            run_id: "x".to_owned(),
            hidden_run_id: "x-hidden".to_owned(),
            prepared_dir: request.settings.prepared_dir.to_string_lossy().into_owned(),
            out_dir: request.settings.out_dir.to_string_lossy().into_owned(),
            quit_helper: String::new(),
            hidden_chain: String::new(),
            hidden_fidelity: String::new(),
            tools: Default::default(),
            evidence: Default::default(),
            rehearsal_token: String::new(),
        },
    )
    .expect("write");
    let problems = require_prepared(
        request.host,
        &away.plan,
        request.settings,
        ScheduleOptions::default(),
    )
    .expect_err("empty key");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("does not cover these inputs")),
        "{problems:?}"
    );
    drop(std::fs::remove_dir_all(&root));
}

/// The hidden chain's typed document. `user_invalid` names the one safety failure; `source` is
/// the scenario's `user_input_source`, so a test can prove that only the detector may excuse it.
fn chain_output(user_invalid: bool, source: &str) -> String {
    chain_output_with(user_invalid, source, "user")
}

/// A chain document with an explicit attribution. A process-posted event (`pid != 0`) is
/// attributed `harness` by the scenario, never `user`, so it must not buy a retry.
fn chain_output_with(user_invalid: bool, source: &str, attribution: &str) -> String {
    let (ok, pass, fail, checks) = if user_invalid {
        (
            false,
            1,
            1,
            vec![
                serde_json::json!({
                    "id": "real_cursor_unchanged",
                    "ok": false,
                    "detail": {"attribution": attribution, "user_input_source": source}
                }),
                serde_json::json!({"id": "other", "ok": true, "detail": {}}),
            ],
        )
    } else {
        (
            true,
            1,
            0,
            vec![serde_json::json!({"id": "other", "ok": true, "detail": {}})],
        )
    };
    serde_json::to_string_pretty(&serde_json::json!({
        "ok": ok,
        "scenario": "chain",
        "session": "fixture",
        "pass": pass,
        "fail": fail,
        "scenarios": [{
            "scenario": "hidden-flow",
            "pass": pass,
            "fail": fail,
            "checks": checks
        }]
    }))
    .expect("chain JSON")
}

fn chain_failure(output: String) -> FakeExecution {
    let mut execution = FakeExecution::fail(1);
    execution.output = output;
    execution
}

fn chain_calls(executor: &FakeExecutor) -> usize {
    executor
        .commands
        .iter()
        .filter(|command| command.args.iter().any(|arg| arg == "prepare-hidden-chain"))
        .count()
}

#[test]
fn a_hidden_chain_disturbed_only_by_the_user_is_retried() {
    let fixture = Fixture::mac();
    let host = host(&fixture);
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let mut executor = FakeExecutor {
        write_to_disk: true,
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    }
    .with_arg_executions(
        "prepare-hidden-chain",
        vec![
            chain_failure(chain_output(true, "detector")),
            FakeExecution::pass(chain_output(false, "detector")),
        ],
    );
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut support::RecordingJournal::default(),
        &fixture.facts,
    );
    assert!(outcome.ready, "{:#?}", outcome.findings);
    assert_eq!(chain_calls(&executor), 2);
    assert!(
        outcome
            .notes
            .iter()
            .any(|note| note.contains("attempt 1 invalid")),
        "{:#?}",
        outcome.notes
    );
    let document =
        std::fs::read_to_string(fixture.settings().prepared_dir.join("hidden-chain.json"))
            .expect("the second attempt's document");
    assert!(document.contains("\"ok\": true"), "{document}");
}

/// SHOULD-1: `prepare --for away` is the real CLI path that runs the hidden chain, and it never
/// started a user-input detector of its own. When the hidden gate's detector is gone (a tap that
/// died), the documented hidden-chain retry could not fire: the chain got a dead watch and
/// `user_input_alive` was false. The guard here starts with no watch and only models the tap
/// exiting, so the test shows the reachable-in-production path, not a hand-wired watch.
#[test]
fn the_hidden_chain_starts_one_replacement_detector_in_the_watch_directory() {
    let fixture = Fixture::mac();
    let host = host(&fixture);
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let mut executor = FakeExecutor {
        write_to_disk: true,
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    }
    .with_arg_executions(
        "prepare-hidden-chain",
        vec![
            chain_failure(chain_output(true, "detector")),
            FakeExecution::pass(chain_output(false, "detector")),
        ],
    );
    let mut guard = ScriptedGuard::healthy().with_detector_exiting_on_hidden_end();
    // Create the watch file on disk just as the real detector does, so the hidden gate calls
    // `executor.set_user_input_watch` and this test exercises the real override path (F1).
    guard.user_input_lines = Some("{\"ts\":1.0,\"x\":0,\"y\":0,\"type\":5,\"pid\":0}\n".to_owned());
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut guard,
        &mut support::RecordingJournal::default(),
        &fixture.facts,
    );
    assert!(outcome.ready, "{:#?}", outcome.findings);
    assert_eq!(
        chain_calls(&executor),
        2,
        "attempt 1 must retry and attempt 2 pass"
    );

    // The replacement lives in the dedicated watch directory, never as a file directly inside
    // target/glance-gate/ beside the journals.
    let watch_dir = host.root.join("target/glance-gate/watch");
    let watch = watch_dir.join("user-input-prepare-prepare-test.jsonl");
    assert_eq!(
        guard.user_input_starts.last(),
        Some(&watch),
        "{:?}",
        guard.user_input_starts
    );
    assert!(
        watch_dir.is_dir(),
        "prepare must create {}",
        watch_dir.display()
    );

    // The hidden gate's detector died, then exactly one replacement started: two spawns over the
    // whole command, never two detectors running together.
    assert_eq!(
        guard.user_input_spawns.len(),
        2,
        "{:?}",
        guard.user_input_spawns
    );
    assert_eq!(guard.user_input_spawns.last(), Some(&watch));

    let chain = executor
        .commands
        .iter()
        .find(|command| command.args.iter().any(|arg| arg == "prepare-hidden-chain"))
        .expect("the hidden chain command");
    assert_eq!(
        chain.env.get("GLANCE_USER_INPUT_WATCH"),
        Some(&watch.to_string_lossy().into_owned()),
        "the hidden chain must read the detector's file"
    );
    assert!(
        outcome
            .notes
            .iter()
            .any(|note| note.contains("attempt 1 invalid")),
        "{:#?}",
        outcome.notes
    );
}

/// The other half of SHOULD-1: when the hidden gate's detector is still alive, prepare reuses it.
/// Starting a detector again silently keeps the live process's old file, so a second start would
/// only look like a second detector; the chain must get the one live watch.
#[test]
fn the_hidden_chain_reuses_the_one_live_detector() {
    let fixture = Fixture::mac();
    let host = host(&fixture);
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let mut executor = FakeExecutor {
        write_to_disk: true,
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    }
    .with_arg_executions(
        "prepare-hidden-chain",
        vec![
            chain_failure(chain_output(true, "detector")),
            FakeExecution::pass(chain_output(false, "detector")),
        ],
    );
    let mut guard = ScriptedGuard::healthy();
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut guard,
        &mut support::RecordingJournal::default(),
        &fixture.facts,
    );
    assert!(outcome.ready, "{:#?}", outcome.findings);
    let hidden_watch = host
        .root
        .join("target/glance-gate/watch/user-input-prepare-test-hidden.jsonl");
    assert_eq!(guard.user_input_spawns, vec![hidden_watch.clone()]);
    assert_eq!(chain_calls(&executor), 2);
    let chain = executor
        .commands
        .iter()
        .find(|command| command.args.iter().any(|arg| arg == "prepare-hidden-chain"))
        .expect("the hidden chain command");
    assert_eq!(
        chain.env.get("GLANCE_USER_INPUT_WATCH"),
        Some(&hidden_watch.to_string_lossy().into_owned())
    );
}

#[test]
fn a_hidden_chain_disturbed_by_the_dylib_is_not_retried() {
    let fixture = Fixture::mac();
    let host = host(&fixture);
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let mut executor = FakeExecutor {
        write_to_disk: true,
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    }
    .with_arg_executions(
        "prepare-hidden-chain",
        vec![
            chain_failure(chain_output(true, "dylib")),
            FakeExecution::pass(chain_output(false, "detector")),
        ],
    );
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut support::RecordingJournal::default(),
        &fixture.facts,
    );
    assert!(!outcome.ready, "{:#?}", outcome.findings);
    assert_eq!(
        chain_calls(&executor),
        1,
        "a HIDIdleTime attribution is not positive proof of user input"
    );
    assert!(
        outcome
            .findings
            .iter()
            .any(|finding| finding.contains("hidden chain")),
        "{:#?}",
        outcome.findings
    );
}

#[test]
fn a_hidden_chain_disturbed_by_a_process_posted_event_is_not_retried() {
    // The scenario attributes any process-posted event (`pid != 0`) to the harness, never the
    // user, even when hardware input also arrived. That is not positive proof, so no retry.
    let fixture = Fixture::mac();
    let host = host(&fixture);
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let mut executor = FakeExecutor {
        write_to_disk: true,
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    }
    .with_arg_executions(
        "prepare-hidden-chain",
        vec![
            chain_failure(chain_output_with(true, "detector", "harness")),
            FakeExecution::pass(chain_output(false, "detector")),
        ],
    );
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut support::RecordingJournal::default(),
        &fixture.facts,
    );
    assert!(!outcome.ready, "{:#?}", outcome.findings);
    assert_eq!(
        chain_calls(&executor),
        1,
        "a process-posted event is a harness violation, not user proof"
    );
    assert!(
        outcome
            .findings
            .iter()
            .any(|finding| finding.contains("hidden chain")),
        "{:#?}",
        outcome.findings
    );
}

#[test]
fn a_hidden_chain_with_a_dead_detector_is_not_retried() {
    // The chain's document claims detector proof, but the detector is gone. A dead detector
    // cannot vouch for the missing events, so the failed chain counts at once.
    let fixture = Fixture::mac();
    let host = host(&fixture);
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let mut executor = FakeExecutor {
        write_to_disk: true,
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    }
    .with_arg_executions(
        "prepare-hidden-chain",
        vec![
            chain_failure(chain_output(true, "detector")),
            FakeExecution::pass(chain_output(false, "detector")),
        ],
    );
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy().with_dead_detector(),
        &mut support::RecordingJournal::default(),
        &fixture.facts,
    );
    assert!(!outcome.ready, "{:#?}", outcome.findings);
    assert_eq!(
        chain_calls(&executor),
        1,
        "a dead detector cannot buy the chain a retry"
    );
    assert!(
        outcome
            .findings
            .iter()
            .any(|finding| finding.contains("hidden chain")),
        "{:#?}",
        outcome.findings
    );
}

#[test]
fn a_hidden_chain_disturbed_three_times_never_gets_a_fourth_attempt() {
    let fixture = Fixture::mac();
    let host = host(&fixture);
    let facts = facts();
    let request = request(&fixture, &host, &facts);
    let mut executor = FakeExecutor {
        write_to_disk: true,
        scenario_output_from_start: true,
        ..FakeExecutor::default()
    }
    .with_arg_executions(
        "prepare-hidden-chain",
        vec![
            chain_failure(chain_output(true, "detector")),
            chain_failure(chain_output(true, "detector")),
            chain_failure(chain_output(true, "detector")),
            FakeExecution::pass(chain_output(false, "detector")),
        ],
    );
    let outcome = prepare(
        &request,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut support::RecordingJournal::default(),
        &fixture.facts,
    );
    assert!(!outcome.ready, "{:#?}", outcome.findings);
    assert_eq!(
        chain_calls(&executor),
        3,
        "three attempts are the cap; the fourth execution must never start"
    );
    assert!(
        outcome
            .findings
            .iter()
            .any(|finding| finding.contains("all 3 attempts")),
        "{:#?}",
        outcome.findings
    );
}
