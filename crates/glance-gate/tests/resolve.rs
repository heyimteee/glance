//! The production resolver: path inputs become content digests, never paths or mtimes, and an
//! unreadable path becomes an unreadable input (so its stage has no key).

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use glance_gate::executor::Executor;
use glance_gate::plan::HostOs;
use glance_gate::process::ProcessExecutor;
use glance_gate::stage::{Action, AppRole, Input, Phase, Tier};
use glance_gate::stored::{ResolvedValue, StageKey, stage_key};
use glance_gate::verdict::FailureClass;

use support::host_with;
use support::mac_safe::MacSafe;

fn fixture_executor(host: glance_gate::plan::Host) -> ProcessExecutor {
    let safe = MacSafe::temporary("resolve");
    safe.assert_complete();
    ProcessExecutor::with_parent_environment(host, safe.parent_env())
}

fn temp_root(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "glance-gate-resolve-{label}-{}-{nanos}",
        std::process::id()
    ))
}

fn write_bundle(root: &Path, marker: &str) {
    let app = root.join("dist/Glance.app");
    fs::create_dir_all(app.join("Contents/MacOS")).expect("app dirs");
    fs::create_dir_all(app.join("Contents/Resources")).expect("resources");
    fs::write(app.join("Contents/Info.plist"), "<plist/>").expect("plist");
    fs::write(
        app.join("Contents/MacOS/Glance"),
        format!("binary-{marker}"),
    )
    .expect("binary");
    fs::write(app.join("Contents/Resources/app.icns"), "icon").expect("icon");
}

fn host_for(root: &Path) -> glance_gate::plan::Host {
    let mut host = host_with(root.to_path_buf(), root.to_path_buf(), HostOs::MacOs);
    host.app.fixed = root.join("dist/Glance.app");
    host
}

fn fingerprint(host: glance_gate::plan::Host) -> (ResolvedValue, StageKey) {
    let mut executor = fixture_executor(host.clone());
    let resolved = executor
        .resolve(&[Input::App(AppRole::Fixed)], &BTreeMap::new())
        .expect("resolve");
    let mut stage = support::stage("scenario", Tier::Hidden, Phase::Normal, 5, 100);
    stage.action = Action::Scenario {
        command: glance_gate::stage::CommandSpec::new("/bin/vsession-scenario")
            .arg("hidden-flow")
            .arg("--app")
            .arg(host.app(AppRole::Fixed)),
        scenario: "hidden-flow".to_owned(),
        expectation: glance_gate::stage::ScenarioExpectation::Pass,
    };
    stage.failure_class = FailureClass::Product;
    let key = stage_key(&stage, &resolved).expect("key");

    (resolved[0].value.clone(), key)
}

#[test]
fn two_checkouts_with_the_same_bundle_key_the_same() {
    let first = temp_root("first");
    let second = temp_root("second");
    write_bundle(&first, "same");
    write_bundle(&second, "same");

    let first_host = host_for(&first);
    let second_host = host_for(&second);
    let (first_value, first_key) = fingerprint(first_host);
    let (second_value, second_key) = fingerprint(second_host);

    assert!(matches!(first_value, ResolvedValue::Content(_)));
    assert_eq!(
        first_value, second_value,
        "content, not the path, is hashed"
    );
    assert_eq!(first_key, second_key, "identical bundles reuse the verdict");

    let _removed = fs::remove_dir_all(&first);
    let _removed = fs::remove_dir_all(&second);
}

#[test]
fn changing_one_bundled_resource_changes_the_key() {
    let root = temp_root("changed");
    write_bundle(&root, "same");
    let host = host_for(&root);
    let (_, before) = fingerprint(host.clone());

    fs::write(
        root.join("dist/Glance.app/Contents/Resources/app.icns"),
        "different",
    )
    .expect("write");
    let (_, after) = fingerprint(host);
    assert_ne!(before, after, "a bundled resource is part of the app input");
    let _removed = fs::remove_dir_all(&root);
}

#[test]
fn an_mtime_change_does_not_change_the_key() {
    let root = temp_root("mtime");
    write_bundle(&root, "same");
    let host = host_for(&root);
    let (_, before) = fingerprint(host.clone());

    let file = fs::File::options()
        .write(true)
        .open(root.join("dist/Glance.app/Contents/MacOS/Glance"))
        .expect("open");
    file.set_times(
        fs::FileTimes::new().set_modified(SystemTime::now() + Duration::from_secs(3_600)),
    )
    .expect("set mtime");
    let (_, after) = fingerprint(host);
    assert_eq!(before, after, "mtime is never an input");
    let _removed = fs::remove_dir_all(&root);
}

