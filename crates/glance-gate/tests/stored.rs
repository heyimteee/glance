//! The stored-verdict concept: one pure key over a stage definition and its resolved input
//! fingerprints, and a pass store that never invents a pass.
//!
//! A fingerprint is a content digest. Paths appear only as `reference`s that are canonicalised
//! out of the key, so a checkout in another directory keys the same when the bytes are the same.

mod support;

use glance_gate::stage::{Action, AppRole, CommandSpec, Input, Phase, Storable, Tier};
use glance_gate::stored::{
    IgnoredEntry, Lookup, STORE_SCHEMA_VERSION, StageKey, StoreError, StoredPass, StoredVerdicts,
    VerdictStore, stage_key,
};
use glance_gate::stored::{ResolvedInput, ResolvedValue};

fn base_stage() -> glance_gate::stage::Stage {
    support::stage("key", Tier::Hidden, Phase::Normal, 5, 100)
}

fn key_for(input: Input, fingerprint: &str) -> StageKey {
    let mut stage = base_stage();
    stage.inputs = vec![input];
    stage_key(
        &stage,
        &[ResolvedInput::content("input", None, fingerprint)],
    )
    .expect("a readable input makes a key")
}

fn assert_input_forces_a_new_key(input: Input) {
    let first = key_for(input.clone(), "fingerprint-a");
    let second = key_for(input.clone(), "fingerprint-b");
    assert_ne!(first, second, "an input change must force a re-run");
    assert_eq!(
        key_for(input.clone(), "fingerprint-a"),
        first,
        "the same input value must return the same key"
    );
}

#[test]
fn changing_the_app_fingerprint_forces_a_new_key() {
    assert_input_forces_a_new_key(Input::App(AppRole::Fixed));
}

#[test]
fn changing_the_tool_fingerprint_forces_a_new_key() {
    assert_input_forces_a_new_key(Input::Tool(glance_gate::stage::Tool::Scenario));
}

#[test]
fn changing_the_script_fingerprint_forces_a_new_key() {
    assert_input_forces_a_new_key(Input::Script(
        "scripts/vsession-hidden-consistency.sh".to_owned(),
    ));
}

#[test]
fn changing_the_scenario_fingerprint_forces_a_new_key() {
    assert_input_forces_a_new_key(Input::Scenario("hidden-flow".to_owned()));
}

#[test]
fn changing_the_host_os_forces_a_new_key() {
    assert_input_forces_a_new_key(Input::HostOs);
}

#[test]
fn changing_the_macos_build_forces_a_new_key() {
    assert_input_forces_a_new_key(Input::MacosBuild);
}

#[test]
fn changing_the_display_profile_forces_a_new_key() {
    assert_input_forces_a_new_key(Input::Display);
}

#[test]
fn changing_the_hardware_forces_a_new_key() {
    assert_input_forces_a_new_key(Input::Hardware);
}

#[test]
fn changing_the_harness_protocol_forces_a_new_key() {
    assert_input_forces_a_new_key(Input::HarnessProtocol);
}

#[test]
fn changing_the_ceilings_digest_forces_a_new_key() {
    assert_input_forces_a_new_key(Input::Ceilings);
}

#[test]
fn changing_the_source_tree_digest_forces_a_new_key() {
    assert_input_forces_a_new_key(Input::SourceTree);
}

#[test]
fn changing_the_toolchain_report_forces_a_new_key() {
    assert_input_forces_a_new_key(Input::Toolchain);
}

#[test]
fn changing_a_resolved_constant_forces_a_new_key() {
    assert_input_forces_a_new_key(Input::Constant("VSESSION_SOAK_MODE=chained".to_owned()));
}

#[test]
fn changing_a_scenario_argument_forces_a_new_key() {
    let mut stage = base_stage();
    stage.inputs = Vec::new();
    stage.action = Action::Scenario {
        command: CommandSpec::new("/repo/tools/vsession/build/vsession-scenario")
            .arg("hidden-flow")
            .arg("--activation-debug")
            .arg("immediate"),
        scenario: "hidden-flow".to_owned(),
        expectation: glance_gate::stage::ScenarioExpectation::Pass,
    };
    let first = stage_key(&stage, &[]).expect("key");
    if let Action::Scenario { command, .. } = &mut stage.action {
        command.args = vec!["hidden-flow".to_owned(), "--no-settings-qa".to_owned()];
    }
    let second = stage_key(&stage, &[]).expect("key");
    assert_ne!(first, second);
}

