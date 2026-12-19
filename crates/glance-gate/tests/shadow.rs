//! Shadow Phase 2 Section (c): Mode::Shadow ceilings, refusals, runner and CLI.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use glance_gate::shadow::{
    FORBIDDEN_SHADOW_ENV, REQUIRED_SHADOW_BUNDLE_ID, SHADOW_MIN_WINDOW_LEVEL, SHADOW_WINDOW_LEVEL,
    ShadowConfig, ShadowError, ShadowExit, ShadowLaunch, ShadowProcessOps, ShadowRunObservation,
    ShadowRunner, preflight_failure_report, validate_shadow_preflight_with_env,
};
use serde_json::Value;

static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let base = if Path::new("/tmp/opencode").is_dir() {
            PathBuf::from("/tmp/opencode")
        } else {
            std::env::temp_dir()
        };
        let id = NEXT_TEMP.fetch_add(1, Ordering::SeqCst);
        let path = base.join(format!(
            "glance-gate-shadow-{label}-{}-{id}",
            std::process::id()
        ));
        drop(fs::remove_dir_all(&path));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.path));
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn release_toml_text() -> String {
    fs::read_to_string(repo_root().join("release.toml")).expect("read release.toml")
}

fn write_release(root: &Path, text: &str) {
    fs::write(root.join("release.toml"), text).expect("write release.toml");
}

fn with_release(root: &Path) {
    write_release(root, &release_toml_text());
}

fn write_bundle(app: &Path, bundle_id: &str, quick: bool) -> PathBuf {
    let macos = app.join("Contents/MacOS");
    fs::create_dir_all(&macos).expect("create MacOS dir");
    fs::create_dir_all(app.join("Contents/Resources")).expect("create Resources dir");
    fs::write(
        app.join("Contents/Info.plist"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <plist version=\"1.0\"><dict>\n\
             <key>CFBundleIdentifier</key>\n\
             <string>{bundle_id}</string>\n\
             </dict></plist>\n"
        ),
    )
    .expect("write Info.plist");
    if quick {
        fs::write(app.join("Contents/Resources/GlanceBuildKind"), "quick\n")
            .expect("write quick marker");
    }
    let harness = macos.join("glance-harness");
    fs::write(&harness, b"#!/bin/sh\nexit 0\n").expect("write harness");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&harness).expect("stat harness").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&harness, permissions).expect("chmod harness");
    }
    harness
}

fn dev_app(root: &Path) -> PathBuf {
    let app = root.join("dist/Glance Dev.app");
    write_bundle(&app, REQUIRED_SHADOW_BUNDLE_ID, false);
    app
}

fn clean_env() -> BTreeMap<String, String> {
    BTreeMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())])
}

fn config(root: &Path, app: &Path, out: &Path) -> ShadowConfig {
    let mut config = ShadowConfig::new(root, app, out);
    config.run_id = "shadow-test-run".to_owned();
    config.base_env = Some(clean_env());
    config
}

fn passing_gate_output() -> String {
    [
        "GATE memory_open_mb=31.00 memory_open_resident_mb=45.00 open_graphics_mb=0.00",
        "GATE close10_mb=28.00 graphics_mb=0.00",
        "GATE graphics_mb=0.00",
        "GATE accepted=target2_media_first_switch visible_ms=16 commit_ms=9 dropped_frames=0 ceilings=17/1",
        "GATE preview_ca_commit result=true visible_ms=17 gaps=1 max_gap_ms=20 ceiling_ms=18 ceiling_gaps=3",
        "GATE switch tab=calendar visible_ms=8 dropped_frames=0 commit_ms=8",
        "GATE window level=-2147483624 key=false main=false frontmost=com.apple.finder",
        "GATE panel width=1800 height=1169 hz=120 safe_area_top=38 aux_left=790 aux_right=790 visible_height=1130",
    ]
    .join("\n")
}