#[test]
fn a_missing_input_has_no_fingerprint_and_no_key() {
    let root = temp_root("missing");
    let host = host_for(&root);
    let mut executor = fixture_executor(host.clone());
    let resolved = executor
        .resolve(&[Input::App(AppRole::Fixed)], &BTreeMap::new())
        .expect("resolve never fails for a missing path");
    assert!(matches!(
        resolved[0].value,
        ResolvedValue::Unreadable { .. }
    ));
    let stage = support::stage("scenario", Tier::Hidden, Phase::Normal, 5, 100);
    assert!(stage_key(&stage, &resolved).is_err());
    let _removed = fs::remove_dir_all(&root);
}

fn environment_key(parent: BTreeMap<String, String>) -> StageKey {
    let root = temp_root("environment");
    let host = host_for(&root);
    let mut executor = ProcessExecutor::with_parent_environment(host, parent);
    let stage = support::stage(
        "environment",
        glance_gate::stage::Tier::Hidden,
        glance_gate::stage::Phase::Normal,
        5,
        100,
    );
    let resolved = executor.resolve(&[], &BTreeMap::new()).expect("resolve");
    stage_key(&stage, &resolved).expect("key")
}

#[test]
fn a_keyed_allowlisted_value_changes_the_key_and_an_unkeyed_one_does_not() {
    let base = BTreeMap::from([
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ("HOME".to_owned(), "/Users/test".to_owned()),
        ("USER".to_owned(), "test".to_owned()),
        ("CARGO_BUILD_JOBS".to_owned(), "4".to_owned()),
    ]);
    let mut other_path = base.clone();
    other_path.insert("PATH".to_owned(), "/opt/homebrew/bin:/usr/bin".to_owned());
    let mut other_user = base.clone();
    other_user.insert("USER".to_owned(), "someone-else".to_owned());
    let mut other_jobs = base.clone();
    other_jobs.insert("CARGO_BUILD_JOBS".to_owned(), "8".to_owned());

    let reference = environment_key(base);
    assert_ne!(
        reference,
        environment_key(other_path),
        "PATH can change which tools a stage runs"
    );
    assert_eq!(
        reference,
        environment_key(other_user),
        "USER changes identity, not the verdict"
    );
    assert_eq!(
        reference,
        environment_key(other_jobs),
        "build parallelism changes duration, not the verdict"
    );
}

#[test]
fn the_runner_binary_is_part_of_every_resolution() {
    let root = temp_root("runner");
    write_bundle(&root, "same");
    let host = host_for(&root);
    let mut executor = fixture_executor(host);
    let resolved = executor
        .resolve(&[Input::App(AppRole::Fixed)], &BTreeMap::new())
        .expect("resolve");
    let runner = resolved
        .iter()
        .find(|input| input.key == "gate.runner")
        .expect("the runner identity is an input");
    match &runner.value {
        ResolvedValue::Content(digest) => assert!(digest.starts_with("blake3:")),
        ResolvedValue::Unreadable { reason } => panic!("runner unreadable: {reason}"),
    }
    let _removed = fs::remove_dir_all(&root);
}

fn git_repo(label: &str) -> PathBuf {
    let root = temp_root(label);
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

fn fake_tool(dir: &Path, name: &str, output: &str) {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\nprintf '%s\\n' '{output}'\n")).expect("fake tool");
    let mut permissions = fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("chmod");
}

#[test]
fn an_uncommitted_edit_and_a_new_untracked_file_change_the_source_tree_digest() {
    let root = git_repo("tree-changes");
    let before = glance_gate::digest::source_tree(&root).expect("digest");

    fs::write(root.join("tracked.txt"), "two").expect("uncommitted edit");
    let after_edit = glance_gate::digest::source_tree(&root).expect("digest");
    assert_ne!(before, after_edit, "an uncommitted edit is an input");

    fs::write(root.join("new-untracked.txt"), "new").expect("untracked");
    let after_untracked = glance_gate::digest::source_tree(&root).expect("digest");
    assert_ne!(after_edit, after_untracked, "an untracked file is an input");

    use std::os::unix::fs::PermissionsExt;
    let tracked = root.join("tracked.txt");
    let mut permissions = fs::metadata(&tracked).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&tracked, permissions).expect("chmod");
    let after_mode = glance_gate::digest::source_tree(&root).expect("digest");
    assert_ne!(
        after_untracked, after_mode,
        "an executable bit is part of the tree input"
    );
    let _removed = fs::remove_dir_all(&root);
}

