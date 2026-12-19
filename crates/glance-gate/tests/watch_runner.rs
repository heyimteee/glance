//! The detached watch-runner: a real SIGKILL of the runner must end only the stages whose pid
//! and start time still match, reopen the exact app and restart the hidden watcher. The stubs
//! record what they were asked to do; the stage and runner are real processes.

#![cfg(unix)]

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use glance_gate::executor::{Executor, Poll, Priority};
use glance_gate::plan::HostOs;
use glance_gate::process::ProcessExecutor;
use glance_gate::watch::{Watch, WatchRunnerOptions, run_watch_runner};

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

    /// One line per `(kind, pid, start)`, in order. A start line without a kind is the old shape.
    fn write_stage_records(&self, records: &[(&str, u32, String)]) {
        let lines: Vec<String> = records
            .iter()
            .map(|(kind, pid, start)| {
                serde_json::json!({
                    "kind": kind,
                    "pid": pid,
                    "start": start,
                    "stage": "fixture",
                })
                .to_string()
            })
            .collect();
        fs::write(&self.stages, lines.join("\n") + "\n").expect("stages");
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
fn a_stage_with_a_matching_end_record_is_not_killed() {
    // SHOULD-3: the stage finished before the runner crashed. A pid now exists with the same
    // start-time second (a reused pid, or the same second), so the identity check alone cannot
    // tell it apart. The end record for the exact (pid, start) keeps that process alive.
    let case = WatchCase::new();
    let mut runner = sleeper();
    let mut stage = sleeper();
    let start = start_time(stage.id());
    case.write_state(runner.id(), false, false);
    case.write_stage_records(&[
        ("start", stage.id(), start.clone()),
        ("end", stage.id(), start.clone()),
    ]);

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
    assert!(
        stage.try_wait().expect("try_wait").is_none(),
        "the helper killed a live pid whose recorded stage already ended"
    );
    kill(stage.id(), "-TERM");
    drop(stage.wait());
}

#[test]
fn an_end_record_for_another_start_time_does_not_protect_the_recorded_stage() {
    // The end must match both pid and start time exactly. A same-pid end from another process
    // (a reused pid with a different start) must not excuse the recorded stage from cleanup.
    let case = WatchCase::new();
    let mut runner = sleeper();
    let mut stage = sleeper();
    let start = start_time(stage.id());
    case.write_state(runner.id(), false, false);
    case.write_stage_records(&[
        ("start", stage.id(), start),
        ("end", stage.id(), "Thu Jan  1 00:00:00 1970".to_owned()),
    ]);

    let runner_pid = runner.id();
    kill(runner_pid, "-KILL");
    drop(runner.wait());
    let output = case.run(runner_pid);
    assert!(output.status.success(), "watch-runner failed");
    let until = Instant::now() + Duration::from_secs(5);
    let mut ended = stage.try_wait().expect("try_wait");
    while ended.is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
        ended = stage.try_wait().expect("try_wait");
    }
    assert!(
        ended.is_some(),
        "an end record with the wrong start time protected a running stage"
    );
}

#[test]
fn an_end_record_written_before_its_start_cannot_protect_a_running_stage() {
    // A forged end may be appended before the start line. Records are paired in file order, so
    // an end with no earlier matching start is ignored; the later start is still ended.
    let case = WatchCase::new();
    let mut runner = sleeper();
    let mut stage = sleeper();
    let start = start_time(stage.id());
    case.write_state(runner.id(), false, false);
    case.write_stage_records(&[
        ("end", stage.id(), start.clone()),
        ("start", stage.id(), start),
    ]);

    let runner_pid = runner.id();
    kill(runner_pid, "-KILL");
    drop(runner.wait());
    let output = case.run(runner_pid);
    assert!(output.status.success(), "watch-runner failed");
    let until = Instant::now() + Duration::from_secs(5);
    let mut ended = stage.try_wait().expect("try_wait");
    while ended.is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
        ended = stage.try_wait().expect("try_wait");
    }
    assert!(
        ended.is_some(),
        "an end record written before the start protected a running stage"
    );
}

#[test]
fn a_new_start_after_an_end_with_the_same_pid_and_start_is_still_ended() {
    // A pid reused inside the same start-time second has an identical (pid, start) identity.
    // The end belongs to the first occurrence; the later start is a live stage and is ended.
    let case = WatchCase::new();
    let mut runner = sleeper();
    let mut stage = sleeper();
    let start = start_time(stage.id());
    case.write_state(runner.id(), false, false);
    case.write_stage_records(&[
        ("start", stage.id(), start.clone()),
        ("end", stage.id(), start.clone()),
        ("start", stage.id(), start),
    ]);

    let runner_pid = runner.id();
    kill(runner_pid, "-KILL");
    drop(runner.wait());
    let output = case.run(runner_pid);
    assert!(output.status.success(), "watch-runner failed");
    let until = Instant::now() + Duration::from_secs(5);
    let mut ended = stage.try_wait().expect("try_wait");
    while ended.is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
        ended = stage.try_wait().expect("try_wait");
    }
    assert!(
        ended.is_some(),
        "an end for an earlier occurrence protected a later live start"
    );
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
        &format!("printf '%s\\n' \"$$\" > '{}'\n", record.display()),
    );
    glance_gate::watch::spawn_helper(&helper, &out, 1, &case.watcher_dir).expect("spawn");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !record.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = fs::read_to_string(&record).expect("session record");
    let helper_pid: libc::pid_t = text.trim().parse().expect("helper pid");
    let helper_session = {
        // SAFETY: getsid only queries the session id of an existing process.
        #[allow(unsafe_code)]
        unsafe {
            libc::getsid(helper_pid)
        }
    };
    let own_session = {
        // SAFETY: getsid with pid 0 queries this test process's session id.
        #[allow(unsafe_code)]
        unsafe {
            libc::getsid(0)
        }
    };
    assert!(
        helper_session > 0,
        "helper has no session: {helper_session}"
    );
    assert_ne!(
        helper_session, own_session,
        "the helper stayed in the runner's session"
    );
}

