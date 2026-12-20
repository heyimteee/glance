//! `proved` tests: one complete fresh hidden run, no assembled passes, no later failure, and
//! the non-storable focus probe taken from the same run's journal.

mod support;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use glance_gate::catalog::hidden_gate;
use glance_gate::journal::{FileJournal, JOURNAL_SCHEMA_VERSION};
use glance_gate::plan::{Host, HostOs, Request, plan};
use glance_gate::proved;
use glance_gate::run::{RunOptions, StoredPolicy, run_with, run_with_lanes};
use glance_gate::schedule::ScheduleOptions;
use glance_gate::stored::{ResolvedInput, VerdictStore};

use support::{FakeExecution, FakeExecutor, ScriptedGuard, host_with};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

fn temp_root() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "glance-gate-proved-{}-{nanos}-{id}",
        std::process::id()
    ))
}

fn fixture(root: &Path) -> (Host, FakeExecutor, VerdictStore) {
    let host = host_with(root.to_path_buf(), root.join("home"), HostOs::MacOs);
    let store = VerdictStore::new(proved::journal_dir(&host).join("verdicts"));
    (
        host,
        FakeExecutor {
            scenario_output_from_start: true,
            ..FakeExecutor::default()
        },
        store,
    )
}

fn scenario_output(expectation: &glance_gate::stage::ScenarioExpectation) -> String {
    use glance_gate::stage::ScenarioExpectation;
    let checks: Vec<serde_json::Value> = match expectation {
        ScenarioExpectation::Pass => vec![serde_json::json!({
            "id": "fixture",
            "ok": true,
            "detail": {"attribution": "none", "real_events": 0}
        })],
        ScenarioExpectation::Canary { must_fail } => must_fail
            .iter()
            .map(|id| {
                serde_json::json!({
                    "id": id,
                    "ok": false,
                    "detail": {"attribution": "none", "real_events": 0}
                })
            })
            .collect(),
    };
    let fail = checks.iter().filter(|check| check["ok"] == false).count();
    serde_json::to_string_pretty(&serde_json::json!({
        "ok": fail == 0,
        "scenario": "fixture",
        "pass": checks.len() - fail,
        "fail": fail,
        "checks": checks
    }))
    .expect("fixture JSON")
}

/// One passing execution per started process, in the plan's serial order. A check starts none.
fn executions(plan: &glance_gate::plan::Plan) -> Vec<FakeExecution> {
    plan.stages
        .iter()
        .filter_map(|planned| match &planned.stage.action {
            glance_gate::stage::Action::Scenario { expectation, .. } => {
                Some(FakeExecution::pass(scenario_output(expectation)))
            }
            glance_gate::stage::Action::Command { .. } => {
                if planned.stage.group == glance_gate::stage::StageGroup::Soak {
                    // The real soak prints its summary line; the runner turns
                    // `invalid_user_runs` into the check the proof checker requires.
                    Some(FakeExecution::pass(
                        "SOAK runs=10 fresh_matrices=0 chained=10 checks=100 \
                         flake_runs=0 invalid_user_runs=0\n",
                    ))
                } else {
                    Some(FakeExecution::pass(""))
                }
            }
            glance_gate::stage::Action::Check { .. } => None,
        })
        .collect()
}

/// Run the whole hidden gate once, fresh, recording stored verdicts. This is the one run
/// `proved` may accept.
fn fresh_run(host: &Host, executor: &mut FakeExecutor, store: &mut VerdictStore, run_id: &str) {
    let journal_path = proved::journal_dir(host).join(format!("{run_id}.jsonl"));
    let mut journal = FileJournal::create(&journal_path).expect("journal");
    let plan = plan(
        &hidden_gate(host),
        &Request::hidden(run_id.to_owned()),
        host,
    )
    .expect("hidden plan");
    executor.executions = executions(&plan);
    executor.next_token = 1;
    executor.next_pid = 100;
    executor.started.clear();
    executor.started_at.clear();
    executor.finished_at.clear();
    let report = run_with(
        &plan,
        executor,
        &mut support::VirtualClock::default(),
        &mut ScriptedGuard::healthy(),
        &mut journal,
        RunOptions {
            stored: Some(store),
            policy: StoredPolicy::Fresh,
        },
    );
    assert_eq!(report.verdict.class_name(), "pass", "{:?}", report.verdict);
}

