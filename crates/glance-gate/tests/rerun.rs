//! End-to-end re-run proofs through the real process executor, a real store and a real clock:
//! an uncommitted source edit and a toolchain change each force a stage to run again.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use glance_gate::clock::SystemClock;
use glance_gate::plan::{HostOs, Plan, Request, StageTable, plan};
use glance_gate::process::ProcessExecutor;
use glance_gate::run::{RunOptions, StoredPolicy, run_with};
use glance_gate::stage::{Action, CommandSpec, Input, Phase, Tier};
use glance_gate::stored::VerdictStore;
use glance_gate::verdict::Verdict;

use support::mac_safe::MacSafe;
use support::{RecordingJournal, ScriptedGuard, host_with};

fn temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "glance-gate-rerun-{label}-{}-{nanos}",
        std::process::id()
    ))
}

fn shell(command: String) -> CommandSpec {
    CommandSpec::new("/bin/sh").args(["-c", command.as_str()])
}

fn stage(id: &str, inputs: Vec<Input>, marker: &Path) -> glance_gate::stage::Stage {
    let mut stage = support::stage(id, Tier::Hidden, Phase::Normal, 5, 100);
    stage.inputs = inputs;
    stage.action = Action::Command {
        command: shell(format!("printf 'run\\n' >> '{}'", marker.to_string_lossy())),
    };
    stage.starts_session = false;
    stage
}

fn plan_for(root: &Path, stage: glance_gate::stage::Stage, run_id: &str) -> Plan {
    let host = host_with(root.to_path_buf(), root.to_path_buf(), HostOs::Linux);
    plan(
        &StageTable {
            preflight: Vec::new(),
            stages: vec![stage],
            deferred: Vec::new(),
        },
        &Request::hidden(run_id),
        &host,
    )
    .expect("plan")
}

fn run_once(plan: &Plan, store: &mut VerdictStore, parent: BTreeMap<String, String>) -> Verdict {
    let safe = MacSafe::temporary("rerun");
    safe.assert_complete();
    let mut environment = safe.parent_env();
    environment.extend(parent);
    let mut executor = ProcessExecutor::with_parent_environment(plan.host.clone(), environment);
    let mut clock = SystemClock::new();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = RecordingJournal::default();
    run_with(
        plan,
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
        RunOptions {
            stored: Some(store),
            policy: StoredPolicy::On,
        },
    )
    .verdict
}

