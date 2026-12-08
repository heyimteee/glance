//! The detached watch-runner: a real SIGKILL of the runner must end only the stages whose pid
//! and start time still match, reopen the exact app and restart the hidden watcher. The stubs
//! record what they were asked to do; the stage and runner are real processes.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn temp_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir =
        std::env::temp_dir().join(format!("glance-gate-watch-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("script");
    let mut permissions = fs::metadata(path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).expect("chmod");
}

fn start_time(pid: u32) -> String {
    let output = Command::new("/bin/ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .output()
        .expect("ps");
    assert!(output.status.success(), "ps failed");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn kill(pid: u32, signal: &str) {
    drop(
        Command::new("/bin/kill")
            .args([signal, &pid.to_string()])
            .status(),
    );
}

struct WatchCase {
    dir: PathBuf,
    state: PathBuf,
    stages: PathBuf,
    open_record: PathBuf,
    watcher_record: PathBuf,
    watcher_dir: PathBuf,
    app: PathBuf,
}

impl WatchCase {
    fn new() -> Self {
        let dir = temp_dir();
        let watcher_dir = dir.join("watch");
        let app = dir.join("Glance.app");
        fs::create_dir_all(app.join("Contents/MacOS")).expect("app");
        fs::write(app.join("Contents/MacOS/Glance"), "app").expect("app binary");
        fs::create_dir_all(&watcher_dir).expect("watcher dir");
        let open = dir.join("open");
        let open_record = dir.join("open.args");
        script(
            &open,
            &format!("printf '%s\\n' \"$*\" >> '{}'", open_record.display()),
        );
        let watcher = dir.join("hidden-watch");
        let watcher_record = dir.join("watcher.args");
        script(
            &watcher,
            &format!("printf '%s\\n' \"$*\" >> '{}'", watcher_record.display()),
        );
        Self {
            state: dir.join("watch-state.json"),
            stages: dir.join("watch-stages.jsonl"),
            open_record,
            watcher_record,
            watcher_dir,
            app,
            dir,
        }
    }

    fn write_state(&self, runner_pid: u32, restored: bool, reopen: bool) {
        let state = serde_json::json!({
            "runner_pid": runner_pid,
            "restored": restored,
            "reopen": reopen,
            "app": self.app.to_string_lossy(),
            "watcher": self.watcher_dir.to_string_lossy(),
            "started_unix_ms": 1,
        });
        fs::write(
            &self.state,
            serde_json::to_string_pretty(&state).expect("state"),
        )
        .expect("state file");
    }

    fn write_stage(&self, pid: u32, start: &str) {
        let line = serde_json::json!({
            "pid": pid,
            "start": start,
            "stage": "fixture",
        });
        fs::write(&self.stages, format!("{line}\n")).expect("stages");
    }

    fn run(&self, runner_pid: u32) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_glance-gate"))
            .args([
                "watch-runner",
                "--runner-pid",
                &runner_pid.to_string(),
                "--state",
                &self.state.to_string_lossy(),
                "--stages",
                &self.stages.to_string_lossy(),
                "--ps",
                "/bin/ps",
                "--kill",
                "/bin/kill",
                "--open",
                &self.dir.join("open").to_string_lossy(),
                "--watcher-bin",
                &self.dir.join("hidden-watch").to_string_lossy(),
                "--timeout-seconds",
                "10",
            ])
            .output()
            .expect("watch-runner")
    }
}

impl Drop for WatchCase {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.dir));
    }
}