fn passing_observation() -> ShadowRunObservation {
    ShadowRunObservation {
        pid: 4242,
        exit: ShadowExit {
            code: Some(0),
            signal: None,
            lingering: false,
        },
        gate_output: passing_gate_output(),
        heartbeat_age_secs: Some(0.5),
        loaded_images: vec![
            "/usr/lib/libSystem.B.dylib".to_owned(),
            "/System/Library/Frameworks/AppKit.framework/AppKit".to_owned(),
        ],
    }
}

struct FakeOps {
    observation: Result<ShadowRunObservation, ShadowError>,
    launch: Option<ShadowLaunch>,
}

impl FakeOps {
    fn ok(observation: ShadowRunObservation) -> Self {
        Self {
            observation: Ok(observation),
            launch: None,
        }
    }
}

impl ShadowProcessOps for FakeOps {
    fn run_shadow(&mut self, launch: &ShadowLaunch) -> Result<ShadowRunObservation, ShadowError> {
        self.launch = Some(launch.clone());
        self.observation.clone()
    }
}

fn write_shared_output(
    root: &Path,
    app: &Path,
    obs: ShadowRunObservation,
) -> (ShadowRunner, TempDir, FakeOps) {
    let out = TempDir::new("out");
    let runner = ShadowRunner::new(config(root, app, out.path())).expect("shadow runner");
    (runner, out, FakeOps::ok(obs))
}

#[test]
fn dynamic_release_ceilings_honor_updated_preview_and_fail_closed_on_missing_key() {
    let temp = TempDir::new("dynamic-release");
    let root = temp.path();
    with_release(root);
    let app = dev_app(root);

    let baseline = glance_gate::shadow::ShadowCeilings::load(&root.join("release.toml"))
        .expect("baseline ceilings");
    let raised_ms = baseline.latency.preview_ms as u64 + 10;
    let measured_ms = baseline.latency.preview_ms as u64 + 5;
    let original = release_toml_text();
    let mut raised = String::new();
    let mut replaced = false;
    for line in original.lines() {
        if line.trim_start().starts_with("preview_ms") {
            raised.push_str(&format!("preview_ms = {raised_ms}\n"));
            replaced = true;
        } else {
            raised.push_str(line);
            raised.push('\n');
        }
    }
    assert!(replaced, "release.toml must carry preview_ms");
    write_release(root, &raised);

    let mut obs = passing_observation();
    obs.gate_output = obs.gate_output.replace(
        "visible_ms=17 gaps=1",
        &format!("visible_ms={measured_ms} gaps=1"),
    );
    assert!(
        obs.gate_output
            .contains(&format!("visible_ms={measured_ms}"))
    );
    let (runner, out, mut ops) = write_shared_output(root, &app, obs);
    let report = runner.run(&mut ops);
    assert_eq!(report.exit_code, 0, "reason: {}", report.verdict.reason);
    assert_eq!(report.verdict.overall, "pass");
    let preview_check = report
        .verdict
        .checks
        .iter()
        .find(|check| check.id == "latency.preview_ms")
        .expect("preview check");
    assert!(preview_check.ok, "detail: {}", preview_check.detail);
    assert!(
        preview_check
            .detail
            .contains(&format!("ceiling={raised_ms}"))
    );
    let saved: Value = serde_json::from_slice(
        &fs::read(out.path().join("shadow-verdict.json")).expect("read verdict"),
    )
    .expect("verdict JSON");
    assert_eq!(saved["overall"], "pass");

    // Removing a required key must fail closed by full key name, with no default.
    let missing = raised
        .lines()
        .filter(|line| !line.trim_start().starts_with("preview_ms"))
        .collect::<Vec<_>>()
        .join("\n");
    write_release(root, &missing);
    let error = glance_gate::shadow::ShadowCeilings::load(&root.join("release.toml"))
        .expect_err("missing key must fail closed");
    assert!(
        error.message().contains("settings.latency.preview_ms"),
        "error: {error}"
    );

    let malformed = raised.replace(
        &format!("preview_ms = {raised_ms}"),
        "preview_ms = \"soon\"",
    );
    write_release(root, &malformed);
    let error = glance_gate::shadow::ShadowCeilings::load(&root.join("release.toml"))
        .expect_err("unparseable key must fail closed");
    assert!(
        error.message().contains("settings.latency.preview_ms"),
        "error: {error}"
    );
}