/// The same fresh hidden run through the lane loop, so the hidden-mode watch file is started
/// exactly as the real runner starts it.
fn fresh_run_with_lanes(
    host: &Host,
    executor: &mut FakeExecutor,
    store: &mut VerdictStore,
    guard: &mut ScriptedGuard,
    run_id: &str,
) {
    let journal_path = proved::journal_dir(host).join(format!("{run_id}.jsonl"));
    let mut journal = FileJournal::create(&journal_path).expect("journal");
    let plan = plan(
        &hidden_gate(host),
        &Request::hidden(run_id.to_owned()),
        host,
    )
    .expect("hidden plan");
    executor.executions = executions(&plan);
    executor.next_token = 1;
    executor.next_pid = 100;
    executor.started.clear();
    executor.started_at.clear();
    executor.finished_at.clear();
    let report = run_with_lanes(
        &plan,
        executor,
        &mut support::VirtualClock::default(),
        guard,
        &mut journal,
        RunOptions {
            stored: Some(store),
            policy: StoredPolicy::Fresh,
        },
        ScheduleOptions::default(),
    );
    assert_eq!(report.verdict.class_name(), "pass", "{:?}", report.verdict);
}

fn prove(
    host: &Host,
    executor: &mut FakeExecutor,
    store: &mut VerdictStore,
) -> Result<proved::Proof, Vec<String>> {
    proved::prove(host, store, executor, &proved::journal_dir(host))
}

