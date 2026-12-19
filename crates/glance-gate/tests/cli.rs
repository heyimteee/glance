use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A CLI command with the app inputs a plan needs. The paths need not exist for a dry run; a
/// real command still refuses on Linux before it starts anything.
fn command() -> Command {
    let fixture = PathBuf::from("/tmp/opencode/glance-cli-fixture");
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_glance-gate"));
    command
        .env("VSESSION_FIXED", fixture.join("Glance Dev.app"))
        .env("VSESSION_CANARY027", fixture.join("GlanceCanary027.app"))
        .env("VSESSION_PRE076", fixture.join("GlanceE2EPre076.app"))
        .env(
            "VSESSION_CANARY_ACT",
            fixture.join("GlanceActivationCanary.app"),
        )
        .env("GLANCE_GATE_RELEASE_APP", fixture.join("Glance.app"));
    command
}

#[test]
fn the_dry_run_command_prints_the_hidden_plan_on_linux() {
    let output = command()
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
    assert!(stdout.contains("stages=41"));
    assert!(stdout.contains("invocations=50"));
    assert!(stdout.contains("deferred"));
    assert!(stdout.contains("release-gate.hidden-memory"));
    assert!(stdout.contains("scenario.reg027.canary"));
    assert!(stdout.contains("soak.chained-10"));
    assert!(stdout.contains("release-gate.hidden-memory"));
}

#[test]
fn the_plan_command_exposes_the_typed_plan_as_json() {
    let output = command()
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
    assert_eq!(plan["stages"].as_array().map(Vec::len), Some(41));
    assert_eq!(plan["preflight"].as_array().map(Vec::len), Some(17));
    assert_eq!(plan["deferred"].as_array().map(Vec::len), Some(0));
}

#[test]
fn a_visible_plan_with_no_visible_stage_is_refused_on_any_os() {
    let output = command()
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
    let output = command()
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
fn the_first_dry_run_prints_the_short_mode() {
    let output = command()
        .args(["quick", "--dry-run", "--first", "--base", "HEAD", "--root"])
        .arg(root())
        .output()
        .expect("run glance-gate quick --dry-run --first");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("mode=first (short)"), "{stdout}");
    assert!(stdout.contains("--first budget"), "{stdout}");
    assert!(stdout.contains("not in quick mode"), "{stdout}");
}

#[cfg(target_os = "linux")]
#[test]
fn the_real_quick_run_refuses_on_linux_with_the_environment_exit_code() {
    let output = command()
        .args(["quick", "--base", "HEAD", "--root"])
        .arg(root())
        .output()
        .expect("run glance-gate quick");
    assert_eq!(output.status.code(), Some(75));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Mac app"), "stderr: {stderr}");
}

#[cfg(target_os = "linux")]
#[test]
fn the_real_run_refuses_on_linux_with_the_environment_exit_code() {
    let output = command()
        .args(["run", "--root"])
        .arg(root())
        .output()
        .expect("run glance-gate run");
    assert_eq!(output.status.code(), Some(75));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("needs macOS"), "stderr: {stderr}");
}

#[test]
fn the_nightly_command_is_refused_as_an_unknown_command() {
    let output = command()
        .args(["nightly", "--dry-run", "--root"])
        .arg(root())
        .output()
        .expect("run glance-gate nightly");
    assert_eq!(output.status.code(), Some(64), "nightly must be refused");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("unknown command nightly"),
        "stderr: {stderr}"
    );
}

#[test]
fn the_away_dry_run_works_on_linux_and_shows_order_estimate_and_deferred() {
    let output = command()
        .args([
            "dry-run",
            "--mode",
            "away",
            "--away-words",
            "coffee break",
            "--away-at-ms",
            "1766000000000",
            "--root",
        ])
        .arg(root())
        .output()
        .expect("run glance-gate away dry-run");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("mode=away"));
    assert!(stdout.contains("approval: \"coffee break\" at 1766000000000"));
    assert!(stdout.contains("estimate:"));
    assert!(stdout.contains("settings: quiet=30s real-cursor-rounds=10"));
    assert!(stdout.contains("deferred (typed, not run by this version):"));
    assert!(stdout.contains("away.fact.app-code-sha256"));
    let quiet = stdout.find("001 away.quiet").expect("first stage is quiet");
    let settings = stdout
        .find("away.settings.visible")
        .expect("Settings is the first visible stage after quiet");
    assert!(quiet < settings);
    assert!(stdout.contains("--quiet-done"));
    assert!(!stdout.contains("--idle-floor"));
    assert!(!stdout.contains("away.reg154"));
    assert!(
        stdout.contains("\"--real-cursor-rounds\", \"10\""),
        "the default 10 must reach the calibration write: {stdout}"
    );
}

#[test]
fn three_real_cursor_rounds_is_the_explicit_switch_and_flows_to_the_record() {
    let output = command()
        .args([
            "dry-run",
            "--mode",
            "away",
            "--away-words",
            "coffee break",
            "--away-at-ms",
            "1766000000000",
            "--real-cursor-rounds",
            "3",
            "--root",
        ])
        .arg(root())
        .output()
        .expect("run glance-gate away three-round dry-run");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("real-cursor-rounds=3"), "{stdout}");
    assert!(stdout.contains("\"--runs\", \"3\""), "{stdout}");
    assert!(
        stdout.contains("\"--real-cursor-rounds\", \"3\""),
        "the switch must reach the calibration write: {stdout}"
    );
}