#[test]
fn preflight_refuses_applications_paths_quick_bundles_production_ids_and_forbidden_env() {
    let temp = TempDir::new("preflight");
    let root = temp.path();

    let error =
        validate_shadow_preflight_with_env(Path::new("/Applications/Glance.app"), &clean_env())
            .expect_err("/Applications refusal");
    assert!(error.message().contains("/Applications"), "error: {error}");

    let quick = root.join("GlanceQuick.app");
    write_bundle(&quick, REQUIRED_SHADOW_BUNDLE_ID, true);
    let error =
        validate_shadow_preflight_with_env(&quick, &clean_env()).expect_err("quick bundle refusal");
    assert!(
        error.message().contains("preflight.app.not-quick"),
        "error: {error}"
    );

    let production = root.join("Prod Glance.app");
    write_bundle(&production, "com.heyimteee.glance", false);
    let error = validate_shadow_preflight_with_env(&production, &clean_env())
        .expect_err("production bundle id refusal");
    assert!(
        error.message().contains(REQUIRED_SHADOW_BUNDLE_ID),
        "error: {error}"
    );

    let dev = dev_app(root);
    let valid = validate_shadow_preflight_with_env(&dev, &clean_env()).expect("dev bundle passes");
    assert_eq!(valid.bundle_id, REQUIRED_SHADOW_BUNDLE_ID);

    for name in FORBIDDEN_SHADOW_ENV {
        let mut env = clean_env();
        env.insert(name.to_owned(), "1".to_owned());
        let error = validate_shadow_preflight_with_env(&dev, &env)
            .expect_err("forbidden env must fail closed");
        assert!(
            error.message().contains(name),
            "forbidden env {name} missing from error: {error}"
        );
    }
}

#[test]
fn injected_dylibs_in_loaded_images_fail_closed_with_exit_two() {
    let temp = TempDir::new("injection");
    let root = temp.path();
    with_release(root);
    let app = dev_app(root);

    for injected in ["libvsession.dylib", "vpointer.dylib"] {
        let mut obs = passing_observation();
        obs.loaded_images
            .push(format!("/repo/tools/vsession/build/{injected}"));
        let (runner, _out, mut ops) = write_shared_output(root, &app, obs);
        let report = runner.run(&mut ops);
        assert_eq!(report.exit_code, 2, "injected {injected}");
        assert_eq!(report.verdict.overall, "fail");
        let check = report
            .verdict
            .checks
            .iter()
            .find(|check| check.id == "images.no_injection")
            .expect("images check");
        assert!(!check.ok);
        assert!(check.detail.contains(injected), "detail: {}", check.detail);
    }
}

#[test]
fn missing_and_stale_heartbeats_fail_closed_with_exit_two() {
    let temp = TempDir::new("heartbeat");
    let root = temp.path();
    with_release(root);
    let app = dev_app(root);

    for age in [None, Some(15.5), Some(60.0)] {
        let mut obs = passing_observation();
        obs.heartbeat_age_secs = age;
        let (runner, _out, mut ops) = write_shared_output(root, &app, obs);
        let report = runner.run(&mut ops);
        assert_eq!(report.exit_code, 2, "heartbeat age {age:?}");
        assert_eq!(report.verdict.overall, "fail");
        let check = report
            .verdict
            .checks
            .iter()
            .find(|check| check.id == "heartbeat.fresh")
            .expect("heartbeat check");
        assert!(!check.ok, "age {age:?}");
    }
}