#[test]
fn changing_a_scenario_environment_value_forces_a_new_key() {
    let mut stage = base_stage();
    stage.inputs = Vec::new();
    stage.action = Action::Command {
        command: CommandSpec::new("/repo/scripts/gate.sh").env("GLANCE_VHOTKEYLEAK", "1"),
    };
    let first = stage_key(&stage, &[]).expect("key");
    if let Action::Command { command } = &mut stage.action {
        command
            .env
            .insert("GLANCE_VHOTKEYLEAK".to_owned(), "0".to_owned());
    }
    let second = stage_key(&stage, &[]).expect("key");
    assert_ne!(first, second);
}

#[test]
fn changing_the_stage_definition_forces_a_new_key() {
    let stage = base_stage();
    let first = stage_key(&stage, &[]).expect("key");
    let mut changed = stage.clone();
    changed.repeats = 3;
    let second = stage_key(&changed, &[]).expect("key");
    assert_ne!(first, second);
}

#[test]
fn a_path_is_not_a_key_and_the_content_fingerprint_is() {
    let make = |app_path: &str, fingerprint: &str| {
        let mut stage = support::scenario_stage(
            "scenario",
            AppRole::Fixed,
            "hidden-flow",
            glance_gate::stage::ScenarioExpectation::Pass,
        );
        if let Action::Scenario { command, .. } = &mut stage.action {
            command.args = vec![
                "hidden-flow".to_owned(),
                "--app".to_owned(),
                app_path.to_owned(),
            ];
        }
        stage.inputs = vec![Input::App(AppRole::Fixed)];
        stage_key(
            &stage,
            &[ResolvedInput::content(
                "app.fixed",
                Some(app_path.to_owned()),
                fingerprint,
            )],
        )
        .expect("key")
    };

    assert_eq!(
        make("/checkout-a/dist/Glance.app", "sha256:same"),
        make("/checkout-b/dist/Glance.app", "sha256:same"),
        "a different checkout path with identical content must reuse the verdict"
    );
    assert_ne!(
        make("/checkout-a/dist/Glance.app", "sha256:same"),
        make("/checkout-a/dist/Glance.app", "sha256:different"),
        "different content at the same path must force a re-run"
    );
}

#[test]
fn an_unreadable_input_means_no_key() {
    let stage = base_stage();
    let error = stage_key(
        &stage,
        &[ResolvedInput {
            key: "app.fixed".to_owned(),
            reference: None,
            value: ResolvedValue::Unreadable {
                reason: "no such file".to_owned(),
            },
        }],
    )
    .expect_err("unreadable inputs cannot make a key");
    assert_eq!(error.key, "app.fixed");
    assert!(error.reason.contains("no such file"));
}

// ---------------------------------------------------------------------------
// The store: only passes, atomic, and corrupt or old entries are ignored.
// ---------------------------------------------------------------------------

fn temp_dir(label: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "glance-gate-store-{label}-{}-{nanos}",
        std::process::id()
    ))
}

fn pass(key: &StageKey) -> StoredPass {
    StoredPass {
        schema: STORE_SCHEMA_VERSION,
        key: key.as_str().to_owned(),
        stage_id: "scenario.hidden-flow.fixed".to_owned(),
        run_id: "run-one".to_owned(),
        recorded_unix_ms: 1_766_000_000_000,
        inputs: Vec::new(),
        tools: std::collections::BTreeMap::new(),
        evidence: Vec::new(),
        harness_protocol: 4,
        gate_version: "1.3.5".to_owned(),
    }
}