#[test]
fn one_complete_fresh_run_proves_every_hidden_stage() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-complete");
    let proof = prove(&host, &mut executor, &mut store).expect("one complete run proves");
    assert_eq!(proof.run_id, "hidden-complete");
    assert_eq!(
        proof.stages.len(),
        hidden_gate(&host).stages.len(),
        "every stage is printed"
    );
    assert!(
        proof
            .stages
            .iter()
            .any(|stage| stage.stage_id == "soak.chained-10" && stage.stored),
        "the ten-run soak is part of the proof"
    );
    assert!(
        proof
            .stages
            .iter()
            .any(|stage| stage.stage_id == "probe.focus.end" && !stage.stored),
        "the focus probe is journal-only in the same run"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn a_watch_file_in_its_own_subdirectory_does_not_cancel_the_proof() {
    // A hidden run writes the listen-only detector's JSONL beside the journal unless it is put
    // in its own directory. `proved` and the release checker read every `*.jsonl` in the journal
    // directory as a journal, so that file used to cancel every hidden proof with
    // "missing field `kind`".
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    std::fs::create_dir_all(host.app.fixed.join("Contents/MacOS")).expect("app");
    std::fs::write(host.app.fixed.join("Contents/MacOS/Glance"), "app").expect("binary");
    // The real detector's line shape: one JSON object per line, no journal `kind`.
    let watch_lines = "{\"ts\":1.0,\"x\":1,\"y\":2,\"type\":5,\"pid\":0}\n\
                       {\"ts\":1.5,\"x\":3,\"y\":4,\"type\":5,\"pid\":0}\n";
    let mut guard = ScriptedGuard::healthy().with_user_input_lines(watch_lines);
    fresh_run_with_lanes(&host, &mut executor, &mut store, &mut guard, "hidden-watch");
    let proof = prove(&host, &mut executor, &mut store)
        .expect("the watch file is not a journal and must not cancel the proof");
    let watch = guard
        .user_input
        .clone()
        .expect("start_user_input was called");
    assert_eq!(
        watch,
        proved::journal_dir(&host).join("watch/user-input-hidden-watch.jsonl"),
        "the watch file needs its own directory"
    );
    assert!(watch.is_file(), "the detector wrote its watch file");
    assert!(
        !proved::journal_dir(&host)
            .join("user-input-hidden-watch.jsonl")
            .exists(),
        "a detector JSONL in the journal root is read as a journal"
    );
    let output = run_proof_checker(&host, &proof, &root);
    assert!(
        output.status.success(),
        "proof checker refused a run with a watch file: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn a_pass_assembled_from_two_runs_is_not_a_proof() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-a");
    // Keep one pass from A, then run B fresh. Replacing B's file with A's assembles two runs.
    let store_dir = store.dir().to_path_buf();
    let saved = root.join("saved-a");
    std::fs::create_dir_all(&saved).expect("saved");
    let mut kept: Option<(String, PathBuf)> = None;
    for entry in std::fs::read_dir(&store_dir).expect("store").flatten() {
        let path = entry.path();
        let text = std::fs::read_to_string(&path).expect("pass");
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        if value["stage_id"] == "settings.hidden.check" {
            continue;
        }
        if kept.is_none() {
            let name = path.file_name().expect("name").to_owned();
            kept = Some((name.to_string_lossy().into_owned(), path.clone()));
        }
    }
    let (name, path) = kept.expect("at least one pass");
    std::fs::copy(&path, saved.join(&name)).expect("save a");
    fresh_run(&host, &mut executor, &mut store, "hidden-b");
    std::fs::copy(saved.join(&name), store_dir.join(&name)).expect("restore a");
    let problems = prove(&host, &mut executor, &mut store).expect_err("mixed runs");
    assert!(
        problems.iter().any(|problem| problem.contains("runs")),
        "{problems:?}"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn a_later_failure_with_the_same_key_cancels_the_proof() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-good");
    // The last run's journal gets a failed record for a stage with the same key.
    let store_dir = store.dir().to_path_buf();
    let mut victim: Option<(String, String)> = None;
    for entry in std::fs::read_dir(&store_dir).expect("store").flatten() {
        let text = std::fs::read_to_string(entry.path()).expect("pass");
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        if value["stage_id"] == "scenario.preflight.fixed" {
            victim = Some((
                value["stage_id"].as_str().unwrap_or_default().to_owned(),
                value["key"].as_str().unwrap_or_default().to_owned(),
            ));
        }
    }
    let (stage_id, key) = victim.expect("preflight pass");
    let later = proved::journal_dir(&host).join("hidden-later.jsonl");
    let line = serde_json::json!({
        "kind": "stage_finished",
        "schema": 5,
        "run_id": "hidden-later",
        "stage_id": stage_id,
        "sequence": 1,
        "tier": "hidden",
        "repeats": 1,
        "inputs": [],
        "key": key,
        "recorded": false,
        "keepable": false,
        "evidence": [],
        "outcome": {"outcome": "fail", "verdict": {"verdict": "fail", "class": "product", "reason": "later failure"}},
        "duration_ms": 1,
        "checks": [],
        "real_input": false,
        "time_ms": 1
    });
    std::fs::write(&later, format!("{line}\n")).expect("later journal");
    let problems = prove(&host, &mut executor, &mut store).expect_err("cancelled");
    assert!(
        problems.iter().any(|problem| problem.contains("later run")),
        "{problems:?}"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn the_focus_probe_must_have_passed_in_the_proving_run() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-probe");
    let journal_path = proved::journal_dir(&host).join("hidden-probe.jsonl");
    let text = std::fs::read_to_string(&journal_path).expect("journal");
    let kept: Vec<&str> = text
        .lines()
        .filter(|line| !line.contains("\"stage_id\":\"probe.focus.end\""))
        .collect();
    std::fs::write(&journal_path, kept.join("\n") + "\n").expect("rewrite");
    let problems = prove(&host, &mut executor, &mut store).expect_err("no probe");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("probe.focus.end")),
        "{problems:?}"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn a_changed_input_is_not_proved_by_an_old_pass() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-old");
    executor.resolved = vec![ResolvedInput::fact("test", "a different input")];
    let problems = prove(&host, &mut executor, &mut store).expect_err("changed inputs");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("no stored pass")),
        "{problems:?}"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn an_unreadable_store_entry_is_reported_not_trusted() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-corrupt");
    let store_dir = store.dir().to_path_buf();
    let first = std::fs::read_dir(&store_dir)
        .expect("store")
        .flatten()
        .map(|entry| entry.path())
        .next()
        .expect("one entry");
    std::fs::write(&first, "not json").expect("corrupt");
    let problems = prove(&host, &mut executor, &mut store).expect_err("corrupt");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("unreadable") || problem.contains("no stored pass")),
        "{problems:?}"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn an_empty_dir_has_no_proof() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    let problems = prove(&host, &mut executor, &mut store).expect_err("nothing stored");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("no stored pass")),
        "{problems:?}"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn the_proof_prints_one_line_per_stage_with_its_run_and_time() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-print");
    let proof = prove(&host, &mut executor, &mut store).expect("proof");
    let rendered = proof.render();
    assert!(rendered.contains("run=hidden-print"));
    assert!(rendered.contains("soak.chained-10"));
    assert!(rendered.contains("probe.focus.end"));
    for stage in &proof.stages {
        assert!(
            rendered.contains(&stage.stage_id),
            "{} missing from the proof",
            stage.stage_id
        );
    }
}