#[test]
fn passing_fake_ops_run_writes_schema_v1_verdict_and_prints_gate_lines() {
    let temp = TempDir::new("passing");
    let root = temp.path();
    with_release(root);
    let app = dev_app(root);

    let mut obs = passing_observation();
    // Exercise child-env stripping of non-forbidden virtual-session/DYLD variables too.
    let mut cfg = config(root, &app, &temp.path().join("out"));
    cfg.badge = "hidden, not isolated".to_owned();
    cfg.heartbeat_path = Some(temp.path().join("heartbeat-custom"));
    cfg.base_env = Some(BTreeMap::from([
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ("VSESSION_RANDOM".to_owned(), "1".to_owned()),
        ("DYLD_LIBRARY_PATH".to_owned(), "/evil".to_owned()),
        ("STAGE_SHADOW_BADGE".to_owned(), "stale".to_owned()),
    ]));
    obs.pid = 4242;
    let runner = ShadowRunner::new(cfg).expect("runner");
    let mut ops = FakeOps::ok(obs);
    let report = runner.run(&mut ops);
    assert_eq!(report.exit_code, 0, "reason: {}", report.verdict.reason);
    assert_eq!(report.verdict.overall, "pass");

    let launch = ops.launch.as_ref().expect("launch recorded");
    assert_eq!(launch.program, app.join("Contents/MacOS/glance-harness"));
    assert_eq!(launch.args[0], "--glance-harness=gate-settings");
    assert_eq!(launch.args[1], "--gate-out");
    let gate_out = temp.path().join("out/gate-settings.log");
    assert_eq!(launch.args[2], gate_out.to_string_lossy());
    assert_eq!(launch.args[3], format!("--gate-out={}", gate_out.display()));
    assert_eq!(
        launch.env.get("STAGE_SHADOW").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        launch.env.get("STAGE_SHADOW_RUN_ID").map(String::as_str),
        Some("shadow-test-run")
    );
    assert_eq!(
        launch.env.get("STAGE_SHADOW_HEARTBEAT").map(String::as_str),
        Some(
            temp.path()
                .join("heartbeat-custom")
                .to_string_lossy()
                .as_ref()
        )
    );
    assert_eq!(
        launch.env.get("STAGE_SHADOW_BADGE").map(String::as_str),
        Some("hidden, not isolated")
    );
    assert!(!launch.env.contains_key("STAGE_SHADOW_BAND_TOP"));
    assert!(!launch.env.contains_key("VSESSION_RANDOM"));
    assert!(!launch.env.contains_key("DYLD_LIBRARY_PATH"));
    for name in FORBIDDEN_SHADOW_ENV {
        assert!(!launch.env.contains_key(name), "forbidden {name} leaked");
    }
    for name in launch.env.keys() {
        assert!(
            name == "PATH"
                || name == "STAGE_SHADOW"
                || name == "STAGE_SHADOW_RUN_ID"
                || name == "STAGE_SHADOW_HEARTBEAT"
                || name == "STAGE_SHADOW_BADGE"
                || name == "STAGE_SHADOW_BAND_TOP",
            "unexpected child env {name}"
        );
    }

    let path = temp.path().join("out/shadow-verdict.json");
    let saved: Value =
        serde_json::from_slice(&fs::read(&path).expect("read shadow-verdict.json")).expect("JSON");
    assert_eq!(saved["schema_version"], 1);
    assert_eq!(saved["overall"], "pass");
    assert!(
        saved["checks"]
            .as_array()
            .is_some_and(|checks| !checks.is_empty())
    );
    assert_eq!(saved["app"]["bundle_id"], REQUIRED_SHADOW_BUNDLE_ID);
    assert_eq!(saved["app"]["pid"], 4242);
    assert!(
        saved["app"]["sha256"]
            .as_str()
            .is_some_and(|digest| digest.starts_with("blake3:"))
    );
    assert_eq!(saved["measurements"]["preview_ms"], 17.0);
    let expected = glance_gate::shadow::ShadowCeilings::load(&root.join("release.toml"))
        .expect("expected ceilings");
    assert_eq!(
        saved["ceilings"]["latency"]["preview_ms"],
        expected.latency.preview_ms
    );
    assert_eq!(saved["panel"]["width"], 1800);
    assert_eq!(saved["panel"]["visible_height"], 1130);
    assert!(saved["reason"].is_string());

    assert!(
        report
            .gate_lines
            .iter()
            .any(|line| line == "GATE SHADOW PASS")
    );
    assert!(
        report
            .gate_lines
            .iter()
            .any(|line| line.starts_with("GATE memory_open_mb="))
    );
    assert!(
        report
            .gate_lines
            .iter()
            .any(|line| line.starts_with("GATE panel width=1800"))
    );
}