#[test]
fn a_recorded_pass_round_trips_with_its_proving_run() {
    let dir = temp_dir("round-trip");
    let mut store = VerdictStore::new(&dir);
    let key = key_for(Input::HostOs, "macos");
    store.record(pass(&key)).expect("record");

    let found = store.lookup(&key).expect("lookup");
    assert!(found.ignored.is_empty());
    let found = found.pass.expect("stored pass");
    assert_eq!(found.run_id, "run-one");
    assert_eq!(found.recorded_unix_ms, 1_766_000_000_000);
    assert_eq!(found.key, key.as_str());
    let _removed = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_different_key_returns_no_pass() {
    let dir = temp_dir("other-key");
    let mut store = VerdictStore::new(&dir);
    let recorded = key_for(Input::HostOs, "macos");
    store.record(pass(&recorded)).expect("record");
    let other = key_for(Input::HostOs, "linux");
    assert!(store.lookup(&other).expect("lookup").pass.is_none());
    let _removed = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_corrupt_entry_is_ignored_and_reported() {
    let dir = temp_dir("corrupt");
    let key = key_for(Input::HostOs, "macos");
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(dir.join(format!("{}.json", key.as_str())), "{not json").expect("write");
    let mut store = VerdictStore::new(&dir);

    let found = store.lookup(&key).expect("lookup");
    assert!(found.pass.is_none(), "a corrupt entry is never a pass");
    assert_eq!(found.ignored.len(), 1);
    assert!(found.ignored[0].reason.contains("unreadable stored pass"));
    let _removed = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_old_schema_entry_is_ignored_and_reported() {
    let dir = temp_dir("old-schema");
    let key = key_for(Input::HostOs, "macos");
    std::fs::create_dir_all(&dir).expect("dir");
    let mut old = pass(&key);
    old.schema = STORE_SCHEMA_VERSION - 1;
    std::fs::write(
        dir.join(format!("{}.json", key.as_str())),
        serde_json::to_vec(&old).expect("json"),
    )
    .expect("write");
    let mut store = VerdictStore::new(&dir);

    let found = store.lookup(&key).expect("lookup");
    assert!(found.pass.is_none());
    assert_eq!(found.ignored.len(), 1);
    assert!(found.ignored[0].reason.contains("schema"));
    let _removed = std::fs::remove_dir_all(&dir);
}

#[test]
fn recording_is_atomic_and_leaves_no_partial_file() {
    let dir = temp_dir("atomic");
    let mut store = VerdictStore::new(&dir);
    let key = key_for(Input::HostOs, "macos");
    store.record(pass(&key)).expect("record");

    let names: Vec<String> = std::fs::read_dir(&dir)
        .expect("read dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, vec![format!("{}.json", key.as_str())]);
    let _removed = std::fs::remove_dir_all(&dir);
}

#[test]
fn removing_a_pass_makes_the_next_lookup_miss() {
    let dir = temp_dir("remove");
    let mut store = VerdictStore::new(&dir);
    let key = key_for(Input::HostOs, "macos");
    store.record(pass(&key)).expect("record");
    store.remove(&key).expect("remove");
    assert!(store.lookup(&key).expect("lookup").pass.is_none());
    let _removed = std::fs::remove_dir_all(&dir);
}

// A compile-time proof that the trait can be implemented by a journal reader (#161) without
// touching the file store.
struct JournalReader;

impl StoredVerdicts for JournalReader {
    fn lookup(&mut self, _key: &StageKey) -> Result<Lookup, StoreError> {
        Ok(Lookup {
            pass: None,
            ignored: vec![IgnoredEntry {
                path: "journal".to_owned(),
                reason: "fixture".to_owned(),
            }],
        })
    }

    fn record(&mut self, _pass: StoredPass) -> Result<(), StoreError> {
        Ok(())
    }

    fn remove(&mut self, _key: &StageKey) -> Result<(), StoreError> {
        Ok(())
    }
}

#[test]
fn the_lookup_seam_accepts_a_journal_reader() {
    let mut reader = JournalReader;
    let key = key_for(Input::HostOs, "macos");
    let found = reader.lookup(&key).expect("lookup");
    assert_eq!(found.ignored.len(), 1);
}

#[test]
fn a_stage_can_declare_itself_unstorable() {
    let mut stage = base_stage();
    stage.storable = Storable::Unstorable {
        reason: "runs another script".to_owned(),
    };
    match &stage.storable {
        Storable::Unstorable { reason } => assert_eq!(reason, "runs another script"),
        Storable::Storable => panic!("expected unstorable"),
    }
}
