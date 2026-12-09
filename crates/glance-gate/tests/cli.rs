use std::path::PathBuf;
use std::process::Command;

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
        .args(["dry-run", "--lanes", "4", "--session-slots", "4", "--root"])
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
        stdout.contains("schedule (lanes=4, session slots=4):"),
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
fn a_lane_count_outside_one_to_four_is_refused() {
    for (flag, value, message) in [
        ("--lanes", "5", "lanes must be 1 to 4"),
        ("--session-slots", "0", "session slots must be 1 to 4"),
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