fn rewrite_settings_hidden_exit(host: &Host, run_id: &str, code: i64) {
    let journal_path = proved::journal_dir(host).join(format!("{run_id}.jsonl"));
    let text = std::fs::read_to_string(&journal_path).expect("journal");
    let mut lines = Vec::new();
    for line in text.lines() {
        if line.contains("\"stage_id\":\"settings.hidden\"") {
            let mut value: serde_json::Value = serde_json::from_str(line).expect("json");
            value["outcome"] = serde_json::json!({
                "outcome": "warn",
                "verdict": {"verdict": "pass"}
            });
            value["exit"] = serde_json::json!({"code": code, "signal": null});
            lines.push(serde_json::to_string(&value).expect("line"));
        } else {
            lines.push(line.to_owned());
        }
    }
    std::fs::write(&journal_path, lines.join("\n") + "\n").expect("rewrite");
}

#[test]
fn a_structural_settings_failure_cannot_be_accepted_as_a_warning() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-structural");
    rewrite_settings_hidden_exit(&host, "hidden-structural", 1);
    let problems = prove(&host, &mut executor, &mut store).expect_err("exit 1 is a failure");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("settings.hidden")),
        "{problems:?}"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn a_load_flagged_timing_warning_from_the_allowed_exit_is_accepted() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-load");
    rewrite_settings_hidden_exit(&host, "hidden-load", 75);
    let proof = prove(&host, &mut executor, &mut store).expect("exit 75 is inconclusive");
    assert_eq!(proof.run_id, "hidden-load");
    drop(std::fs::remove_dir_all(&root));
}

fn rewrite_started(host: &Host, run_id: &str, mut mutate: impl FnMut(&mut serde_json::Value)) {
    let journal_path = proved::journal_dir(host).join(format!("{run_id}.jsonl"));
    let text = std::fs::read_to_string(&journal_path).expect("journal");
    let mut lines = Vec::new();
    for line in text.lines() {
        if line.contains("\"kind\":\"run_started\"") {
            let mut value: serde_json::Value = serde_json::from_str(line).expect("json");
            mutate(&mut value);
            lines.push(serde_json::to_string(&value).expect("line"));
        } else {
            lines.push(line.to_owned());
        }
    }
    std::fs::write(&journal_path, lines.join("\n") + "\n").expect("rewrite");
}

