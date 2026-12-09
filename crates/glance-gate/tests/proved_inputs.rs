//! Red proofs for `proved`: one real file change at a time must make the old pass unusable.
//! These tests use the real resolver (`ProcessExecutor`) on real files in a temp tree, not a
//! fake executor, so a default path or a missed input would show up here.

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use glance_gate::executor::Executor;
use glance_gate::journal::{
    FileJournal, JOURNAL_SCHEMA_VERSION, Journal, JournalEvent, JournalHost,
};
use glance_gate::plan::{Host, HostOs, Mode, Plan, PlannedStage};
use glance_gate::process::ProcessExecutor;
use glance_gate::proved;
use glance_gate::stage::{Input, Tier};
use glance_gate::stored::{
    ResolvedInput, STORE_SCHEMA_VERSION, StoredPass, StoredVerdicts, VerdictStore, stage_key,
};
use glance_gate::verdict::{StageOutcome, Verdict};

use support::mac_safe::MacSafe;
use support::{host_with, stage};

fn temp_root() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "glance-gate-proved-inputs-{}-{nanos}",
        std::process::id()
    ))
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent");
    }
    std::fs::write(path, text).expect("write");
}

struct Fixture {
    root: PathBuf,
    host: Host,
    safe: MacSafe,
}

impl Fixture {
    fn new() -> Self {
        let root = temp_root();
        std::fs::create_dir_all(&root).expect("root");
        let host = host_with(root.clone(), root.join("home"), HostOs::MacOs);
        write(
            &host.app.fixed.join("Contents/MacOS/Glance"),
            "the measured app",
        );
        write(&host.tools.ctl, "the ctl");
        write(&root.join("scripts/step.sh"), "the step");
        write(&root.join("release.toml"), "open = 28.0\n");
        let mut host = host;
        host.ceilings_digest =
            glance_gate::digest::file(&root.join("release.toml")).expect("ceilings");
        let safe = MacSafe::temporary("proved-inputs");
        safe.assert_complete();
        Self { root, host, safe }
    }

    fn plan(&self, input: Input) -> Plan {
        let mut one = stage(
            "input.stage",
            Tier::Hidden,
            glance_gate::stage::Phase::Normal,
            1,
            1,
        );
        one.inputs = vec![input];
        Plan {
            schema: 2,
            run_id: "hidden-inputs".to_owned(),
            mode: Mode::Hidden,
            host: self.host.clone(),
            away_approved: false,
            approval: None,
            out_dir: None,
            artifact_dirs: Vec::new(),
            preflight: Vec::new(),
            stages: vec![PlannedStage {
                sequence: 1,
                stage: one,
            }],
            deferred: Vec::new(),
            lanes: 1,
            session_slots: 1,
        }
    }

    fn record_pass(&self, plan: &Plan) -> VerdictStore {
        let mut executor =
            ProcessExecutor::with_parent_environment(self.host.clone(), self.safe.parent_env());
        let stage = &plan.stages[0].stage;
        let inputs = executor
            .resolve(&stage.inputs, &BTreeMap::new())
            .expect("real resolver");
        let key = stage_key(stage, &inputs).expect("key");
        let journal_path = proved::journal_dir(&self.host).join("hidden-inputs.jsonl");
        let mut journal = FileJournal::create(&journal_path).expect("journal");
        journal
            .record(JournalEvent::RunStarted {
                schema: JOURNAL_SCHEMA_VERSION,
                run_id: "hidden-inputs".to_owned(),
                mode: "hidden".to_owned(),
                host: JournalHost::from_host(&self.host),
                stage_ids: vec![stage.id.clone()],
                preflight_ids: Vec::new(),
                deferred: Vec::new(),
                approval: None,
                out_dir: None,
                lanes: 1,
                session_slots: 1,
                time_ms: 0,
            })
            .expect("started");
        journal
            .record(JournalEvent::StageFinished {
                schema: JOURNAL_SCHEMA_VERSION,
                run_id: "hidden-inputs".to_owned(),
                stage_id: stage.id.clone(),
                sequence: 1,
                tier: Tier::Hidden,
                repeats: 1,
                inputs: inputs.iter().map(ResolvedInput::record).collect(),
                key: Some(key.as_str().to_owned()),
                stored: None,
                recorded: true,
                keepable: true,
                unstorable: None,
                evidence: Vec::new(),
                outcome: StageOutcome::Pass,
                duration_ms: 1,
                exit: None,
                checks: Vec::new(),
                real_input: false,
                cleanup: None,
                note: None,
                time_ms: 1,
            })
            .expect("finished");
        journal
            .record(JournalEvent::RunFinished {
                schema: JOURNAL_SCHEMA_VERSION,
                run_id: "hidden-inputs".to_owned(),
                verdict: Verdict::Pass,
                exit_code: 0,
                duration_ms: 1,
                dropped_env: Vec::new(),
                bundle_digest: None,
                time_ms: 2,
            })
            .expect("finished run");
        let mut store = VerdictStore::new(proved::journal_dir(&self.host).join("verdicts"));
        store
            .record(StoredPass {
                schema: STORE_SCHEMA_VERSION,
                key: key.as_str().to_owned(),
                stage_id: stage.id.clone(),
                run_id: "hidden-inputs".to_owned(),
                recorded_unix_ms: 1_766_000_000_000,
                inputs: inputs.iter().map(ResolvedInput::record).collect(),
                tools: BTreeMap::new(),
                evidence: Vec::new(),
                harness_protocol: self.host.harness_protocol,
                gate_version: "1.3.5".to_owned(),
            })
            .expect("store");
        store
    }