#[test]
fn nonzero_or_lingering_harness_exit_fails_closed_with_exit_two() {
    let temp = TempDir::new("exit");
    let root = temp.path();
    with_release(root);
    let app = dev_app(root);

    let mut nonzero = passing_observation();
    nonzero.exit = ShadowExit {
        code: Some(1),
        signal: None,
        lingering: false,
    };
    let (runner, _out, mut ops) = write_shared_output(root, &app, nonzero);
    let report = runner.run(&mut ops);
    assert_eq!(report.exit_code, 2);
    let check = report
        .verdict
        .checks
        .iter()
        .find(|check| check.id == "process.clean_exit")
        .expect("process clean exit check");
    assert!(!check.ok);

    let mut lingering = passing_observation();
    lingering.exit = ShadowExit {
        code: Some(0),
        signal: None,
        lingering: true,
    };
    let (runner, _out, mut ops) = write_shared_output(root, &app, lingering);
    let report = runner.run(&mut ops);
    assert_eq!(report.exit_code, 2);
    assert_eq!(report.verdict.overall, "fail");
}

#[test]
fn failing_measurement_writes_fail_verdict_and_exits_one() {
    let temp = TempDir::new("measured-fail");
    let root = temp.path();
    with_release(root);
    let app = dev_app(root);

    let mut obs = passing_observation();
    obs.gate_output = obs
        .gate_output
        .replace("memory_open_mb=31.00", "memory_open_mb=44.14");
    let (runner, out, mut ops) = write_shared_output(root, &app, obs);
    let report = runner.run(&mut ops);
    assert_eq!(report.exit_code, 1, "reason: {}", report.verdict.reason);
    assert_eq!(report.verdict.overall, "fail");
    let check = report
        .verdict
        .checks
        .iter()
        .find(|check| check.id == "memory.open_mb")
        .expect("memory open check");
    assert!(!check.ok);
    assert!(check.detail.contains("44.14"));
    let saved: Value = serde_json::from_slice(
        &fs::read(out.path().join("shadow-verdict.json")).expect("read verdict"),
    )
    .expect("verdict JSON");
    assert_eq!(saved["schema_version"], 1);
    assert_eq!(saved["overall"], "fail");
    assert!(
        saved["reason"]
            .as_str()
            .is_some_and(|r| r.contains("memory.open_mb"))
    );
    assert_eq!(
        report.gate_lines.last().map(String::as_str),
        Some("GATE SHADOW FAIL")
    );
}

#[test]
fn cli_plan_mode_shadow_needs_no_away_approval_and_prints_the_stage() {
    let root = repo_root();
    let output = Command::new(env!("CARGO_BIN_EXE_glance-gate"))
        .args(["plan", "--mode", "shadow", "--root"])
        .arg(&root)
        .env_remove("VSESSION_FIXED")
        .env_remove("GLANCE_STAGE")
        .env_remove("GLANCE_SIMULATED_NOTCH")
        .env_remove("DYLD_INSERT_LIBRARIES")
        .env_remove("VSESSION_INJECT")
        .env_remove("GLANCE_HIDDEN_APP")
        .env_remove("GLANCE_VINJECT")
        .output()
        .expect("run glance-gate plan --mode shadow");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("mode=shadow"), "stdout: {stdout}");
    assert!(stdout.contains("shadow.harness"), "stdout: {stdout}");
    assert!(stdout.contains("stages=1"), "stdout: {stdout}");

    let json_output = Command::new(env!("CARGO_BIN_EXE_glance-gate"))
        .args(["plan", "--mode", "shadow", "--json", "--root"])
        .arg(&root)
        .env_remove("VSESSION_FIXED")
        .output()
        .expect("run glance-gate plan --mode shadow --json");
    assert!(
        json_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&json_output.stderr)
    );
    let plan: Value = serde_json::from_slice(&json_output.stdout).expect("plan JSON");
    assert_eq!(plan["mode"], "shadow");
    assert_eq!(plan["stages"].as_array().map(Vec::len), Some(1));
    assert_eq!(plan["stages"][0]["stage"]["id"], "shadow.harness");
    assert_eq!(
        plan["host"]["app"]["fixed"].as_str(),
        Some(root.join("dist/Glance Dev.app").to_string_lossy().as_ref())
    );
}