fn dead_runner() -> u32 {
    let mut runner = sleeper();
    let pid = runner.id();
    kill(pid, "-KILL");
    drop(runner.wait());
    pid
}

#[test]
fn the_watch_helper_ends_the_stage_recorded_by_the_real_executor() {
    // Finding 1: the stage log the real executor writes is what the helper acts on. Without it a
    // crashed runner leaves the test's child processes behind.
    let case = WatchCase::new();
    let runner_pid = dead_runner();
    let watch =
        Watch::create(&case.dir, runner_pid, case.watcher_dir.clone()).expect("watch state");
    let safe = support::mac_safe::MacSafe::temporary("watch-stages");
    safe.assert_complete();
    let mut executor =
        ProcessExecutor::with_parent_environment(support::host(HostOs::Linux), safe.parent_env())
            .with_watch_stages(watch.stages_path());
    let handle = executor
        .start(
            &glance_gate::stage::CommandSpec {
                program: "/bin/sleep".to_owned(),
                args: vec!["60".to_owned()],
                env: BTreeMap::new(),
                cwd: None,
            },
            Priority::Normal,
        )
        .expect("start a stage");
    let recorded = glance_gate::watch::read_stages(watch.stages_path());
    assert_eq!(
        recorded.len(),
        1,
        "the executor must record the stage it started"
    );

    let output = run_watch_runner(&WatchRunnerOptions {
        runner_pid,
        state: case.state.clone(),
        stages: case.stages.clone(),
        ps: PathBuf::from("/bin/ps"),
        kill: PathBuf::from("/bin/kill"),
        open: case.dir.join("open"),
        watcher_bin: Some(case.dir.join("hidden-watch")),
        timeout_seconds: 10,
    });
    assert_eq!(output, 0, "watch-runner failed");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match executor.poll(&handle).expect("poll") {
            Poll::Finished(status) => {
                assert_eq!(
                    status.signal,
                    Some(15),
                    "the recorded stage was not ended with TERM"
                );
                break;
            }
            Poll::Running => {
                assert!(
                    Instant::now() < deadline,
                    "the watch helper did not end the recorded stage"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    drop(fs::remove_dir_all(&safe.root));
}

#[test]
fn the_watch_state_names_the_app_bundle_and_the_helper_opens_it() {
    // Finding 2: the state must hold the bundle, so the liveness prefix and `open -g -a` use the
    // bundle even when the caller hands the helper an executable path.
    let case = WatchCase::new();
    let mut watch = Watch::create(&case.dir, 1, case.watcher_dir.clone()).expect("watch state");
    watch
        .reopen(Path::new("/Applications/Glance.app/Contents/MacOS/Glance"))
        .expect("record the reopen");
    let state: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&case.state).expect("state")).expect("json");
    assert_eq!(
        state["app"], "/Applications/Glance.app",
        "the state names the bundle, never its executable"
    );

    let ps = case.dir.join("ps");
    script(&ps, "case \"$1\" in -axo) exit 0 ;; *) exit 1 ;; esac");
    let runner_pid = dead_runner();
    let output = run_watch_runner(&WatchRunnerOptions {
        runner_pid,
        state: case.state.clone(),
        stages: case.stages.clone(),
        ps,
        kill: PathBuf::from("/bin/kill"),
        open: case.dir.join("open"),
        watcher_bin: Some(case.dir.join("hidden-watch")),
        timeout_seconds: 10,
    });
    assert_eq!(output, 0, "watch-runner failed");
    let open = fs::read_to_string(&case.open_record).expect("open record");
    assert_eq!(
        open.trim(),
        "-g -a /Applications/Glance.app",
        "the helper must open the bundle, never its executable"
    );
}

#[test]
fn the_watch_helper_sees_a_running_app_by_its_bundle_prefix() {
    // Finding 2: liveness asks whether `"{app}/Contents/MacOS/"` is running. With an executable
    // in the state the prefix would be doubled and the helper would open a second Glance.
    let case = WatchCase::new();
    let mut watch = Watch::create(&case.dir, 1, case.watcher_dir.clone()).expect("watch state");
    watch
        .reopen(Path::new("/Applications/Glance.app/Contents/MacOS/Glance"))
        .expect("record the reopen");
    let ps = case.dir.join("ps");
    script(
        &ps,
        "case \"$1\" in -axo) printf ' 42 /Applications/Glance.app/Contents/MacOS/Glance\\n' ;; *) exit 1 ;; esac",
    );
    let runner_pid = dead_runner();
    let output = run_watch_runner(&WatchRunnerOptions {
        runner_pid,
        state: case.state.clone(),
        stages: case.stages.clone(),
        ps,
        kill: PathBuf::from("/bin/kill"),
        open: case.dir.join("open"),
        watcher_bin: Some(case.dir.join("hidden-watch")),
        timeout_seconds: 10,
    });
    assert_eq!(output, 0, "watch-runner failed");
    assert!(
        !case.open_record.exists(),
        "the app is running from the bundle prefix; it must not be opened again"
    );
}