fn line_count(path: &Path) -> usize {
    fs::read_to_string(path)
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

fn parent_env(path: Option<&Path>) -> BTreeMap<String, String> {
    BTreeMap::from([(
        "PATH".to_owned(),
        path.map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/usr/bin:/bin".to_owned()),
    )])
}

fn git_repo(label: &str) -> PathBuf {
    let root = temp_dir(label);
    fs::create_dir_all(&root).expect("repo dir");
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .expect("git init");
    assert!(status.success());
    fs::write(root.join("tracked.txt"), "one").expect("tracked");
    let status = std::process::Command::new("git")
        .args(["add", "tracked.txt"])
        .current_dir(&root)
        .status()
        .expect("git add");
    assert!(status.success());
    root
}

#[test]
fn an_uncommitted_edit_and_a_new_untracked_file_each_force_a_run() {
    let root = git_repo("source");
    let store_dir = temp_dir("source-store");
    let marker = temp_dir("source-marker");
    let mut store = VerdictStore::new(&store_dir);
    let stage = stage("source", vec![Input::SourceTree], &marker);
    let plan = plan_for(&root, stage, "source-run");

    assert_eq!(
        run_once(&plan, &mut store, parent_env(None)),
        Verdict::pass()
    );
    assert_eq!(line_count(&marker), 1);

    assert_eq!(
        run_once(&plan, &mut store, parent_env(None)),
        Verdict::pass()
    );
    assert_eq!(line_count(&marker), 1, "same tree reuses the stored pass");

    fs::write(root.join("tracked.txt"), "two").expect("uncommitted edit");
    assert_eq!(
        run_once(&plan, &mut store, parent_env(None)),
        Verdict::pass()
    );
    assert_eq!(line_count(&marker), 2, "an uncommitted edit forces a run");

    fs::write(root.join("new-untracked.txt"), "new").expect("untracked");
    assert_eq!(
        run_once(&plan, &mut store, parent_env(None)),
        Verdict::pass()
    );
    assert_eq!(line_count(&marker), 3, "a new untracked file forces a run");

    let _removed = fs::remove_dir_all(&root);
    let _removed = fs::remove_dir_all(&store_dir);
    let _removed = fs::remove_file(&marker);
}

fn fake_tool(dir: &Path, name: &str, output: &str) {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\nprintf '%s\\n' '{output}'\n")).expect("fake tool");
    let mut permissions = fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("chmod");
}

#[test]
fn a_toolchain_change_forces_a_run() {
    let root = temp_dir("toolchain-root");
    fs::create_dir_all(&root).expect("root");
    let bin = temp_dir("toolchain-bin");
    fs::create_dir_all(&bin).expect("bin");
    for (name, output) in [
        ("cargo", "cargo 1.100.0"),
        ("swiftc", "Swift 6.0"),
        ("xcodebuild", "Xcode 16.2"),
        ("xcrun", "15.2"),
        ("python3", "Python 3.13.0"),
        ("rustc", "rustc 1.100.0"),
    ] {
        fake_tool(&bin, name, output);
    }
    let store_dir = temp_dir("toolchain-store");
    let marker = temp_dir("toolchain-marker");
    let mut store = VerdictStore::new(&store_dir);
    let stage = stage("toolchain", vec![Input::Toolchain], &marker);
    let plan = plan_for(&root, stage, "toolchain-run");

    assert_eq!(
        run_once(&plan, &mut store, parent_env(Some(&bin))),
        Verdict::pass()
    );
    assert_eq!(line_count(&marker), 1);

    assert_eq!(
        run_once(&plan, &mut store, parent_env(Some(&bin))),
        Verdict::pass()
    );
    assert_eq!(line_count(&marker), 1, "same toolchain reuses the pass");

    fake_tool(&bin, "rustc", "rustc 1.101.0");
    assert_eq!(
        run_once(&plan, &mut store, parent_env(Some(&bin))),
        Verdict::pass()
    );
    assert_eq!(line_count(&marker), 2, "a toolchain change forces a run");

    let _removed = fs::remove_dir_all(&root);
    let _removed = fs::remove_dir_all(&bin);
    let _removed = fs::remove_dir_all(&store_dir);
    let _removed = fs::remove_file(&marker);
}

#[test]
fn an_edit_while_the_stage_runs_leaves_no_stored_pass_and_no_key() {
    let root = git_repo("mid-run");
    let store_dir = temp_dir("mid-run-store");
    let mut store = VerdictStore::new(&store_dir);
    let tracked = root.join("tracked.txt");
    let mut stage = stage("mid-run", vec![Input::SourceTree], Path::new("/dev/null"));
    stage.action = Action::Command {
        command: shell(format!("printf two > '{}'", tracked.to_string_lossy())),
    };
    let plan = plan_for(&root, stage, "mid-run");
    let mut executor =
        ProcessExecutor::with_parent_environment(plan.host.clone(), parent_env(None));
    let report = run_with(
        &plan,
        &mut executor,
        &mut SystemClock::new(),
        &mut ScriptedGuard::healthy(),
        &mut RecordingJournal::default(),
        RunOptions {
            stored: Some(&mut store),
            policy: StoredPolicy::On,
        },
    );
    assert_eq!(report.verdict, Verdict::pass());
    assert!(!report.stages[0].recorded);
    assert_eq!(report.stages[0].key, None, "a resume must not reuse it");
    assert!(
        !store_dir.exists(),
        "nothing may be filed under the old tree"
    );
    fs::remove_dir_all(&root).expect("clean up");
}