#[test]
fn cli_run_mode_shadow_on_linux_fails_closed_with_exit_two_not_75() {
    let temp = TempDir::new("cli-run");
    let root = temp.path();
    with_release(root);
    let app = dev_app(root);
    let out = root.join("out");
    let output = Command::new(env!("CARGO_BIN_EXE_glance-gate"))
        .args(["run", "--mode", "shadow", "--root"])
        .arg(root)
        .arg("--app")
        .arg(&app)
        .arg("--out")
        .arg(&out)
        .env_remove("GLANCE_STAGE")
        .env_remove("GLANCE_SIMULATED_NOTCH")
        .env_remove("DYLD_INSERT_LIBRARIES")
        .env_remove("VSESSION_INJECT")
        .env_remove("GLANCE_HIDDEN_APP")
        .env_remove("GLANCE_VINJECT")
        .output()
        .expect("run glance-gate run --mode shadow");
    assert_eq!(
        output.status.code(),
        Some(2),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("GATE SHADOW FAIL"), "stdout: {stdout}");
    let saved: Value = serde_json::from_slice(
        &fs::read(out.join("shadow-verdict.json")).expect("verdict written"),
    )
    .expect("verdict JSON");
    assert_eq!(saved["schema_version"], 1);
    assert_eq!(saved["overall"], "fail");
    assert_eq!(saved["app"]["bundle_id"], REQUIRED_SHADOW_BUNDLE_ID);

    // A non-Linux/real-panel failure is documented, never EXIT_ENVIRONMENT (75).
    assert_ne!(output.status.code(), Some(75));
}

#[test]
fn preflight_failure_report_writes_fail_verdict_and_exit_two() {
    let temp = TempDir::new("preflight-report");
    let out = temp.path().join("out");
    let app = Path::new("/Applications/Glance.app");
    let report = preflight_failure_report(&out, app, "refused /Applications path");
    assert_eq!(report.exit_code, 2);
    assert_eq!(report.verdict.overall, "fail");
    let saved: Value =
        serde_json::from_slice(&fs::read(out.join("shadow-verdict.json")).expect("read verdict"))
            .expect("verdict JSON");
    assert_eq!(saved["schema_version"], 1);
    assert_eq!(saved["overall"], "fail");
    assert_eq!(saved["app"]["path"], "/Applications/Glance.app");
}

fn observation_with_window_level(level: i64) -> ShadowRunObservation {
    let mut obs = passing_observation();
    obs.gate_output = obs.gate_output.replace(
        "GATE window level=-2147483624",
        &format!("GATE window level={level}"),
    );
    assert!(
        obs.gate_output
            .contains(&format!("GATE window level={level}"))
    );
    obs
}

fn run_shadow_at_window_level(
    level: i64,
    band_top: Option<&str>,
) -> glance_gate::shadow::ShadowReport {
    let temp = TempDir::new("window-level");
    let root = temp.path();
    with_release(root);
    let app = dev_app(root);
    let mut cfg = config(root, &app, &temp.path().join("out"));
    cfg.band_top = band_top.map(str::to_owned);
    let runner = ShadowRunner::new(cfg).expect("shadow runner");
    let mut ops = FakeOps::ok(observation_with_window_level(level));
    runner.run(&mut ops)
}

