//! Shadow Phase 2 section (b): portable `STAGE_SHADOW=1` contract tests.
//!
//! Direct API tests exercise `glance_harness::shadow` (env fail-closed validation, below-wallpaper
//! level resolution, atomic heartbeat). Binary tests invoke the compiled `glance-harness` and
//! assert the invalid-environment refusal is immediate and bounded.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use glance_harness::shadow::{
    ShadowConfig, ShadowConfigError, ShadowEvidence, ShadowHeartbeat, resolve_shadow_window_level,
};
use serde_json::Value;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_root(label: &str) -> PathBuf {
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "glance-shadow-{label}-{}-{sequence}",
        std::process::id()
    ))
}

fn env_lookup<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |key| {
        pairs
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| (*value).to_owned())
    }
}

fn binary() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_glance-harness"));
    cmd.env_clear();
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd
}

fn wait_with_timeout(mut child: Child, timeout: Duration) -> (ExitStatus, String, String) {
    let started = Instant::now();
    let status = loop {
        match child.try_wait().expect("try_wait child") {
            Some(status) => break status,
            None if started.elapsed() >= timeout => {
                if child.kill().is_err() {
                    // The child may have exited between try_wait and kill.
                }
                if child.wait().is_err() {
                    // Nothing further to reap; report the timeout below.
                }
                panic!("glance-harness did not exit within {timeout:?}");
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut out) = child.stdout.take()
        && out.read_to_string(&mut stdout).is_err()
    {
        // A read error leaves stdout partial; the caller's assertions report it.
    }
    if let Some(mut err) = child.stderr.take()
        && err.read_to_string(&mut stderr).is_err()
    {
        // A read error leaves stderr partial; the caller's assertions report it.
    }
    (status, stdout, stderr)
}

fn read_heartbeat(path: &Path) -> u64 {
    let content = std::fs::read_to_string(path).expect("read heartbeat");
    content
        .trim()
        .parse::<u64>()
        .unwrap_or_else(|err| panic!("heartbeat {content:?} is not epoch seconds: {err}"))
}

fn epoch_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

#[test]
fn stage_shadow_activates_only_for_exact_value_and_requires_heartbeat() {
    assert_eq!(
        ShadowConfig::from_lookup(env_lookup(&[])).expect("unset is not an error"),
        None
    );
    assert_eq!(
        ShadowConfig::from_lookup(env_lookup(&[("STAGE_SHADOW", "0")])).expect("0 is not shadow"),
        None
    );
    assert_eq!(
        ShadowConfig::from_lookup(env_lookup(&[("STAGE_SHADOW", "true")]))
            .expect("non-1 is not shadow"),
        None
    );
    assert_eq!(
        ShadowConfig::from_lookup(env_lookup(&[("STAGE_SHADOW", "1")])),
        Err(ShadowConfigError::MissingHeartbeat)
    );
    assert_eq!(
        ShadowConfig::from_lookup(env_lookup(&[
            ("STAGE_SHADOW", "1"),
            ("STAGE_SHADOW_HEARTBEAT", ""),
        ])),
        Err(ShadowConfigError::MissingHeartbeat)
    );
    assert_eq!(
        ShadowConfig::from_lookup(env_lookup(&[
            ("STAGE_SHADOW", "1"),
            ("STAGE_SHADOW_HEARTBEAT", "   "),
        ])),
        Err(ShadowConfigError::MissingHeartbeat)
    );

    let config = ShadowConfig::from_lookup(env_lookup(&[
        ("STAGE_SHADOW", "1"),
        ("STAGE_SHADOW_HEARTBEAT", "/tmp/glance-shadow/hb"),
        ("STAGE_SHADOW_RUN_ID", "run-42"),
        ("STAGE_SHADOW_BADGE", "hidden, not isolated"),
        ("STAGE_SHADOW_BAND_TOP", "-2147483628"),
    ]))
    .expect("valid shadow env")
    .expect("shadow active");
    assert_eq!(config.run_id.as_deref(), Some("run-42"));
    assert_eq!(config.badge.as_deref(), Some("hidden, not isolated"));
    assert_eq!(
        config.heartbeat_path,
        PathBuf::from("/tmp/glance-shadow/hb")
    );
    assert_eq!(config.band_top_override, Some(-2147483628));

    let minimal = ShadowConfig::from_lookup(env_lookup(&[
        ("STAGE_SHADOW", "1"),
        ("STAGE_SHADOW_HEARTBEAT", "/tmp/hb"),
        ("STAGE_SHADOW_BAND_TOP", "  "),
    ]))
    .expect("valid minimal shadow env")
    .expect("shadow active");
    assert_eq!(minimal.run_id, None);
    assert_eq!(minimal.badge, None);
    assert_eq!(minimal.band_top_override, None);
}

#[test]
fn stage_shadow_fails_closed_on_conflicting_simulated_and_injected_env() {
    let base = [("STAGE_SHADOW", "1"), ("STAGE_SHADOW_HEARTBEAT", "/tmp/hb")];

    let with = |extra: (&'static str, &'static str)| -> Vec<(&'static str, &'static str)> {
        let mut pairs = base.to_vec();
        pairs.push(extra);
        pairs
    };

    assert_eq!(
        ShadowConfig::from_lookup(env_lookup(&with(("GLANCE_STAGE", "1")))),
        Err(ShadowConfigError::ConflictingStageEnv)
    );
    assert_eq!(
        ShadowConfig::from_lookup(env_lookup(&with(("GLANCE_STAGE", "yes")))),
        Err(ShadowConfigError::ConflictingStageEnv)
    );
    assert_eq!(
        ShadowConfig::from_lookup(env_lookup(&with(("GLANCE_SIMULATED_NOTCH", "1")))),
        Err(ShadowConfigError::SimulatedNotchForbidden)
    );
    assert_eq!(
        ShadowConfig::from_lookup(env_lookup(&with((
            "DYLD_INSERT_LIBRARIES",
            "/tmp/libvsession.dylib"
        )))),
        Err(ShadowConfigError::VsessionInjectionForbidden)
    );
    assert_eq!(
        ShadowConfig::from_lookup(env_lookup(&with((
            "DYLD_INSERT_LIBRARIES",
            "/tmp/LibVSession.DYLIB"
        )))),
        Err(ShadowConfigError::VsessionInjectionForbidden)
    );
    assert_eq!(
        ShadowConfig::from_lookup(env_lookup(&with(("VSESSION_INJECT", "1")))),
        Err(ShadowConfigError::VsessionInjectionForbidden)
    );
    assert_eq!(
        ShadowConfig::from_lookup(env_lookup(&with(("GLANCE_HIDDEN_APP", "1")))),
        Err(ShadowConfigError::VsessionInjectionForbidden)
    );
    assert_eq!(
        ShadowConfig::from_lookup(env_lookup(&with(("STAGE_SHADOW_BAND_TOP", "not-a-level")))),
        Err(ShadowConfigError::InvalidBandTop)
    );

    // Unrelated DYLD entries are allowed; only vsession injection is refused.
    let allowed = ShadowConfig::from_lookup(env_lookup(&with((
        "DYLD_INSERT_LIBRARIES",
        "/tmp/libother.dylib",
    ))))
    .expect("unrelated DYLD entry is allowed");
    assert!(allowed.is_some());
    assert_eq!(
        ShadowConfig::from_lookup(env_lookup(&with(("GLANCE_SIMULATED_NOTCH", ""))))
            .expect("empty simulated notch is unset"),
        Some(ShadowConfig {
            run_id: None,
            heartbeat_path: PathBuf::from("/tmp/hb"),
            badge: None,
            band_top_override: None,
        })
    );
}

#[test]
fn shadow_window_level_defaults_below_wallpaper_and_clamps_overrides() {
    // Standard macOS CGWindowLevelForKey values: kCGMinimumWindowLevel = INT32_MIN + 5,
    // kCGDesktopWindowLevel = minimum + 20.
    let minimum = -2_147_483_643_i32;
    let desktop = -2_147_483_623_i32;
    let default_level = resolve_shadow_window_level(desktop, minimum, None);
    assert_eq!(default_level, (desktop - 1).min(minimum + 15));
    assert_eq!(default_level, -2_147_483_628);
    assert!(default_level < desktop);

    let wall_ceiling = desktop - 1;
    assert_eq!(
        resolve_shadow_window_level(desktop, minimum, Some(0)),
        wall_ceiling
    );
    assert_eq!(
        resolve_shadow_window_level(desktop, minimum, Some(10_000)),
        wall_ceiling
    );
    assert_eq!(
        resolve_shadow_window_level(desktop, minimum, Some(i32::MIN)),
        minimum
    );
    assert_eq!(
        resolve_shadow_window_level(desktop, minimum, Some(-2_147_483_630)),
        -2_147_483_630
    );

    // For a narrower band the desktop ceiling wins; overrides still clamp to [min, desktop-1].
    assert_eq!(resolve_shadow_window_level(10, -5, None), 9);
    assert_eq!(resolve_shadow_window_level(10, -5, Some(100)), 9);
    assert_eq!(resolve_shadow_window_level(10, -5, Some(-100)), -5);
    assert_eq!(resolve_shadow_window_level(10, -5, Some(3)), 3);
}

#[test]
fn heartbeat_writes_immediately_creates_parents_refreshes_and_stops_fast() {
    let root = temp_root("heartbeat");
    let path = root.join("nested").join("deeper").join("shadow.heartbeat");
    let started_at = epoch_now();
    let mut heartbeat =
        ShadowHeartbeat::start(path.clone(), Duration::from_millis(60)).expect("start heartbeat");

    let first = read_heartbeat(&path);
    let now = epoch_now();
    assert!(
        first.abs_diff(now) <= 2 && first + 2 >= started_at,
        "immediate heartbeat {first} is not current epoch near {now}"
    );

    // Atomic sibling write + rename leaves no temporary files behind.
    let siblings: Vec<_> = std::fs::read_dir(path.parent().expect("heartbeat parent"))
        .expect("read heartbeat dir")
        .map(|entry| entry.expect("dir entry").file_name())
        .collect();
    assert_eq!(siblings, vec![std::ffi::OsString::from("shadow.heartbeat")]);

    // The crewed heartbeat refresh lands within a small multiple of the interval.
    let initial_modified = std::fs::metadata(&path)
        .expect("heartbeat metadata")
        .modified()
        .expect("mtime");
    let refresh_started = Instant::now();
    let mut refreshed = false;
    while refresh_started.elapsed() < Duration::from_millis(1_200) {
        let modified = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .expect("refreshed metadata");
        let content = read_heartbeat(&path);
        if modified != initial_modified || content != first {
            refreshed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        refreshed,
        "heartbeat did not refresh within 1.2s at a 60ms interval"
    );

    let stop_started = Instant::now();
    heartbeat.stop();
    let stop_elapsed = stop_started.elapsed();
    assert!(
        stop_elapsed < Duration::from_millis(200),
        "heartbeat stop took {stop_elapsed:?}, expected < 200ms"
    );
    // Stopping again (including Drop) is instant and safe.
    heartbeat.stop();

    // Drop with a long interval must wake the condvar rather than waiting out the sleep.
    let second_path = root.join("drop.heartbeat");
    let long_lived = ShadowHeartbeat::start(second_path.clone(), Duration::from_secs(5))
        .expect("long heartbeat");
    assert!(read_heartbeat(&second_path) >= started_at);
    let drop_started = Instant::now();
    drop(long_lived);
    let drop_elapsed = drop_started.elapsed();
    assert!(
        drop_elapsed < Duration::from_millis(200),
        "heartbeat drop took {drop_elapsed:?}, expected < 200ms"
    );

    let _cleanup = std::fs::remove_dir_all(&root);
}

#[test]
fn shadow_evidence_serializes_required_fields() {
    let evidence = ShadowEvidence {
        run_id: Some(String::from("run-1")),
        badge: Some(String::from("hidden, not isolated")),
        heartbeat_path: PathBuf::from("/tmp/hb"),
        window_level: -2_147_483_628,
        vsession_dylib_absent: true,
        frontmost_preserved: true,
        clean_exit: true,
    };
    let json = serde_json::to_value(&evidence).expect("serialize evidence");
    assert_eq!(json["run_id"], "run-1");
    assert_eq!(json["badge"], "hidden, not isolated");
    assert_eq!(json["heartbeat_path"], "/tmp/hb");
    assert_eq!(json["window_level"], -2_147_483_628_i64);
    assert_eq!(json["vsession_dylib_absent"], true);
    assert_eq!(json["frontmost_preserved"], true);
    assert_eq!(json["clean_exit"], true);
    let decoded: ShadowEvidence = serde_json::from_value(json).expect("deserialize evidence");
    assert_eq!(decoded, evidence);
}

#[test]
fn cli_rejects_invalid_shadow_environment_immediately_without_hanging() {
    let started = Instant::now();
    let child = binary()
        .env("STAGE_SHADOW", "1")
        .arg("--list-scenes")
        .spawn()
        .expect("spawn glance-harness");
    let (status, stdout, stderr) = wait_with_timeout(child, Duration::from_secs(2));
    assert_eq!(status.code(), Some(2), "stdout: {stdout}\nstderr: {stderr}");
    assert!(
        stderr.contains("shadow.config_rejected"),
        "stderr missing rejection marker: {stderr}"
    );
    assert!(
        stderr.contains("STAGE_SHADOW_HEARTBEAT"),
        "stderr missing missing-heartbeat detail: {stderr}"
    );
    assert!(
        stdout.is_empty(),
        "must refuse before any mode output: {stdout}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "refusal took {:?}",
        started.elapsed()
    );

    let child = binary()
        .env("STAGE_SHADOW", "1")
        .env("STAGE_SHADOW_HEARTBEAT", "/tmp/hb")
        .env("GLANCE_STAGE", "1")
        .arg("--list-scenes")
        .spawn()
        .expect("spawn glance-harness");
    let (status, _stdout, stderr) = wait_with_timeout(child, Duration::from_secs(2));
    assert_eq!(status.code(), Some(2), "stderr: {stderr}");
    assert!(stderr.contains("shadow.config_rejected"), "{stderr}");
}

#[test]
fn cli_shadow_check_prints_structured_evidence_and_clean_exit() {
    let root = temp_root("selfcheck");
    let heartbeat = root.join("out").join("heartbeat");
    let child = binary()
        .env("STAGE_SHADOW", "1")
        .env("STAGE_SHADOW_HEARTBEAT", &heartbeat)
        .env("STAGE_SHADOW_RUN_ID", "shadow-check-test")
        .env("STAGE_SHADOW_BADGE", "hidden, not isolated")
        .arg("--shadow-check")
        .spawn()
        .expect("spawn glance-harness --shadow-check");
    let (status, stdout, stderr) = wait_with_timeout(child, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0), "stdout: {stdout}\nstderr: {stderr}");
    let json: Value = serde_json::from_str(&stdout).expect("shadow-check JSON");
    assert_eq!(json["ok"], true, "{json}");
    let evidence = &json["evidence"];
    assert_eq!(evidence["run_id"], "shadow-check-test");
    assert_eq!(evidence["badge"], "hidden, not isolated");
    assert_eq!(
        evidence["heartbeat_path"],
        heartbeat.to_string_lossy().as_ref()
    );
    assert_eq!(evidence["vsession_dylib_absent"], true);
    assert_eq!(evidence["frontmost_preserved"], true);
    assert_eq!(evidence["clean_exit"], true);
    assert!(evidence["window_level"].is_i64(), "{json}");
    assert!(
        read_heartbeat(&heartbeat).abs_diff(epoch_now()) <= 2,
        "self-check heartbeat is not current"
    );

    // `--glance-harness=shadow-check` is the equivalent mode spelling.
    let root2 = temp_root("selfcheck-alt");
    let heartbeat2 = root2.join("heartbeat");
    let child = binary()
        .env("STAGE_SHADOW", "1")
        .env("STAGE_SHADOW_HEARTBEAT", &heartbeat2)
        .arg("--glance-harness=shadow-check")
        .spawn()
        .expect("spawn glance-harness --glance-harness=shadow-check");
    let (status, stdout, stderr) = wait_with_timeout(child, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0), "stdout: {stdout}\nstderr: {stderr}");
    let json: Value = serde_json::from_str(&stdout).expect("shadow-check JSON");
    assert_eq!(json["ok"], true, "{json}");

    let _cleanup = std::fs::remove_dir_all(&root);
    let _cleanup = std::fs::remove_dir_all(&root2);
}