#[test]
fn a_run_with_two_lanes_is_not_a_proof() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-lanes");
    rewrite_started(&host, "hidden-lanes", |value| {
        value["lanes"] = serde_json::json!(2);
    });
    let problems = prove(&host, &mut executor, &mut store).expect_err("two lanes");
    assert!(
        problems.iter().any(|problem| problem.contains("1/1")),
        "{problems:?}"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn a_later_journal_that_cannot_be_read_cancels_the_proof() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-readable");
    std::fs::write(
        proved::journal_dir(&host).join("hidden-broken.jsonl"),
        "not json\n",
    )
    .expect("broken journal");
    let problems = prove(&host, &mut executor, &mut store).expect_err("unreadable later");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("cannot be read")),
        "{problems:?}"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn a_journal_whose_run_id_does_not_match_its_file_is_refused() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-name");
    rewrite_started(&host, "hidden-name", |value| {
        value["run_id"] = serde_json::json!("hidden-other");
    });
    let problems = prove(&host, &mut executor, &mut store).expect_err("name mismatch");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("does not match the file")),
        "{problems:?}"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn the_machine_line_names_every_stage_its_key_and_the_runner() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-machine");
    let proof = prove(&host, &mut executor, &mut store).expect("proof");
    let line = proof.machine_line().expect("machine line");
    assert!(line.starts_with("GLANCE_PROOF "));
    let value: serde_json::Value =
        serde_json::from_str(line.trim_start_matches("GLANCE_PROOF ")).expect("json");
    assert_eq!(value["schema"], proved::PROOF_SCHEMA);
    assert_eq!(value["run_id"], "hidden-machine");
    assert_eq!(value["lanes"], 1);
    assert_eq!(value["slots"], 1);
    assert_eq!(value["count"], proof.stages.len());
    assert!(
        value["journal_sha256"]
            .as_str()
            .is_some_and(|digest| digest.len() == 64)
    );
    assert_eq!(
        value["runner_sha256"].as_str(),
        proved::runner_sha256().as_deref()
    );
    for stage in &proof.stages {
        assert!(!stage.key.is_empty(), "{} has no key", stage.stage_id);
        assert!(stage.unix_ms > 0, "{} has no unix_ms", stage.stage_id);
    }
    let ids: Vec<&str> = value["stages"]
        .as_array()
        .expect("stages")
        .iter()
        .filter_map(|stage| stage["id"].as_str())
        .collect();
    assert_eq!(ids.len(), proof.stages.len());
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn the_app_hash_is_the_executable_hash_the_record_uses() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let app = root.join("Glance.app");
    std::fs::create_dir_all(app.join("Contents/MacOS")).expect("app");
    let binary = app.join("Contents/MacOS/Glance");
    std::fs::write(&binary, "the app binary").expect("binary");
    assert_eq!(
        proved::app_executable_sha256(&app),
        proved::sha256_file(&binary)
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn the_journal_hash_is_sha256_of_the_proving_file() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let journal = root.join("hidden.jsonl");
    std::fs::write(&journal, "one line\n").expect("journal");
    let digest = proved::sha256_file(&journal).expect("digest");
    assert_eq!(digest.len(), 64);
    assert_ne!(
        digest,
        proved::sha256_file(&root.join("missing.jsonl")).unwrap_or_default()
    );
    drop(std::fs::remove_dir_all(&root));
}

fn run_proof_checker(host: &Host, proof: &proved::Proof, root: &Path) -> std::process::Output {
    let line = proof.machine_line().expect("machine line");
    let proof_path = root.join("proof.txt");
    std::fs::write(&proof_path, format!("{line}\n")).expect("proof file");
    let stages_path = root.join("stages.txt");
    let hidden = hidden_gate(host);
    let ids: Vec<String> = hidden.stages.iter().map(|stage| stage.id.clone()).collect();
    std::fs::write(&stages_path, ids.join("\n") + "\n").expect("stages");
    let script =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/vsession-proof-check.py");
    std::process::Command::new("python3")
        .arg(script)
        .args(["--proof", &proof_path.to_string_lossy()])
        .args(["--stages", &stages_path.to_string_lossy()])
        .args(["--app-sha", &proof.app_sha256.clone().expect("app sha")])
        .args([
            "--runner-sha",
            &proved::runner_sha256().expect("runner sha"),
        ])
        .args([
            "--journal-dir",
            &proved::journal_dir(host).to_string_lossy(),
        ])
        .output()
        .expect("proof checker")
}

#[test]
fn the_machine_line_is_accepted_by_the_release_proof_checker() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    std::fs::create_dir_all(host.app.fixed.join("Contents/MacOS")).expect("app");
    std::fs::write(host.app.fixed.join("Contents/MacOS/Glance"), "app").expect("binary");
    fresh_run(&host, &mut executor, &mut store, "hidden-checker");
    let proof = prove(&host, &mut executor, &mut store).expect("proof");
    let output = run_proof_checker(&host, &proof, &root);
    assert!(
        output.status.success(),
        "proof checker refused the machine line: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    drop(std::fs::remove_dir_all(&root));
}