#[test]
fn fewer_than_three_real_cursor_rounds_is_refused_with_exit_64_everywhere() {
    for args in [
        vec![
            "dry-run",
            "--mode",
            "away",
            "--away-words",
            "coffee break",
            "--away-at-ms",
            "1766000000000",
        ],
        vec!["dry-run", "--mode", "hidden"],
        vec![
            "plan",
            "--mode",
            "away",
            "--away-words",
            "coffee break",
            "--away-at-ms",
            "1766000000000",
        ],
    ] {
        let mut full: Vec<&str> = args;
        full.extend(["--real-cursor-rounds", "2", "--root"]);
        let output = command()
            .args(&full)
            .arg(root())
            .output()
            .expect("run glance-gate with two rounds");
        assert_eq!(output.status.code(), Some(64), "{full:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("--real-cursor-rounds") && stderr.contains("at least 3"),
            "{full:?}: {stderr}"
        );
    }
}

#[test]
fn the_deleted_away_switches_are_refused() {
    let output = command()
        .args([
            "dry-run",
            "--mode",
            "away",
            "--away-words",
            "coffee break",
            "--away-at-ms",
            "1766000000000",
            "--remove-old-build-reg154",
            "--root",
        ])
        .arg(root())
        .output()
        .expect("run glance-gate away dry-run with a deleted switch");
    assert_eq!(output.status.code(), Some(64));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("unknown argument"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn an_away_dry_run_without_words_and_a_time_is_refused() {
    let output = command()
        .args(["dry-run", "--mode", "away", "--root"])
        .arg(root())
        .output()
        .expect("run glance-gate away dry-run without approval");
    assert_eq!(output.status.code(), Some(64));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--away-words"), "stderr: {stderr}");
}

#[test]
fn rehearse_needs_a_scope_and_refuses_an_unknown_one() {
    let output = command()
        .arg("rehearse")
        .arg("--root")
        .arg(root())
        .output()
        .expect("run glance-gate rehearse");
    assert_eq!(output.status.code(), Some(64));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--for away|release"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = command()
        .args(["rehearse", "--for", "nightly"])
        .output()
        .expect("run glance-gate rehearse --for nightly");
    assert_eq!(output.status.code(), Some(64));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("unknown rehearsal scope"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn plan_refuses_a_resume_request() {
    let output = command()
        .args([
            "plan",
            "--mode",
            "away",
            "--away-words",
            "coffee break",
            "--away-at-ms",
            "1766000000000",
            "--resume",
            "old-run",
            "--root",
        ])
        .arg(root())
        .output()
        .expect("run glance-gate plan --resume");
    assert_eq!(output.status.code(), Some(64));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("run options"), "stderr: {stderr}");
}

#[test]
fn the_dry_run_shows_the_lane_schedule_estimate_and_limiter() {
    let output = command()
        .args(["dry-run", "--lanes", "4", "--session-slots", "2", "--root"])
        .arg(root())
        .output()
        .expect("run glance-gate dry-run --lanes 4");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("schedule (lanes=4, session slots=2):"),
        "{stdout}"
    );
    assert!(stdout.contains("lane 0"), "{stdout}");
    assert!(stdout.contains("estimate:"), "{stdout}");
    assert!(stdout.contains("limit:"), "{stdout}");
    // Today the tools hold one session slot and four scripts read the shared current pointer;
    // the estimator names that rather than promising a parallel speed-up.
    assert!(stdout.contains("current` pointer"), "{stdout}");
}

#[test]
fn a_lane_count_or_session_slot_count_outside_bounds_is_refused() {
    for (flag, value, message) in [
        ("--lanes", "5", "lanes must be 1 to 4"),
        (
            "--session-slots",
            "0",
            "session slots must be 1 to 2 (hidden slots 0..=1; wallpaper begins at base + 17)",
        ),
        (
            "--session-slots",
            "3",
            "session slots must be 1 to 2 (hidden slots 0..=1; wallpaper begins at base + 17)",
        ),
    ] {
        let output = command()
            .args(["dry-run", flag, value, "--root"])
            .arg(root())
            .output()
            .expect("run glance-gate dry-run with a bad lane count");
        assert_eq!(output.status.code(), Some(64), "{flag} {value}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(message), "stderr: {stderr}");
    }
}

#[test]
fn away_mode_refuses_lane_options() {
    let output = command()
        .args([
            "dry-run",
            "--mode",
            "away",
            "--away-words",
            "I am away",
            "--away-at-ms",
            "1",
            "--lanes",
            "2",
            "--root",
        ])
        .arg(root())
        .output()
        .expect("run away dry-run with lanes");
    assert_eq!(output.status.code(), Some(64));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("away mode runs one serial lane"),
        "{stderr}"
    );
}

#[test]
fn the_away_run_refuses_stored_verdict_options_instead_of_ignoring_them() {
    for flag in ["--stored-verdicts", "--fresh"] {
        let output = command()
            .args([
                "run",
                "--mode",
                "away",
                "--away-words",
                "I am away for coffee",
                "--away-at-ms",
                "1766000000000",
                flag,
            ])
            .arg("--root")
            .arg(root())
            .output()
            .expect("run glance-gate run");
        assert_eq!(output.status.code(), Some(64), "{flag}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(flag),
            "the refusal must name {flag}: {stderr}"
        );
    }
    let output = command()
        .args([
            "run",
            "--mode",
            "away",
            "--away-words",
            "I am away for coffee",
            "--away-at-ms",
            "1766000000000",
            "--store",
            "/tmp/glance-gate-store",
        ])
        .arg("--root")
        .arg(root())
        .output()
        .expect("run glance-gate run");
    assert_eq!(output.status.code(), Some(64));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--store"), "{stderr}");
}

#[cfg(target_os = "linux")]
#[test]
fn prepare_needs_no_approval_words() {
    let output = command()
        .args(["prepare", "--for", "away", "--root"])
        .arg(root())
        .output()
        .expect("run glance-gate prepare");
    assert_eq!(output.status.code(), Some(75));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("must run on the Mac"), "stderr: {stderr}");
    assert!(!stderr.contains("--away-words"), "stderr: {stderr}");
    assert!(!stderr.contains("away approval"), "stderr: {stderr}");
}

#[test]
fn check_final_runs_the_same_script_with_stop_after_proof_and_the_final_environment() {
    let root = std::env::temp_dir().join(format!("glance-gate-check-final-{}", std::process::id()));
    std::fs::create_dir_all(root.join("scripts")).expect("scripts");
    std::fs::create_dir_all(root.join("dist/Glance.app/Contents/MacOS")).expect("app");
    std::fs::write(root.join("dist/Glance.app/Contents/MacOS/Glance"), "app").expect("binary");
    std::fs::write(root.join("release.toml"), "open = 28.0\n").expect("ceilings");
    let record = root.join("check-final.env");
    let script = root.join("scripts/verify-release-gate.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" > '{}'\nenv | grep -E '^(VSESSION_|GLANCE_)' >> '{}'\nexit 70\n",
            record.display(),
            record.display()
        ),
    )
    .expect("script");
    let mut permissions = std::fs::metadata(&script).expect("metadata").permissions();
    use std::os::unix::fs::PermissionsExt;
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).expect("chmod");
    let app = root.join("dist/Glance.app");
    let output = command()
        .args(["check-final", "--root"])
        .arg(&root)
        .args(["--app", &app.to_string_lossy()])
        .args(["--user-approved-away", "the user said away"])
        .output()
        .expect("check-final");
    assert_eq!(output.status.code(), Some(70));
    let text = std::fs::read_to_string(&record).expect("record");
    assert!(
        text.contains(
            "--final --visible-only --stop-after-proof --user-approved-away the user said away"
        ),
        "{text}"
    );
    for key in [
        "VSESSION_FIXED=",
        "GLANCE_HIDDEN_DEV_APP=",
        "GLANCE_GATE_BIN=",
        "VSESSION_CANARY027=",
    ] {
        assert!(
            text.contains(key),
            "the final environment misses {key}: {text}"
        );
    }
    drop(std::fs::remove_dir_all(root));
}

