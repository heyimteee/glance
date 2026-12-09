//! Runner behaviour around stored verdicts: default off, explicit opt-in, fresh, release refusal,
//! failure invalidation and never storing anything but a pass.

mod support;

use std::collections::BTreeMap;

use glance_gate::journal::JournalEvent;
use glance_gate::plan::{HostOs, Request, StageTable, plan};
use glance_gate::run::{RunOptions, StoredPolicy, run, run_with};
use glance_gate::stage::{Input, Phase, Storable, Tier};
use glance_gate::stored::{
    IgnoredEntry, Lookup, ResolvedInput, StageKey, StoreError, StoredPass, StoredVerdicts,
    stage_key,
};
use glance_gate::verdict::{EXIT_ENVIRONMENT, EXIT_HARNESS, StageOutcome, Verdict};

use support::{
    FakeExecution, FakeExecutor, RecordingJournal, ScriptedGuard, VirtualClock, healthy, host,
};

/// A store the test can inspect. A real directory is covered by `tests/stored.rs`.
#[derive(Default)]
struct MemoryStore {
    passes: BTreeMap<String, StoredPass>,
    ignored: Vec<IgnoredEntry>,
    lookups: Vec<String>,
    records: Vec<StoredPass>,
    removed: Vec<String>,
}

impl MemoryStore {
    fn with_pass(mut self, pass: StoredPass) -> Self {
        self.passes.insert(pass.key.clone(), pass);
        self
    }
}

impl StoredVerdicts for MemoryStore {
    fn lookup(&mut self, key: &StageKey) -> Result<Lookup, StoreError> {
        self.lookups.push(key.as_str().to_owned());
        Ok(Lookup {
            pass: self.passes.get(key.as_str()).cloned(),
            ignored: self.ignored.clone(),
        })
    }

    fn record(&mut self, pass: StoredPass) -> Result<(), StoreError> {
        self.records.push(pass.clone());
        self.passes.insert(pass.key.clone(), pass);
        Ok(())
    }

    fn remove(&mut self, key: &StageKey) -> Result<(), StoreError> {
        self.removed.push(key.as_str().to_owned());
        self.passes.remove(key.as_str());
        Ok(())
    }
}

fn one_stage_plan(stage: glance_gate::stage::Stage) -> glance_gate::plan::Plan {
    plan(
        &StageTable {
            preflight: Vec::new(),
            stages: vec![stage],
            deferred: Vec::new(),
        },
        &Request::hidden("run-two"),
        &host(HostOs::MacOs),
    )
    .expect("plan")
}

fn simple_stage() -> glance_gate::stage::Stage {
    let mut stage = support::stage("scenario", Tier::Hidden, Phase::Normal, 5, 100);
    stage.inputs = vec![Input::HostOs];
    stage
}

fn stored_pass(stage: &glance_gate::stage::Stage, run_id: &str) -> StoredPass {
    let key = stage_key(stage, &[ResolvedInput::fact("test", "fixture")]).expect("key");
    StoredPass {
        schema: glance_gate::stored::STORE_SCHEMA_VERSION,
        key: key.as_str().to_owned(),
        stage_id: stage.id.clone(),
        run_id: run_id.to_owned(),
        recorded_unix_ms: 1_766_000_000_000,
        inputs: Vec::new(),
        tools: BTreeMap::new(),
        evidence: Vec::new(),
        harness_protocol: 4,
        gate_version: "1.3.5".to_owned(),
    }
}

fn one_stage_run(
    stage: glance_gate::stage::Stage,
    executor: &mut FakeExecutor,
    store: &mut MemoryStore,
    policy: StoredPolicy,
) -> glance_gate::run::Report {
    let plan = one_stage_plan(stage);
    let mut journal = RecordingJournal::default();
    run_with(
        &plan,
        executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions {
            stored: Some(store),
            policy,
        },
    )
}

#[test]
fn the_default_run_does_not_touch_a_stored_pass() {
    let stage = simple_stage();
    let store = MemoryStore::default().with_pass(stored_pass(&stage, "proving-run"));
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));

    let report = run(
        &one_stage_plan(stage),
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
    );

    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(executor.start_priority.len(), 1, "default is off: run it");
    assert!(store.lookups.is_empty(), "default never reads the store");
    assert!(store.records.is_empty(), "default never writes the store");
}