#[test]
fn an_ignored_file_does_not_change_the_source_tree_digest() {
    let root = git_repo("tree-ignored");
    fs::write(root.join(".gitignore"), "ignored.txt\n").expect("gitignore");
    let status = std::process::Command::new("git")
        .args(["add", ".gitignore"])
        .current_dir(&root)
        .status()
        .expect("git add");
    assert!(status.success());
    let before = glance_gate::digest::source_tree(&root).expect("digest");

    fs::write(root.join("ignored.txt"), "not an input").expect("ignored file");
    let after = glance_gate::digest::source_tree(&root).expect("digest");
    assert_eq!(
        before, after,
        "git-ignored files are not part of the tree input"
    );
    let _removed = fs::remove_dir_all(&root);
}

#[test]
fn the_source_tree_digest_is_computed_once_per_run() {
    let root = git_repo("tree-cache");
    let host = host_for(&root);
    let mut executor = fixture_executor(host.clone());
    let first = executor
        .resolve(&[Input::SourceTree], &BTreeMap::new())
        .expect("resolve");
    fs::write(root.join("tracked.txt"), "edited after the first digest").expect("edit");
    let second = executor
        .resolve(&[Input::SourceTree], &BTreeMap::new())
        .expect("resolve");
    assert_eq!(first, second, "one run hashes the tree once");

    let mut next_run = fixture_executor(host);
    let third = next_run
        .resolve(&[Input::SourceTree], &BTreeMap::new())
        .expect("resolve");
    assert_ne!(first, third, "the next run sees the edit");
    let _removed = fs::remove_dir_all(&root);
}

#[test]
fn the_source_tree_digest_is_well_under_a_second_on_this_repo() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let start = Instant::now();
    let digest = glance_gate::digest::source_tree(&root).expect("source tree digest");
    let elapsed = start.elapsed();
    eprintln!("source tree digest in {elapsed:?} ({digest})");
    assert!(
        elapsed < Duration::from_secs(1),
        "the source tree digest took {elapsed:?}"
    );
}

#[test]
fn a_toolchain_change_changes_the_version_report() {
    let first = temp_root("toolchain-one");
    let second = temp_root("toolchain-two");
    fs::create_dir_all(&first).expect("first");
    fs::create_dir_all(&second).expect("second");
    for dir in [&first, &second] {
        fake_tool(dir, "cargo", "cargo 1.100.0");
        fake_tool(dir, "swiftc", "Swift 6.0");
        fake_tool(dir, "xcodebuild", "Xcode 16.2");
        fake_tool(dir, "xcrun", "15.2");
        fake_tool(dir, "python3", "Python 3.13.0");
    }
    fake_tool(&first, "rustc", "rustc 1.100.0");
    fake_tool(&second, "rustc", "rustc 1.101.0");

    let first_report = glance_gate::digest::toolchain_report(Some(first.as_os_str()));
    let second_report = glance_gate::digest::toolchain_report(Some(second.as_os_str()));
    assert!(first_report.contains("rustc 1.100.0"));
    assert_ne!(
        first_report, second_report,
        "a toolchain change is an input"
    );
    let _removed = fs::remove_dir_all(&first);
    let _removed = fs::remove_dir_all(&second);
}

#[test]
fn a_script_is_hashed_by_content() {
    let root = temp_root("script");
    fs::create_dir_all(root.join("scripts")).expect("scripts");
    fs::write(root.join("scripts/gate.sh"), "echo one").expect("script");
    let host = host_for(&root);
    let mut executor = fixture_executor(host.clone());
    let resolved = executor
        .resolve(
            &[Input::Script("scripts/gate.sh".to_owned())],
            &BTreeMap::new(),
        )
        .expect("resolve");
    let ResolvedValue::Content(first) = &resolved[0].value else {
        panic!("expected a content digest");
    };

    fs::write(root.join("scripts/gate.sh"), "echo two").expect("script");
    let mut executor = fixture_executor(host);
    let resolved = executor
        .resolve(
            &[Input::Script("scripts/gate.sh".to_owned())],
            &BTreeMap::new(),
        )
        .expect("resolve");
    let ResolvedValue::Content(second) = &resolved[0].value else {
        panic!("expected a content digest");
    };
    assert_ne!(first, second);
    assert!(first.starts_with("blake3:"));
    let _removed = fs::remove_dir_all(&root);
}