// --- Wave 3 CLI wiring: validate-scenarios / check-budgets / judge-paired /
// --- release-plan end-to-end binary tests (real CARGO_BIN_EXE_glance-gate).

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "glance-gate-cli-{label}-{}-{n}",
        std::process::id()
    ));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write_file(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dir");
    }
    std::fs::write(path, text).expect("write fixture file");
}

fn dir_entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("read dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

fn run_cli(args: &[&str]) -> std::process::Output {
    command().args(args).output().expect("run glance-gate")
}

const VALID_SPEC: &str = r#"{
  "name": "open",
  "description": "minimal valid fixture",
  "settings_qa": false,
  "activation_debug": null,
  "tests_time_itself": false,
  "required_paths": ["notch-hover"],
  "steps": [
    {"kind": "hover-notch"},
    {"kind": "wait-for", "predicate": {"kind": "notch-expanded"}, "timeout_ms": 1000, "check_id": "hover_expands_notch"}
  ]
}"#;

const INVALID_SPEC_QA: &str = r#"{
  "name": "open",
  "description": "QA open path on a user-path scenario must be refused",
  "settings_qa": true,
  "activation_debug": null,
  "tests_time_itself": false,
  "required_paths": ["notch-hover"],
  "steps": [
    {"kind": "hover-notch"},
    {"kind": "wait-for", "predicate": {"kind": "notch-expanded"}, "timeout_ms": 1000, "check_id": "hover_expands_notch"}
  ]
}"#;

#[test]
fn validate_scenarios_defaults_to_the_real_committed_scenarios_dir() {
    // No --dir: the default is <repo_root>/tools/vsession/scenarios with the
    // repo root as the working directory.
    let output = command()
        .current_dir(root())
        .arg("validate-scenarios")
        .output()
        .expect("run glance-gate validate-scenarios");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    // 8 settings + 5 notch committed specs at c63c5fa.
    assert!(stdout.contains("total=13"), "{stdout}");
    assert!(stdout.contains("passed=13"), "{stdout}");
    assert!(stdout.contains("failed=0"), "{stdout}");
}