fn insert_attempt(host: &Host, run_id: &str, stage_id: &str, reason: &str) {
    insert_attempts(host, run_id, stage_id, reason, 1, "detector");
}

/// Insert one real canary retry before the final pass. The attempt keeps the canary's expected
/// failure and adds the detector-proven user safety failure; a real run has exactly this shape.
fn insert_canary_attempt(host: &Host, run_id: &str, target_ok: bool) {
    let path = proved::journal_dir(host).join(format!("{run_id}.jsonl"));
    let text = std::fs::read_to_string(&path).expect("journal");
    let mut lines = Vec::new();
    for line in text.lines() {
        if line.contains("\"stage_id\":\"scenario.reg027.canary\"")
            && line.contains("\"kind\":\"stage_finished\"")
        {
            let finished: serde_json::Value =
                serde_json::from_str(line).expect("the finish line is JSON");
            let sequence = finished
                .get("sequence")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(1);
            let attempt = serde_json::json!({
                "kind": "stage_attempt",
                "schema": JOURNAL_SCHEMA_VERSION,
                "run_id": run_id,
                "stage_id": "scenario.reg027.canary",
                "sequence": sequence,
                "attempt": 1,
                "outcome": {"outcome": "invalid", "reason": glance_gate::run::USER_INPUT_INVALID},
                "checks": [
                    {
                        "id": "hover_opens_with_settings_behind_another_app",
                        "ok": target_ok,
                        "detail": {}
                    },
                    {
                        "id": "real_cursor_unchanged",
                        "ok": false,
                        "detail": {"attribution": "user", "real_events": 2,
                                   "user_input_source": "detector"}
                    }
                ],
                "duration_ms": 1,
                "time_ms": 1
            });
            lines.push(serde_json::to_string(&attempt).expect("attempt"));
        }
        lines.push(line.to_owned());
    }
    std::fs::write(&path, lines.join("\n") + "\n").expect("rewrite");
}

fn insert_attempts(
    host: &Host,
    run_id: &str,
    stage_id: &str,
    reason: &str,
    count: u32,
    source: &str,
) {
    let path = proved::journal_dir(host).join(format!("{run_id}.jsonl"));
    let text = std::fs::read_to_string(&path).expect("journal");
    let mut lines = Vec::new();
    for line in text.lines() {
        if line.contains(&format!("\"stage_id\":\"{stage_id}\""))
            && line.contains("\"kind\":\"stage_finished\"")
        {
            let finished: serde_json::Value =
                serde_json::from_str(line).expect("the finish line is JSON");
            let sequence = finished
                .get("sequence")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(1);
            for attempt_number in 1..=count {
                let attempt = serde_json::json!({
                    "kind": "stage_attempt",
                    "schema": JOURNAL_SCHEMA_VERSION,
                    "run_id": run_id,
                    "stage_id": stage_id,
                    "sequence": sequence,
                    "attempt": attempt_number,
                    "outcome": {"outcome": "invalid", "reason": reason},
                    "checks": [{
                        "id": "real_cursor_unchanged",
                        "ok": false,
                        "detail": {"attribution": "user", "real_events": 2,
                                   "user_input_source": source}
                    }],
                    "duration_ms": 1,
                    "time_ms": 1
                });
                lines.push(serde_json::to_string(&attempt).expect("attempt"));
            }
        }
        lines.push(line.to_owned());
    }
    std::fs::write(&path, lines.join("\n") + "\n").expect("rewrite");
}