#[test]
fn an_explicit_stored_pass_is_returned_without_starting_the_stage() {
    let stage = simple_stage();
    let mut store = MemoryStore::default().with_pass(stored_pass(&stage, "proving-run"));
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));
    let mut journal = RecordingJournal::default();
    let plan = one_stage_plan(stage);

    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions {
            stored: Some(&mut store),
            policy: StoredPolicy::On,
        },
    );

    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(
        executor.start_priority.len(),
        0,
        "a stored pass starts nothing"
    );
    assert_eq!(report.stages.len(), 1);
    let proved_by = report.stages[0].stored.clone().expect("stored proof");
    assert_eq!(proved_by.run_id, "proving-run");
    assert_eq!(proved_by.recorded_unix_ms, 1_766_000_000_000);
    assert!(!report.stages[0].recorded);
    let event = journal
        .events
        .iter()
        .find_map(|event| match event {
            JournalEvent::StageFinished {
                key,
                stored,
                outcome,
                ..
            } => Some((key.clone(), stored.clone(), outcome.clone())),
            _ => None,
        })
        .expect("stage finished");
    assert!(event.0.is_some(), "the journal carries the key for #161");
    assert_eq!(
        event.1.map(|proof| proof.run_id),
        Some("proving-run".to_owned())
    );
    assert_eq!(event.2, StageOutcome::Pass);
}

#[test]
fn a_changed_resolved_input_runs_the_stage_and_records_a_new_pass() {
    let stage = simple_stage();
    let mut store = MemoryStore::default().with_pass(stored_pass(&stage, "old-run"));
    let mut executor = FakeExecutor {
        resolved: vec![ResolvedInput::fact("test", "changed-fixture")],
        ..FakeExecutor::default()
    }
    .with_execution(FakeExecution::pass(""));

    let report = one_stage_run(stage, &mut executor, &mut store, StoredPolicy::On);

    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(
        executor.start_priority.len(),
        1,
        "changed inputs must rerun"
    );
    assert_eq!(store.records.len(), 1);
    assert_eq!(store.records[0].run_id, "run-two");
    assert!(report.stages[0].recorded);
}

#[test]
fn fresh_ignores_the_stored_pass_and_refreshes_it() {
    let stage = simple_stage();
    let mut store = MemoryStore::default().with_pass(stored_pass(&stage, "old-run"));
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));

    let report = one_stage_run(stage, &mut executor, &mut store, StoredPolicy::Fresh);

    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(executor.start_priority.len(), 1);
    assert!(store.lookups.is_empty(), "--fresh never looks up");
    assert_eq!(store.records.len(), 1);
    assert_eq!(store.records[0].run_id, "run-two");
}

#[test]
fn release_refuses_the_stored_pass_until_the_user_approves_it() {
    let stage = simple_stage();
    let mut store = MemoryStore::default().with_pass(stored_pass(&stage, "old-run"));
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));

    let report = one_stage_run(stage, &mut executor, &mut store, StoredPolicy::Release);

    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(executor.start_priority.len(), 1, "release runs every check");
    assert!(store.lookups.is_empty());
    assert_eq!(store.records.len(), 1, "release proves its own pass");
}

#[test]
fn a_later_failure_with_the_same_key_removes_the_stored_pass() {
    let stage = simple_stage();
    let expected_key = stored_pass(&stage, "old-run").key;
    let mut store = MemoryStore::default().with_pass(stored_pass(&stage, "old-run"));
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::fail(7));

    let report = one_stage_run(stage, &mut executor, &mut store, StoredPolicy::Fresh);

    assert_eq!(report.exit_code, 1);
    assert!(
        store.records.is_empty(),
        "a failure is never stored as a pass"
    );
    assert_eq!(store.removed, vec![expected_key]);
}

#[test]
fn an_environment_result_is_never_stored_as_a_pass() {
    let stage = simple_stage();
    let mut store = MemoryStore::default();
    let mut executor = FakeExecutor::default();
    let mut guard = ScriptedGuard::with_samples(vec![glance_gate::guard::GuardSnapshot {
        hidden_watcher: glance_gate::guard::WatcherHealth::Violation,
        ..healthy()
    }]);
    let plan = one_stage_plan(stage);
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut guard,
        &mut RecordingJournal::default(),
        RunOptions {
            stored: Some(&mut store),
            policy: StoredPolicy::On,
        },
    );

    assert!(report.verdict.is_environment());
    assert_eq!(report.exit_code, EXIT_ENVIRONMENT);
    assert!(store.records.is_empty());
}

