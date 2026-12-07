use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn the_dry_run_command_prints_the_hidden_plan_on_linux() {
    let output = Command::new(env!("CARGO_BIN_EXE_glance-gate"))
        .arg("dry-run")
        .arg("--root")
        .arg(root())
        .output()
        .expect("run glance-gate dry-run");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Glance gate plan"));
    assert!(stdout.contains("mode=hidden"));
    assert!(stdout.contains("stages=37"));
    assert!(stdout.contains("invocations=46"));
    assert!(stdout.contains("deferred"));
    assert!(stdout.contains("release-gate.hidden-memory"));
    assert!(stdout.contains("scenario.reg027.canary"));
    assert!(stdout.contains("soak.chained-10"));
    assert!(stdout.contains("release-gate.hidden-memory"));
}

#[test]
fn the_plan_command_exposes_the_typed_plan_as_json() {
    let output = Command::new(env!("CARGO_BIN_EXE_glance-gate"))
        .args(["plan", "--json", "--root"])
        .arg(root())
        .output()
        .expect("run glance-gate plan --json");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).expect("typed plan JSON");
    assert_eq!(plan["schema"], 2);
    assert_eq!(plan["mode"], "hidden");
    assert_eq!(plan["stages"].as_array().map(Vec::len), Some(37));
    assert_eq!(plan["preflight"].as_array().map(Vec::len), Some(15));
    assert_eq!(plan["deferred"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        plan["deferred"][0]["stage"]["id"],
        "release-gate.hidden-memory"
    );
}

#[test]
fn a_visible_plan_with_no_visible_stage_is_refused_on_any_os() {
    let output = Command::new(env!("CARGO_BIN_EXE_glance-gate"))
        .args(["dry-run", "--mode", "visible", "--root"])
        .arg(root())
        .output()
        .expect("run glance-gate dry-run --mode visible");
    assert_eq!(output.status.code(), Some(64));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no stages"), "stderr: {stderr}");
}

#[test]
fn the_quick_dry_run_prints_the_steps_and_names_what_is_not_run() {
    let output = Command::new(env!("CARGO_BIN_EXE_glance-gate"))
        .args(["quick", "--dry-run", "--base", "HEAD", "--root"])
        .arg(root())
        .output()
        .expect("run glance-gate quick --dry-run");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Glance gate quick plan"), "{stdout}");
    assert!(stdout.contains("1 logic"), "{stdout}");
    assert!(stdout.contains("bundle-macos-quick.sh"), "{stdout}");
    assert!(stdout.contains("not run:"), "{stdout}");
    assert!(stdout.contains("release-gate.hidden-memory"), "{stdout}");
    assert!(stdout.contains("verdict: dry run"), "{stdout}");
}

#[test]
fn the_real_quick_run_refuses_on_linux_with_the_environment_exit_code() {
    let output = Command::new(env!("CARGO_BIN_EXE_glance-gate"))
        .args(["quick", "--base", "HEAD", "--root"])
        .arg(root())
        .output()
        .expect("run glance-gate quick");
    assert_eq!(output.status.code(), Some(75));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Mac app"), "stderr: {stderr}");
}

#[test]
fn the_real_run_refuses_on_linux_with_the_environment_exit_code() {
    let output = Command::new(env!("CARGO_BIN_EXE_glance-gate"))
        .args(["run", "--root"])
        .arg(root())
        .output()
        .expect("run glance-gate run");
    assert_eq!(output.status.code(), Some(75));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("needs macOS"), "stderr: {stderr}");
}