fn sleeper() -> Child {
    Command::new("sleep")
        .arg("60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("runner")
}

#[test]
fn a_sigkilled_runner_ends_the_recorded_stage_reopens_the_app_and_restarts_the_watcher() {
    let case = WatchCase::new();
    let mut runner = sleeper();
    let mut stage = sleeper();
    let start = start_time(stage.id());
    case.write_state(runner.id(), false, true);
    case.write_stage(stage.id(), &start);

    let runner_pid = runner.id();
    kill(runner_pid, "-KILL");
    drop(runner.wait());
    let output = case.run(runner_pid);
    assert!(
        output.status.success(),
        "watch-runner failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let until = Instant::now() + Duration::from_secs(5);
    let mut ended = stage.try_wait().expect("try_wait");
    while ended.is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
        ended = stage.try_wait().expect("try_wait");
    }
    assert!(ended.is_some(), "the recorded stage is still alive");
    let open = fs::read_to_string(&case.open_record).expect("open record");
    assert!(
        open.contains("-g -a") && open.contains(&case.app.to_string_lossy().to_string()),
        "open was not asked for the exact app: {open}"
    );
    let until = Instant::now() + Duration::from_secs(3);
    while !case.watcher_record.exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let watcher = fs::read_to_string(&case.watcher_record).expect("watcher record");
    assert!(
        watcher.contains("--interval") && watcher.contains("--seconds"),
        "the hidden watcher was not restarted: {watcher}"
    );
    let pid = fs::read_to_string(case.watcher_dir.join("watch.pid")).expect("watch pid");
    assert!(pid.trim().parse::<u32>().is_ok(), "watch.pid is not a pid");
}

#[test]
fn a_reused_pid_with_a_different_start_time_is_not_killed() {
    let case = WatchCase::new();
    let mut runner = sleeper();
    let mut stage = sleeper();
    case.write_state(runner.id(), false, true);
    case.write_stage(stage.id(), "Thu Jan  1 00:00:00 1970");

    let runner_pid = runner.id();
    kill(runner_pid, "-KILL");
    drop(runner.wait());
    let output = case.run(runner_pid);
    assert!(output.status.success(), "watch-runner failed");
    assert!(
        stage.try_wait().expect("try_wait").is_none(),
        "the helper killed a pid whose start time did not match"
    );
    kill(stage.id(), "-TERM");
    drop(stage.wait());
}

#[test]
fn a_restored_run_leaves_everything_alone() {
    let case = WatchCase::new();
    let mut runner = sleeper();
    let mut stage = sleeper();
    let start = start_time(stage.id());
    case.write_state(runner.id(), true, true);
    case.write_stage(stage.id(), &start);

    let runner_pid = runner.id();
    kill(runner_pid, "-KILL");
    drop(runner.wait());
    let output = case.run(runner_pid);
    assert!(output.status.success(), "watch-runner failed");
    assert!(
        stage.try_wait().expect("try_wait").is_none(),
        "a restored run must not kill stages"
    );
    assert!(
        !case.open_record.exists(),
        "a restored run must not reopen the app"
    );
    kill(stage.id(), "-TERM");
    drop(stage.wait());
}

#[test]
fn the_helper_gives_up_after_its_deadline() {
    let case = WatchCase::new();
    let mut runner = sleeper();
    case.write_state(runner.id(), false, true);
    let started = Instant::now();
    let output = Command::new(env!("CARGO_BIN_EXE_glance-gate"))
        .args([
            "watch-runner",
            "--runner-pid",
            &runner.id().to_string(),
            "--state",
            &case.state.to_string_lossy(),
            "--stages",
            &case.stages.to_string_lossy(),
            "--ps",
            "/bin/ps",
            "--kill",
            "/bin/kill",
            "--open",
            &case.dir.join("open").to_string_lossy(),
            "--timeout-seconds",
            "1",
        ])
        .output()
        .expect("watch-runner");
    assert!(output.status.success(), "watch-runner failed");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the 1 s deadline did not fire"
    );
    kill(runner.id(), "-TERM");
    drop(runner.wait());
}

#[test]
fn the_spawned_helper_runs_in_its_own_session() {
    let case = WatchCase::new();
    let out = case.dir.join("spawn-out");
    let record = case.dir.join("session.txt");
    let helper = case.dir.join("helper");
    script(
        &helper,
        &format!(
            "printf '%s %s\\n' \"$$\" \"$(/bin/ps -o sess= -p $$ | tr -d ' ')\" > '{}'\n",
            record.display()
        ),
    );
    glance_gate::watch::spawn_helper(&helper, &out, 1, &case.watcher_dir).expect("spawn");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !record.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = fs::read_to_string(&record).expect("session record");
    let mut parts = text.split_whitespace();
    let _pid = parts.next().expect("pid");
    let helper_session = parts.next().expect("helper session");
    let output = Command::new("/bin/ps")
        .args(["-o", "sess=", "-p", &std::process::id().to_string()])
        .output()
        .expect("ps");
    let own_session = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    assert_ne!(
        helper_session, own_session,
        "the helper stayed in the runner's session"
    );
}