#[test]
fn window_level_interval_honors_band_top_and_rejects_outside_values() {
    assert_eq!(SHADOW_MIN_WINDOW_LEVEL, -2_147_483_643);
    assert_eq!(SHADOW_WINDOW_LEVEL, -2_147_483_624);
    let minimum_plus_15 = -2_147_483_628;
    let desktop_minus_1 = -2_147_483_624;
    let wallpaper = -2_147_483_623;
    let below_minimum = -2_147_483_644;

    let without = run_shadow_at_window_level(minimum_plus_15, None);
    assert_eq!(without.exit_code, 0, "reason: {}", without.verdict.reason);
    let with = run_shadow_at_window_level(minimum_plus_15, Some("-2147483628"));
    assert_eq!(with.exit_code, 0, "reason: {}", with.verdict.reason);

    let desktop_without = run_shadow_at_window_level(desktop_minus_1, None);
    assert_eq!(
        desktop_without.exit_code, 0,
        "reason: {}",
        desktop_without.verdict.reason
    );
    let desktop_with = run_shadow_at_window_level(desktop_minus_1, Some("-2147483628"));
    assert_eq!(
        desktop_with.exit_code, 1,
        "band top must refuse desktop level"
    );
    let check = desktop_with
        .verdict
        .checks
        .iter()
        .find(|check| check.id == "window.level")
        .expect("window level check");
    assert!(!check.ok);
    assert!(
        check.detail.contains("allowed=-2147483643..=-2147483628"),
        "detail: {}",
        check.detail
    );

    for level in [wallpaper, below_minimum] {
        let report = run_shadow_at_window_level(level, None);
        assert_eq!(report.exit_code, 1, "level {level}");
        let check = report
            .verdict
            .checks
            .iter()
            .find(|check| check.id == "window.level")
            .expect("window level check");
        assert!(!check.ok, "level {level} must fail");
    }
}

#[test]
fn malformed_band_top_fails_preflight_closed_with_exit_two() {
    let temp = TempDir::new("band-top-malformed");
    let root = temp.path();
    with_release(root);
    let app = dev_app(root);

    for bad in ["not-an-integer", "12.5", "-2147483644"] {
        let mut cfg = config(root, &app, &temp.path().join("out"));
        cfg.band_top = Some(bad.to_owned());
        let error = ShadowRunner::new(cfg)
            .err()
            .expect("malformed band top must fail closed");
        assert!(
            error.message().contains("STAGE_SHADOW_BAND_TOP"),
            "error: {error}"
        );
    }

    let out = root.join("cli-out");
    let output = Command::new(env!("CARGO_BIN_EXE_glance-gate"))
        .args(["run", "--mode", "shadow", "--root"])
        .arg(root)
        .arg("--app")
        .arg(&app)
        .arg("--out")
        .arg(&out)
        .env_remove("GLANCE_STAGE")
        .env_remove("GLANCE_SIMULATED_NOTCH")
        .env_remove("DYLD_INSERT_LIBRARIES")
        .env_remove("VSESSION_INJECT")
        .env_remove("GLANCE_HIDDEN_APP")
        .env_remove("GLANCE_VINJECT")
        .env("STAGE_SHADOW_BAND_TOP", "not-an-integer")
        .output()
        .expect("run glance-gate run --mode shadow");
    assert_eq!(
        output.status.code(),
        Some(2),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let saved: Value =
        serde_json::from_slice(&fs::read(out.join("shadow-verdict.json")).expect("verdict"))
            .expect("verdict JSON");
    assert_eq!(saved["overall"], "fail");
    assert!(
        saved["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("STAGE_SHADOW_BAND_TOP"))
    );
}

// Ensure the constant used in the passing fixture stays aligned with the parser.
#[test]
fn window_level_constant_matches_desktop_minus_one() {
    assert_eq!(SHADOW_WINDOW_LEVEL, -2_147_483_624);
}