#[test]
fn a_user_invalid_attempt_before_a_valid_pass_is_accepted() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-retried");
    insert_attempt(
        &host,
        "hidden-retried",
        "scenario.preflight.fixed",
        glance_gate::run::USER_INPUT_INVALID,
    );
    let proof = prove(&host, &mut executor, &mut store).expect("a retried pass is a proof");
    assert_eq!(proof.run_id, "hidden-retried");
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn a_real_retried_journal_is_accepted_by_the_release_proof_checker() {
    // End to end: the runner's own journal shape, one detector-proven invalid attempt, a fresh
    // pass, and the independent Python checker that reads the exact same file. `proved.rs`
    // accepting it is not enough; the script must accept it too.
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    std::fs::create_dir_all(host.app.fixed.join("Contents/MacOS")).expect("app");
    std::fs::write(host.app.fixed.join("Contents/MacOS/Glance"), "app").expect("binary");
    fresh_run(&host, &mut executor, &mut store, "hidden-checker-retried");
    insert_attempt(
        &host,
        "hidden-checker-retried",
        "scenario.preflight.fixed",
        glance_gate::run::USER_INPUT_INVALID,
    );
    let proof = prove(&host, &mut executor, &mut store).expect("a retried pass is a proof");
    let output = run_proof_checker(&host, &proof, &root);
    assert!(
        output.status.success(),
        "proof checker refused a real retried journal: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn a_real_retried_canary_is_accepted_by_proved_and_the_release_checker() {
    // Canaries can now retry when a user move disturbs them. The retried attempt keeps the
    // canary's expected target failure and adds the detector-proven safety failure; both
    // checkers must accept it.
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    std::fs::create_dir_all(host.app.fixed.join("Contents/MacOS")).expect("app");
    std::fs::write(host.app.fixed.join("Contents/MacOS/Glance"), "app").expect("binary");
    fresh_run(&host, &mut executor, &mut store, "hidden-canary-retried");
    insert_canary_attempt(&host, "hidden-canary-retried", false);
    let proof = prove(&host, &mut executor, &mut store)
        .expect("a retried canary that keeps its target failure is a proof");
    let output = run_proof_checker(&host, &proof, &root);
    assert!(
        output.status.success(),
        "proof checker refused a real retried canary: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn a_canary_attempt_whose_target_passed_cancels_the_proof() {
    // The attempt reports the safety failure but not the canary's expected failure: the target
    // passed, so a user move must never excuse it.
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(
        &host,
        &mut executor,
        &mut store,
        "hidden-canary-target-passed",
    );
    insert_canary_attempt(&host, "hidden-canary-target-passed", true);
    let problems = prove(&host, &mut executor, &mut store)
        .expect_err("a canary attempt whose target passed is not user input");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("reason other than real user input")),
        "{problems:?}"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn an_invalid_attempt_for_another_reason_cancels_the_proof() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-bad-attempt");
    insert_attempt(
        &host,
        "hidden-bad-attempt",
        "scenario.preflight.fixed",
        "a tool crashed",
    );
    let problems = prove(&host, &mut executor, &mut store).expect_err("not user input");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("reason other than real user input")),
        "{problems:?}"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn a_dylib_attributed_attempt_cancels_the_proof() {
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-dylib-attempt");
    insert_attempts(
        &host,
        "hidden-dylib-attempt",
        "scenario.preflight.fixed",
        glance_gate::run::USER_INPUT_INVALID,
        1,
        "dylib",
    );
    let problems = prove(&host, &mut executor, &mut store).expect_err("not detector proof");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("reason other than real user input")),
        "{problems:?}"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[test]
fn three_invalid_attempts_before_a_pass_cancel_the_proof() {
    // The runner gives a stage three attempts. A journal that shows a fourth attempt (three
    // invalid repeats, then a pass) was not produced by the runner and must never prove.
    let root = temp_root();
    std::fs::create_dir_all(&root).expect("root");
    let (host, mut executor, mut store) = fixture(&root);
    fresh_run(&host, &mut executor, &mut store, "hidden-too-many-attempts");
    insert_attempts(
        &host,
        "hidden-too-many-attempts",
        "scenario.preflight.fixed",
        glance_gate::run::USER_INPUT_INVALID,
        3,
        "detector",
    );
    let problems = prove(&host, &mut executor, &mut store).expect_err("three repeats is too many");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("invalid attempts")),
        "{problems:?}"
    );
    drop(std::fs::remove_dir_all(&root));
}