    fn assert_refused(&self, plan: &Plan, store: &mut VerdictStore, why: &str) {
        let mut executor =
            ProcessExecutor::with_parent_environment(self.host.clone(), self.safe.parent_env());
        let problems = proved::prove_plan(
            &self.host,
            plan,
            store,
            &mut executor,
            &proved::journal_dir(&self.host),
        )
        .expect_err(why);
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("no stored pass")),
            "{why}: {problems:?}"
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.root));
    }
}

#[test]
fn changing_the_app_bundle_refuses_the_old_proof() {
    let fixture = Fixture::new();
    let plan = fixture.plan(Input::App(glance_gate::stage::AppRole::Fixed));
    let mut store = fixture.record_pass(&plan);
    write(
        &fixture.host.app.fixed.join("Contents/MacOS/Glance"),
        "changed app",
    );
    fixture.assert_refused(&plan, &mut store, "a changed app must not keep a pass");
}

#[test]
fn changing_a_symlink_inside_the_app_refuses_the_old_proof() {
    // Finding 3: a staged app's symlink target is part of its identity. A stored pass must not
    // survive a retarget, even when every regular file is byte-identical.
    let fixture = Fixture::new();
    let link = fixture.host.app.fixed.join("Contents/Resources/link");
    std::fs::create_dir_all(link.parent().expect("parent")).expect("resources");
    std::os::unix::fs::symlink("target-a", &link).expect("link");
    let plan = fixture.plan(Input::App(glance_gate::stage::AppRole::Fixed));
    let mut store = fixture.record_pass(&plan);
    std::fs::remove_file(&link).expect("remove");
    std::os::unix::fs::symlink("target-b", &link).expect("link");
    fixture.assert_refused(
        &plan,
        &mut store,
        "a retargeted symlink must not keep a pass",
    );
}

#[test]
fn changing_a_tool_binary_refuses_the_old_proof() {
    let fixture = Fixture::new();
    let plan = fixture.plan(Input::Tool(glance_gate::stage::Tool::Ctl));
    let mut store = fixture.record_pass(&plan);
    write(&fixture.host.tools.ctl, "changed ctl");
    fixture.assert_refused(&plan, &mut store, "a changed tool must not keep a pass");
}

#[test]
fn changing_a_scenario_script_refuses_the_old_proof() {
    let fixture = Fixture::new();
    let plan = fixture.plan(Input::Script("scripts/step.sh".to_owned()));
    let mut store = fixture.record_pass(&plan);
    write(&fixture.root.join("scripts/step.sh"), "changed step");
    fixture.assert_refused(&plan, &mut store, "a changed script must not keep a pass");
}

#[test]
fn changing_release_toml_refuses_the_old_proof() {
    let mut fixture = Fixture::new();
    let plan = fixture.plan(Input::Ceilings);
    let mut store = fixture.record_pass(&plan);
    write(&fixture.root.join("release.toml"), "open = 29.0\n");
    fixture.host.ceilings_digest =
        glance_gate::digest::file(&fixture.root.join("release.toml")).expect("ceilings");
    let changed = fixture.plan(Input::Ceilings);
    fixture.assert_refused(
        &changed,
        &mut store,
        "changed ceilings must not keep a pass",
    );
}