#[test]
fn validate_scenarios_json_reports_a_valid_temp_spec() {
    let dir = temp_dir("scenarios-ok");
    write_file(&dir.join("settings/open.json"), VALID_SPEC);
    write_file(&dir.join("notch/hover.json"), VALID_SPEC);
    let output = run_cli(&[
        "validate-scenarios",
        "--dir",
        dir.to_str().expect("utf8 dir"),
        "--json",
    ]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("validate-scenarios JSON");
    assert_eq!(value["total"], 2);
    assert_eq!(value["passed"], 2);
    assert_eq!(value["failed"], 0);
    assert_eq!(value["ok"], true);
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn validate_scenarios_invalid_spec_exits_1_and_names_the_error() {
    let dir = temp_dir("scenarios-invalid");
    write_file(&dir.join("settings/open.json"), INVALID_SPEC_QA);
    let output = run_cli(&[
        "validate-scenarios",
        "--dir",
        dir.to_str().expect("utf8 dir"),
    ]);
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("FAIL"), "{stdout}");
    assert!(stdout.contains("settings_qa"), "{stdout}");
    assert!(stdout.contains("failed=1"), "{stdout}");
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn validate_scenarios_malformed_json_exits_1() {
    let dir = temp_dir("scenarios-malformed");
    write_file(&dir.join("settings/broken.json"), "{not json");
    let output = run_cli(&[
        "validate-scenarios",
        "--dir",
        dir.to_str().expect("utf8 dir"),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1));
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("validate-scenarios JSON");
    assert_eq!(value["total"], 1);
    assert_eq!(value["passed"], 0);
    assert_eq!(value["failed"], 1);
    assert_eq!(value["ok"], false);
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn validate_scenarios_missing_dir_bad_args_and_empty_dir() {
    let dir = temp_dir("scenarios-args");
    let missing = dir.join("does-not-exist");
    let output = run_cli(&[
        "validate-scenarios",
        "--dir",
        missing.to_str().expect("utf8 dir"),
    ]);
    assert_eq!(output.status.code(), Some(64), "missing dir");
    let output = run_cli(&["validate-scenarios", "--bogus"]);
    assert_eq!(output.status.code(), Some(64), "unknown argument");
    // An existing but empty dir validates nothing: never a pass.
    let empty = temp_dir("scenarios-empty");
    let output = run_cli(&[
        "validate-scenarios",
        "--dir",
        empty.to_str().expect("utf8 dir"),
    ]);
    assert_eq!(output.status.code(), Some(1), "empty dir must not exit 0");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("total=0"),
        "stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    drop(std::fs::remove_dir_all(&dir));
    drop(std::fs::remove_dir_all(&empty));
}

const SHIPPED_FIRST_CLICK_GLANCE: &str = "\
t=1767000001000 lvl=info code=settings.key stage=commit generation=7\n\
t=1767000001010 lvl=info code=settings.focus key_window=1\n\
t=1767000001011 lvl=debug code=settings.level level=3\n\
t=1767000001020 lvl=info code=settings.key stage=handover generation=7 active=false\n";
const SHIPPED_FIRST_CLICK_VP: &str = "\
{\"event\":\"focus_installed\",\"pid\":123,\"seq\":1,\"ts\":2.0}\n\
{\"event\":\"focus_key\",\"app_active\":false,\"nonactivating\":true,\"pid\":123,\"seq\":2,\"ts\":2.1,\"window\":240412}\n";
const PRE155_OPEN_GLANCE: &str = "\
t=1767000000000 lvl=info code=settings.show active=false key=true panel=true keys=true\n\
t=1767000000010 lvl=info code=settings.focus key_window=1\n\
t=1767000000011 lvl=debug code=settings.level level=3\n";
const PRE155_OPEN_VP: &str = "\
{\"event\":\"focus_installed\",\"pid\":123,\"seq\":1,\"ts\":1.0}\n\
{\"event\":\"focus_key\",\"app_active\":false,\"nonactivating\":true,\"pid\":123,\"seq\":2,\"ts\":1.1,\"window\":240412}\n\
{\"event\":\"activate_called\",\"kind\":\"NSApp.activate\",\"pid\":123,\"seq\":3,\"ts\":1.2}\n";
const OPEN_INACTIVE_WITH_GATE_GLANCE: &str = "\
t=1767000000000 lvl=info code=settings.show active=false key=false panel=true keys=false\n\
t=1767000000010 lvl=info code=settings.key stage=open active=false decision=keys_stay_with_user_app\n\
GATE_COMPACT_PLAYING_EVIDENCE presents=0 wakes=0 seconds=10 idle_cpu_pct=0.05 instructions=123\n";
const OPEN_INACTIVE_VP: &str = "\
{\"event\":\"focus_installed\",\"pid\":123,\"seq\":1,\"ts\":1.0}\n\
{\"event\":\"cmd_open\",\"pid\":123,\"seq\":2,\"ts\":1.1}\n";

const PHASE_914_GLANCE: &str = "\
t=978307301200 lvl=info code=settings.focus key_window=1\n\
t=978307301300 lvl=debug code=settings.level level=3\n";
const PHASE_914_VP: &str = "\
{\"event\":\"focus_installed\",\"pid\":123,\"seq\":1,\"ts\":100.0}\n\
{\"event\":\"activate_called\",\"kind\":\"NSApp.activate\",\"pid\":123,\"seq\":18,\"ts\":100.5}\n\
{\"event\":\"button_down\",\"pid\":123,\"seq\":156,\"ts\":101.0,\"x\":1146.0,\"y\":956.0}\n\
{\"event\":\"focus_key\",\"app_active\":false,\"nonactivating\":true,\"pid\":123,\"seq\":164,\"ts\":101.2,\"window\":240412}\n\
{\"event\":\"button_down\",\"pid\":123,\"seq\":191,\"ts\":102.0,\"x\":700.0,\"y\":600.0}\n";
const PHASE_FIXED_VP: &str = "\
{\"event\":\"focus_installed\",\"pid\":123,\"seq\":1,\"ts\":100.0}\n\
{\"event\":\"activate_called\",\"kind\":\"NSApp.activate\",\"pid\":123,\"seq\":18,\"ts\":100.5}\n\
{\"event\":\"button_down\",\"pid\":123,\"seq\":156,\"ts\":101.0,\"x\":1146.0,\"y\":956.0}\n\
{\"event\":\"button_down\",\"pid\":123,\"seq\":191,\"ts\":102.0,\"x\":700.0,\"y\":600.0}\n\
{\"event\":\"focus_key\",\"app_active\":false,\"nonactivating\":true,\"pid\":123,\"seq\":195,\"ts\":102.2,\"window\":240412}\n";

#[test]
fn check_budgets_open_phase_separates_914_from_fixed() {
    let dir = temp_dir("budgets-phase");
    let glance = dir.join("Glance.log");
    let vp = dir.join("vp.jsonl");
    write_file(&glance, PHASE_914_GLANCE);

    let run_phase = |vp_text: &str| {
        write_file(&vp, vp_text);
        run_cli(&[
            "check-budgets",
            "--glance-log",
            glance.to_str().expect("utf8 path"),
            "--vp-log",
            vp.to_str().expect("utf8 path"),
            "--interaction",
            "settings_open_inactive",
            "--phase",
            "open",
            "--json",
        ])
    };

    // 914-style: focus_key inside the open phase fails the budget.
    let output = run_phase(PHASE_914_VP);
    assert_eq!(output.status.code(), Some(1), "914 phase must fail");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert_eq!(value["phase"], "open");
    assert_eq!(value["counts"]["key_transitions"], 1);
    assert_eq!(
        value["counts"]["activation_requests"], 0,
        "pre-gear harness activation excluded"
    );

    // Fixed-style: identical whole-log counts, focus_key only after
    // the body click -> phase passes.
    let output = run_phase(PHASE_FIXED_VP);
    assert_eq!(output.status.code(), Some(0), "fixed phase must pass");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert_eq!(value["counts"]["key_transitions"], 0);
    assert_eq!(value["counts"]["activation_requests"], 0);

    // No gear button_down in the vp log: refuse (64), never pass-by-default.
    let output = run_phase(OPEN_INACTIVE_VP);
    assert_eq!(
        output.status.code(),
        Some(64),
        "undefined phase must refuse"
    );

    // Unknown phase name refuses too.
    let output = run_cli(&[
        "check-budgets",
        "--glance-log",
        glance.to_str().expect("utf8 path"),
        "--phase",
        "sideways",
    ]);
    assert_eq!(output.status.code(), Some(64), "unknown phase");
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn check_budgets_shipped_first_click_passes_its_interaction_budget() {
    let dir = temp_dir("budgets-pass");
    let glance = dir.join("Glance.log");
    let vp = dir.join("vp.jsonl");
    write_file(&glance, SHIPPED_FIRST_CLICK_GLANCE);
    write_file(&vp, SHIPPED_FIRST_CLICK_VP);
    let output = run_cli(&[
        "check-budgets",
        "--glance-log",
        glance.to_str().expect("utf8 path"),
        "--vp-log",
        vp.to_str().expect("utf8 path"),
        "--interaction",
        "settings_first_click",
        "--json",
    ]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("check-budgets JSON");
    assert_eq!(value["passed"], true);
    assert_eq!(value["counts"]["key_transitions"], 1);
    assert_eq!(value["counts"]["level_changes"], 1);
    assert_eq!(value["budgets"][0]["budget"], "settings_first_click");
    assert_eq!(value["budgets"][0]["passed"], true);
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn check_budgets_pre155_open_fails_exit_1_and_names_counters() {
    let dir = temp_dir("budgets-fail");
    let glance = dir.join("Glance.log");
    let vp = dir.join("vp.jsonl");
    write_file(&glance, PRE155_OPEN_GLANCE);
    write_file(&vp, PRE155_OPEN_VP);
    let output = run_cli(&[
        "check-budgets",
        "--glance-log",
        glance.to_str().expect("utf8 path"),
        "--vp-log",
        vp.to_str().expect("utf8 path"),
        "--interaction",
        "settings_open_inactive",
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1));
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("check-budgets JSON");
    assert_eq!(value["passed"], false);
    assert_eq!(value["counts"]["key_transitions"], 1);
    assert_eq!(value["counts"]["activation_requests"], 1);
    let failures = value["budgets"][0]["failures"]
        .as_array()
        .expect("failures");
    assert!(
        failures
            .iter()
            .any(|f| f["counter"] == "key_transitions" && f["limit"] == 0 && f["actual"] == 1),
        "{failures:?}"
    );
    assert!(
        failures
            .iter()
            .any(|f| f["counter"] == "activation_requests"),
        "{failures:?}"
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn check_budgets_all_built_ins_pass_on_a_quiet_open_window() {
    let dir = temp_dir("budgets-all");
    let glance = dir.join("Glance.log");
    let vp = dir.join("vp.jsonl");
    write_file(&glance, OPEN_INACTIVE_WITH_GATE_GLANCE);
    write_file(&vp, OPEN_INACTIVE_VP);
    let output = run_cli(&[
        "check-budgets",
        "--glance-log",
        glance.to_str().expect("utf8 path"),
        "--vp-log",
        vp.to_str().expect("utf8 path"),
    ]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    for name in [
        "settings_open_inactive",
        "settings_first_click",
        "idle_open_notch",
        "settings_close",
    ] {
        assert!(stdout.contains(name), "{stdout}");
        assert!(stdout.contains("PASS"), "{stdout}");
    }
    // Reported-only counters are printed, never enforced.
    assert!(stdout.contains("instructions"), "{stdout}");
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn check_budgets_bad_args_and_unreadable_files_exit_64() {
    let dir = temp_dir("budgets-args");
    let glance = dir.join("Glance.log");
    write_file(&glance, SHIPPED_FIRST_CLICK_GLANCE);
    // Missing --glance-log.
    let output = run_cli(&["check-budgets"]);
    assert_eq!(output.status.code(), Some(64), "missing --glance-log");
    // Unreadable glance log.
    let missing = dir.join("nope.log");
    let output = run_cli(&[
        "check-budgets",
        "--glance-log",
        missing.to_str().expect("utf8 path"),
    ]);
    assert_eq!(output.status.code(), Some(64), "unreadable glance log");
    // Unreadable vp log.
    let output = run_cli(&[
        "check-budgets",
        "--glance-log",
        glance.to_str().expect("utf8 path"),
        "--vp-log",
        missing.to_str().expect("utf8 path"),
    ]);
    assert_eq!(output.status.code(), Some(64), "unreadable vp log");
    // Unknown interaction name.
    let output = run_cli(&[
        "check-budgets",
        "--glance-log",
        glance.to_str().expect("utf8 path"),
        "--interaction",
        "no_such_budget",
    ]);
    assert_eq!(output.status.code(), Some(64), "unknown interaction");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("no_such_budget"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    drop(std::fs::remove_dir_all(&dir));
}

fn paired_line(run_id: &str, tier: &str, open_14s_mb: f64) -> String {
    let idle: Vec<serde_json::Value> = (0u8..=2)
        .map(|pane_id| {
            serde_json::json!({
                "pane_id": pane_id,
                "cpu_10s_pct": 0.05,
                "cpu_30s_pct": 0.06,
                "ceiling_pct": 0.1,
            })
        })
        .collect();
    serde_json::json!({
        "run_id": run_id,
        "tier": tier,
        "commit": "a6aa04d",
        "timestamp_utc": "2026-12-10T01:02:03Z",
        "memory_pair": {
            "open_6s_mb": 26.0,
            "open_14s_mb": open_14s_mb,
            "close_6s_mb": 24.4,
            "close_14s_mb": 24.45,
        },
        "idle_cpu_pairs": idle,
    })
    .to_string()
}

fn paired_study(hidden: usize, visible: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    for index in 0..hidden {
        lines.push(paired_line(&format!("hidden-{index:02}"), "hidden", 26.05));
    }
    for index in 0..visible {
        lines.push(paired_line(
            &format!("visible-{index:02}"),
            "visible",
            26.05,
        ));
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

#[test]
fn judge_paired_eligible_study_exits_0() {
    let dir = temp_dir("paired-ok");
    let input = dir.join("study.jsonl");
    write_file(&input, &paired_study(17, 3));
    let output = run_cli(&[
        "judge-paired",
        "--input",
        input.to_str().expect("utf8 path"),
        "--json",
    ]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("judge-paired JSON");
    assert_eq!(value["decision"], "EligibleForProposal");
    assert_eq!(value["summary"]["total_pairs"], 20);
    assert_eq!(value["summary"]["visible_pairs"], 3);
    assert_eq!(value["summary"]["requires_user_yes_and_adr_0006"], true);
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn judge_paired_insufficient_but_valid_study_exits_1_not_64() {
    let dir = temp_dir("paired-short");
    let input = dir.join("study.jsonl");
    write_file(&input, &paired_study(16, 3));
    let output = run_cli(&[
        "judge-paired",
        "--input",
        input.to_str().expect("utf8 path"),
    ]);
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("KeepCurrent"), "{stdout}");
    assert!(stdout.contains("insufficient_pairs"), "{stdout}");
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn judge_paired_empty_file_is_insufficient_not_malformed() {
    let dir = temp_dir("paired-empty");
    let input = dir.join("study.jsonl");
    write_file(&input, "");
    let output = run_cli(&[
        "judge-paired",
        "--input",
        input.to_str().expect("utf8 path"),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("KeepCurrent"),
        "stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn judge_paired_memory_delta_over_limit_exits_1() {
    let dir = temp_dir("paired-delta");
    let mut lines: Vec<String> = (0..17)
        .map(|i| paired_line(&format!("hidden-{i:02}"), "hidden", 26.05))
        .collect();
    lines.push(paired_line("visible-00", "visible", 26.05));
    lines.push(paired_line("visible-01", "visible", 26.05));
    lines.push(paired_line("visible-02", "visible", 26.60));
    let mut text = lines.join("\n");
    text.push('\n');
    let input = dir.join("study.jsonl");
    write_file(&input, &text);
    let output = run_cli(&[
        "judge-paired",
        "--input",
        input.to_str().expect("utf8 path"),
    ]);
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("KeepCurrent"), "{stdout}");
    assert!(stdout.contains("memory_delta_exceeded"), "{stdout}");
    assert!(stdout.contains("visible-02"), "{stdout}");
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn judge_paired_malformed_input_exits_64() {
    let dir = temp_dir("paired-malformed");
    for (label, text) in [
        ("broken json", "{not json\n"),
        (
            "blank line",
            &format!("{}\n\n", paired_line("hidden-00", "hidden", 26.05)),
        ),
    ] {
        let input = dir.join("study.jsonl");
        write_file(&input, text);
        let output = run_cli(&[
            "judge-paired",
            "--input",
            input.to_str().expect("utf8 path"),
        ]);
        assert_eq!(output.status.code(), Some(64), "{label}");
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("KeepCurrent"),
            "{label}: malformed input is 64, not a KeepCurrent verdict"
        );
    }
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn judge_paired_bad_args_exit_64() {
    let output = run_cli(&["judge-paired"]);
    assert_eq!(output.status.code(), Some(64), "missing --input");
    let output = run_cli(&["judge-paired", "--input", "/nonexistent/study.jsonl"]);
    assert_eq!(output.status.code(), Some(64), "unreadable input");
    let output = run_cli(&[
        "judge-paired",
        "--input",
        "/nonexistent/study.jsonl",
        "--bogus",
    ]);
    assert_eq!(output.status.code(), Some(64), "unknown argument");
}

const RELEASE_COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const RELEASE_BIN_SHA: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const RELEASE_DMG_SHA: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const RELEASE_VERSION: &str = "v1.3.5";
const RELEASE_DMG: &str = "Glance-v1.3.5-arm64.dmg";
const RELEASE_EVIDENCE: &str = "\
open_ms=812\n\
first_frame_ms=640\n\
memory_open_mb=28.0\n\
close10_mb=24.4\n\
graphics_mb=0.0\n\
real_cursor_rounds=10\n\
required_real_cursor_rounds=10\n\
hidden_proof_run=run-123\n\
release_date=2026-12-10\n\
rune_rev=deadbeefcafe\n";

fn release_fixture(label: &str) -> (PathBuf, PathBuf) {
    let base = temp_dir(label);
    let prepared = base.join("prepared");
    let downloads = base.join("downloads");
    std::fs::create_dir_all(&downloads).expect("downloads dir");
    for step in ["prepare", "away", "check-release", "final", "package-dmg"] {
        write_file(&prepared.join(format!("{step}.passed")), "");
    }
    write_file(
        &prepared.join("certified-commit.txt"),
        &format!("{RELEASE_COMMIT}\n"),
    );
    write_file(
        &prepared.join("binary.sha256"),
        &format!("{RELEASE_BIN_SHA}\n"),
    );
    write_file(
        &prepared.join("certified-binary.sha256"),
        &format!("{RELEASE_BIN_SHA}\n"),
    );
    write_file(
        &prepared.join("dmg-embedded-binary.sha256"),
        &format!("{RELEASE_BIN_SHA}\n"),
    );
    write_file(
        &prepared.join("dmg.sha256"),
        &format!("{RELEASE_DMG_SHA}\n"),
    );
    write_file(&prepared.join("evidence.env"), RELEASE_EVIDENCE);
    write_file(&prepared.join(RELEASE_DMG), "fake dmg bytes\n");
    write_file(
        &prepared.join("tag-message.txt"),
        &format!(
            "Glance {RELEASE_VERSION}\n\nGate commit: {RELEASE_COMMIT}\nDMG SHA-256: {RELEASE_DMG_SHA}\n"
        ),
    );
    write_file(
        &prepared.join("release-notes.txt"),
        &format!("dmg_sha256={RELEASE_DMG_SHA}\nbinary_sha256={RELEASE_BIN_SHA}\n"),
    );
    (prepared, downloads)
}

fn release_args(prepared: &Path, downloads: &Path) -> Vec<String> {
    vec![
        "release-plan".to_owned(),
        "--version".to_owned(),
        RELEASE_VERSION.to_owned(),
        "--prepared-dir".to_owned(),
        prepared.to_string_lossy().into_owned(),
        "--downloads-dir".to_owned(),
        downloads.to_string_lossy().into_owned(),
        "--git-head".to_owned(),
        RELEASE_COMMIT.to_owned(),
        "--working-tree-clean".to_owned(),
    ]
}

#[test]
fn release_plan_ready_prints_the_exact_actions_and_mutates_nothing() {
    let (prepared, downloads) = release_fixture("release-ok");
    let before = dir_entries(&prepared);
    let args = release_args(&prepared, &downloads);
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run_cli(&arg_refs);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("ACTION 1 git tag -a v1.3.5"), "{stdout}");
    assert!(
        stdout.contains("ACTION 2 git push origin v1.3.5"),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "ACTION 3 cp {}",
            prepared.join(RELEASE_DMG).display()
        )),
        "{stdout}"
    );
    assert!(stdout.contains(RELEASE_DMG_SHA), "{stdout}");
    assert!(stdout.contains("DRY-RUN"), "{stdout}");
    // Pure plan printing: Downloads untouched, prepared dir untouched.
    assert_eq!(dir_entries(&downloads), Vec::<String>::new());
    assert_eq!(dir_entries(&prepared), before);
    drop(std::fs::remove_dir_all(prepared.parent().expect("base")));
}

#[test]
fn release_plan_json_shape() {
    let (prepared, downloads) = release_fixture("release-json");
    let mut args = release_args(&prepared, &downloads);
    args.push("--json".to_owned());
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run_cli(&arg_refs);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("release-plan JSON");
    assert_eq!(value["version"], "v1.3.5");
    assert_eq!(value["dmg_name"], RELEASE_DMG);
    assert_eq!(value["certified_commit"], RELEASE_COMMIT);
    assert_eq!(value["binary_sha256"], RELEASE_BIN_SHA);
    assert_eq!(value["dmg_sha256"], RELEASE_DMG_SHA);
    assert_eq!(value["hidden_proof_run"], "run-123");
    assert_eq!(value["publish_actions"].as_array().map(Vec::len), Some(4));
    assert_eq!(dir_entries(&downloads), Vec::<String>::new());
    drop(std::fs::remove_dir_all(prepared.parent().expect("base")));
}

#[test]
fn release_plan_every_refusal_exits_64_and_mutates_nothing() {
    // Each case mutates a fresh happy fixture in one way; every refusal must
    // exit 64, print no ACTION line, and leave Downloads entries unchanged.
    type ReleaseMutator = Box<dyn Fn(&Path, &Path, &mut Vec<String>)>;
    let cases: Vec<(&str, ReleaseMutator)> = vec![
        (
            "missing prior-step marker",
            Box::new(|prepared, _, _| {
                drop(std::fs::remove_file(prepared.join("away.passed")));
            }),
        ),
        (
            "binary sha mismatch",
            Box::new(|prepared, _, _| {
                write_file(
                    &prepared.join("binary.sha256"),
                    &format!("{}\n", "d".repeat(64)),
                );
            }),
        ),
        (
            "missing evidence key",
            Box::new(|prepared, _, _| {
                let kept: Vec<&str> = RELEASE_EVIDENCE
                    .lines()
                    .filter(|line| !line.starts_with("graphics_mb="))
                    .collect();
                write_file(
                    &prepared.join("evidence.env"),
                    &format!("{}\n", kept.join("\n")),
                );
            }),
        ),
        (
            "unknown evidence key",
            Box::new(|prepared, _, _| {
                write_file(
                    &prepared.join("evidence.env"),
                    &format!("{RELEASE_EVIDENCE}surprise_metric=1\n"),
                );
            }),
        ),
        (
            "missing packaged dmg",
            Box::new(|prepared, _, _| {
                drop(std::fs::remove_file(prepared.join(RELEASE_DMG)));
            }),
        ),
        (
            "downloads collision",
            Box::new(|_, downloads, _| {
                write_file(&downloads.join(RELEASE_DMG), "user file\n");
            }),
        ),
        (
            "git head mismatch via flag",
            Box::new(|_, _, args| {
                let at = args
                    .iter()
                    .position(|a| a == "--git-head")
                    .expect("git-head");
                args[at + 1] = "b".repeat(40);
            }),
        ),
        (
            "clean tree not asserted",
            Box::new(|_, _, args| {
                args.retain(|a| a != "--working-tree-clean");
            }),
        ),
        (
            "invalid version",
            Box::new(|_, _, args| {
                let at = args.iter().position(|a| a == "--version").expect("version");
                args[at + 1] = "v1.3".to_owned();
            }),
        ),
    ];
    for (index, (label, mutate)) in cases.iter().enumerate() {
        let (prepared, downloads) = release_fixture(&format!("release-refuse-{index}"));
        let mut args = release_args(&prepared, &downloads);
        mutate(&prepared, &downloads, &mut args);
        let downloads_before = dir_entries(&downloads);
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = run_cli(&arg_refs);
        assert_eq!(
            output.status.code(),
            Some(64),
            "{label}: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("ACTION"),
            "{label}: a refusal must print no actions"
        );
        assert_eq!(dir_entries(&downloads), downloads_before, "{label}");
        drop(std::fs::remove_dir_all(prepared.parent().expect("base")));
    }
}

#[test]
fn release_plan_missing_args_and_dirs_exit_64() {
    let (prepared, downloads) = release_fixture("release-args");
    let output = run_cli(&["release-plan"]);
    assert_eq!(output.status.code(), Some(64), "no args");
    let output = run_cli(&[
        "release-plan",
        "--version",
        RELEASE_VERSION,
        "--prepared-dir",
        prepared.to_str().expect("utf8 prepared"),
    ]);
    assert_eq!(output.status.code(), Some(64), "missing --downloads-dir");
    // A nonexistent downloads dir is refused, never created: release-plan
    // must not mutate Downloads.
    let missing_downloads = downloads.parent().expect("base").join("no-downloads");
    let args = release_args(&prepared, &missing_downloads);
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run_cli(&arg_refs);
    assert_eq!(output.status.code(), Some(64), "missing downloads dir");
    assert!(
        !missing_downloads.exists(),
        "release-plan created a downloads dir"
    );
    // A nonexistent prepared dir is refused.
    let missing_prepared = prepared.parent().expect("base").join("no-prepared");
    let args2 = release_args(&missing_prepared, &downloads);
    let arg_refs2: Vec<&str> = args2.iter().map(String::as_str).collect();
    let output = run_cli(&arg_refs2);
    assert_eq!(output.status.code(), Some(64), "missing prepared dir");
    assert_eq!(dir_entries(&downloads), Vec::<String>::new());
    drop(std::fs::remove_dir_all(prepared.parent().expect("base")));
}