#[test]
fn a_skipped_optional_stage_is_never_stored_as_a_pass() {
    let mut stage = simple_stage();
    stage.optional = true;
    let mut store = MemoryStore::default();
    let mut executor = FakeExecutor {
        fail_start_once: Some(glance_gate::executor::ExecutorError::missing_program(
            "absent",
        )),
        ..FakeExecutor::default()
    };

    let report = one_stage_run(stage, &mut executor, &mut store, StoredPolicy::On);

    assert_eq!(report.verdict, Verdict::pass());
    assert!(matches!(
        report.stages[0].status,
        StageOutcome::Skipped { .. }
    ));
    assert!(store.records.is_empty());
}

#[test]
fn a_timeout_is_never_stored_as_a_pass() {
    let mut stage = simple_stage();
    stage.timeout_ms = 10;
    let mut store = MemoryStore::default();
    let mut executor = FakeExecutor::default().with_execution(FakeExecution {
        output: String::new(),
        exit: glance_gate::executor::ExitStatus::success(0),
        running_polls: 100,
    });

    let report = one_stage_run(stage, &mut executor, &mut store, StoredPolicy::On);

    assert_eq!(report.exit_code, EXIT_HARNESS);
    assert!(store.records.is_empty());
}

#[test]
fn an_unstorable_stage_always_runs_and_never_touches_the_store() {
    let mut stage = simple_stage();
    stage.storable = Storable::Unstorable {
        reason: "builds its own bundle".to_owned(),
    };
    let mut store = MemoryStore::default();
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));

    let report = one_stage_run(stage, &mut executor, &mut store, StoredPolicy::On);

    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(executor.start_priority.len(), 1);
    assert!(store.lookups.is_empty());
    assert!(store.records.is_empty());
    assert_eq!(
        report.stages[0].unstorable.as_deref(),
        Some("builds its own bundle")
    );
}

#[test]
fn an_unreadable_input_means_no_key_and_runs_the_stage() {
    let stage = simple_stage();
    let mut store = MemoryStore::default();
    let mut executor = FakeExecutor {
        resolved: vec![ResolvedInput::unreadable("app.fixed", None, "no such file")],
        ..FakeExecutor::default()
    }
    .with_execution(FakeExecution::pass(""));

    let report = one_stage_run(stage, &mut executor, &mut store, StoredPolicy::On);

    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(executor.start_priority.len(), 1);
    assert!(store.lookups.is_empty());
    assert!(store.records.is_empty());
    assert!(report.stages[0].key.is_none());
    assert!(
        report.stages[0]
            .unstorable
            .as_deref()
            .unwrap_or_default()
            .contains("app.fixed")
    );
}

#[test]
fn dropped_environment_names_are_reported_once() {
    let stage = simple_stage();
    let mut store = MemoryStore::default();
    let mut executor = FakeExecutor {
        dropped_env: vec!["GLANCE_SECRET".to_owned(), "VSESSION_FIXED".to_owned()],
        ..FakeExecutor::default()
    }
    .with_execution(FakeExecution::pass(""));
    let mut journal = RecordingJournal::default();

    let plan = one_stage_plan(stage);
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions {
            stored: Some(&mut store),
            policy: StoredPolicy::On,
        },
    );

    assert_eq!(
        report.dropped_env,
        vec!["GLANCE_SECRET".to_owned(), "VSESSION_FIXED".to_owned()]
    );
    let dropped = journal
        .events
        .iter()
        .find_map(|event| match event {
            JournalEvent::RunFinished { dropped_env, .. } => Some(dropped_env.clone()),
            _ => None,
        })
        .expect("run finished");
    assert_eq!(dropped, report.dropped_env);
}

#[test]
fn a_corrupt_entry_is_reported_in_the_journal() {
    let stage = simple_stage();
    let mut store = MemoryStore {
        ignored: vec![IgnoredEntry {
            path: "/store/bad.json".to_owned(),
            reason: "unreadable stored pass".to_owned(),
        }],
        ..MemoryStore::default()
    };
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::pass(""));
    let mut journal = RecordingJournal::default();

    let plan = one_stage_plan(stage.clone());
    let report = run_with(
        &plan,
        &mut executor,
        &mut VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions {
            stored: Some(&mut store),
            policy: StoredPolicy::On,
        },
    );

    assert_eq!(report.verdict, Verdict::pass());
    assert_eq!(report.ignored.len(), 1);
    assert!(journal.events.iter().any(|event| matches!(
        event,
        JournalEvent::StoredIgnored { reason, .. } if reason == "unreadable stored pass"
    )));
}

