//! The production resolver: path inputs become content digests, never paths or mtimes, and an
//! unreadable path becomes an unreadable input (so its stage has no key).

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use glance_gate::executor::Executor;
use glance_gate::plan::HostOs;
use glance_gate::process::ProcessExecutor;
use glance_gate::stage::{Action, AppRole, Input, Phase, Tier};
use glance_gate::stored::{ResolvedValue, StageKey, stage_key};
use glance_gate::verdict::FailureClass;

use support::host_with;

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
    let mut executor = ProcessExecutor::new(host.clone());
    let resolved = executor
        .resolve(&[Input::App(AppRole::Fixed)])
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
    let mut executor = ProcessExecutor::new(host.clone());
    let resolved = executor
        .resolve(&[Input::App(AppRole::Fixed)])
        .expect("resolve never fails for a missing path");
    assert!(matches!(
        resolved[0].value,
        ResolvedValue::Unreadable { .. }
    ));
    let stage = support::stage("scenario", Tier::Hidden, Phase::Normal, 5, 100);
    assert!(stage_key(&stage, &resolved).is_err());
    let _removed = fs::remove_dir_all(&root);
}

#[test]
fn the_runner_binary_is_part_of_every_resolution() {
    let root = temp_root("runner");
    write_bundle(&root, "same");
    let host = host_for(&root);
    let mut executor = ProcessExecutor::new(host);
    let resolved = executor
        .resolve(&[Input::App(AppRole::Fixed)])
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

#[test]
fn a_script_is_hashed_by_content() {
    let root = temp_root("script");
    fs::create_dir_all(root.join("scripts")).expect("scripts");
    fs::write(root.join("scripts/gate.sh"), "echo one").expect("script");
    let host = host_for(&root);
    let mut executor = ProcessExecutor::new(host.clone());
    let resolved = executor
        .resolve(&[Input::Script("scripts/gate.sh".to_owned())])
        .expect("resolve");
    let ResolvedValue::Content(first) = &resolved[0].value else {
        panic!("expected a content digest");
    };

    fs::write(root.join("scripts/gate.sh"), "echo two").expect("script");
    let mut executor = ProcessExecutor::new(host);
    let resolved = executor
        .resolve(&[Input::Script("scripts/gate.sh".to_owned())])
        .expect("resolve");
    let ResolvedValue::Content(second) = &resolved[0].value else {
        panic!("expected a content digest");
    };
    assert_ne!(first, second);
    assert!(first.starts_with("blake3:"));
    let _removed = fs::remove_dir_all(&root);
}