fn fixture_input(
    input: &Input,
    host: &glance_gate::plan::Host,
    app_content: &str,
) -> ResolvedInput {
    match input {
        Input::App(role) => ResolvedInput::content(
            format!("app.{}", role.as_str()),
            Some(host.app(*role)),
            app_content,
        ),
        Input::HostOs => ResolvedInput::fact("host.os", "macos"),
        Input::MacosBuild => ResolvedInput::fact("host.macos_build", "15.2"),
        Input::Display => ResolvedInput::fact("host.display", "Built-in Retina"),
        Input::Hardware => ResolvedInput::fact("host.hardware", "Mac16,1"),
        Input::HarnessProtocol => ResolvedInput::fact("harness.protocol", "4"),
        Input::Ceilings => ResolvedInput::fact("ceilings", "ceilings"),
        Input::SourceTree => ResolvedInput::content("source.tree", None, "tree-content"),
        Input::Toolchain => ResolvedInput::fact("toolchain", "toolchain-content"),
        Input::Tool(tool) => {
            ResolvedInput::content(format!("tool.{}", tool.as_str()), None, "tool-content")
        }
        Input::Scenario(name) => ResolvedInput::fact(format!("scenario.{name}"), name),
        Input::Path { key, path } => {
            ResolvedInput::content(format!("path.{key}"), Some(path.clone()), "path-content")
        }
        Input::Script(name) => ResolvedInput::content(
            format!("script.{name}"),
            Some(host.root.join(name).to_string_lossy().into_owned()),
            "script-content",
        ),
        Input::Constant(value) => ResolvedInput::fact("constant", value),
    }
}

#[test]
fn a_canary_key_has_no_product_app_and_a_negative_control_keeps_it() {
    use glance_gate::catalog::hidden_gate;

    let host = host(HostOs::MacOs);
    let table = hidden_gate(&host);
    let canary = table
        .stages
        .iter()
        .find(|stage| stage.id == "scenario.reg027.canary")
        .expect("canary stage");
    let negative = table
        .stages
        .iter()
        .find(|stage| stage.id == "scenario.shelf-hotkey.leak-canary.1")
        .expect("negative control");

    let canary_inputs: Vec<_> = canary
        .inputs
        .iter()
        .map(|input| fixture_input(input, &host, "canary-content"))
        .collect();
    assert!(
        !canary
            .inputs
            .iter()
            .any(|input| matches!(input, Input::App(glance_gate::stage::AppRole::Fixed))),
        "a canary that never runs the product app must not be keyed on it"
    );
    let canary_key = stage_key(canary, &canary_inputs).expect("canary key");

    let negative_inputs: Vec<_> = negative
        .inputs
        .iter()
        .map(|input| fixture_input(input, &host, "product-content"))
        .collect();
    assert!(
        negative
            .inputs
            .iter()
            .any(|input| matches!(input, Input::App(glance_gate::stage::AppRole::Fixed))),
        "a control that runs the product app must keep it in the key"
    );
    let mut changed_product = negative_inputs.clone();
    for input in &mut changed_product {
        if input.key == "app.fixed" {
            input.value =
                glance_gate::stored::ResolvedValue::Content("different-product".to_owned());
        }
    }
    let negative_key = stage_key(negative, &negative_inputs).expect("negative key");
    let changed_key = stage_key(negative, &changed_product).expect("changed key");
    assert_ne!(negative_key, changed_key);
    assert_ne!(canary_key, negative_key);
}

#[test]
fn a_failure_removes_the_stored_pass_even_when_stored_verdicts_are_off() {
    let stage = simple_stage();
    let pass = stored_pass(&stage, "proving-run");
    let key = pass.key.clone();
    let mut store = MemoryStore::default().with_pass(pass);
    let mut executor = FakeExecutor::default().with_execution(FakeExecution::fail(7));
    let report = one_stage_run(stage, &mut executor, &mut store, StoredPolicy::Off);
    assert_ne!(report.verdict, Verdict::pass());
    assert!(store.lookups.is_empty());
    assert_eq!(store.removed, vec![key]);
}
