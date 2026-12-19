mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::Duration;

use glance_gate::clock::SystemClock;
use glance_gate::executor::{Executor, Poll, Priority, ProcessHandle, StopMode};
use glance_gate::guard::{Guard, GuardError, GuardSample, GuardSnapshot};
use glance_gate::journal::VecJournal;
use glance_gate::plan::{HostOs, Mode, Plan, PlannedStage, SCHEMA_VERSION};
use glance_gate::process::ProcessExecutor;
use glance_gate::run::{RunOptions, run, run_with_lanes};
use glance_gate::schedule::ScheduleOptions;
use glance_gate::stage::{Action, CommandSpec, Phase, StageGroup, Tier};

use support::mac_safe::MacSafe;
use support::{ScriptedGuard, host, host_with, stage};

/// A process adapter whose parent environment and adapter paths come from the fixture, never
/// from the developer's Mac.
fn fixture_executor(host: glance_gate::plan::Host) -> ProcessExecutor {
    let safe = MacSafe::temporary("process");
    safe.assert_complete();
    ProcessExecutor::with_parent_environment(host, safe.parent_env())
}

fn shell(script: &str) -> CommandSpec {
    CommandSpec {
        program: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), script.to_owned()],
        env: BTreeMap::new(),
        cwd: None,
    }
}

#[test]
fn the_process_adapter_starts_polls_reads_output_and_cleans_up() {
    let mut executor = fixture_executor(host(HostOs::Linux));
    let handle = executor
        .start(&shell("printf hello"), Priority::Normal)
        .expect("start");
    loop {
        match executor.poll(&handle).expect("poll") {
            Poll::Running => sleep(Duration::from_millis(5)),
            Poll::Finished(status) => {
                assert!(status.is_success());
                break;
            }
        }
    }
    assert_eq!(executor.output(&handle).expect("output"), "hello");
    executor.cleanup_all().expect("cleanup");
    executor.cleanup_all().expect("cleanup is idempotent");
}

#[test]
fn a_retired_stage_output_is_removed_unless_it_is_kept() {
    let mut executor = fixture_executor(host(HostOs::Linux));
    let handle = executor
        .start(&shell("printf kept"), Priority::Normal)
        .expect("start");
    while let Poll::Running = executor.poll(&handle).expect("poll") {
        sleep(Duration::from_millis(5));
    }
    let path = executor.retire(&handle, true).expect("kept path");
    assert!(std::path::Path::new(&path).exists());
    std::fs::remove_file(&path).expect("clean the kept file");
    drop(executor);

    let mut executor = fixture_executor(host(HostOs::Linux));
    let handle = executor
        .start(&shell("printf gone"), Priority::Normal)
        .expect("start");
    while let Poll::Running = executor.poll(&handle).expect("poll") {
        sleep(Duration::from_millis(5));
    }
    let path = executor.retire(&handle, false).expect("released path");
    assert!(
        !std::path::Path::new(&path).exists(),
        "a deleted output must be gone: {path}"
    );
}

#[test]
fn a_stopped_stage_output_can_still_be_captured_before_it_is_released() {
    let mut executor = fixture_executor(host(HostOs::Linux));
    let handle = executor
        .start(&shell("printf stopped; sleep 30"), Priority::Normal)
        .expect("start");
    sleep(Duration::from_millis(20));
    executor
        .stop(&handle, StopMode::ProcessGroup)
        .expect("stop the stage");
    assert_eq!(
        executor.output(&handle).expect("output after stop"),
        "stopped"
    );
    let path = executor
        .retire(&handle, true)
        .expect("the stopped stage keeps its path");
    assert_eq!(
        std::fs::read_to_string(&path).expect("kept file"),
        "stopped"
    );
    std::fs::remove_file(&path).expect("clean the kept file");
}

#[test]
fn dropping_the_executor_removes_an_unretired_output() {
    let mut executor = fixture_executor(host(HostOs::Linux));
    let handle = executor
        .start(&shell("printf dropme"), Priority::Normal)
        .expect("start");
    while let Poll::Running = executor.poll(&handle).expect("poll") {
        sleep(Duration::from_millis(5));
    }
    let path = executor
        .output_path(&handle)
        .expect("the executor owns the file")
        .to_path_buf();
    assert!(path.exists());
    drop(executor);
    assert!(!path.exists(), "drop must not leave stage output behind");
}

#[test]
fn a_failed_stage_keeps_its_output_path_for_the_report() {
    let mut failing = stage("fails", Tier::Hidden, Phase::Normal, 5, 100);
    failing.action = Action::Command {
        command: shell("printf boom; exit 7"),
    };
    let plan = Plan {
        schema: SCHEMA_VERSION,
        run_id: "output-path".to_owned(),
        mode: Mode::Hidden,
        host: host(HostOs::Linux),
        away_approved: false,
        approval: None,
        out_dir: None,
        artifact_dirs: Vec::new(),
        preflight: Vec::new(),
        stages: vec![PlannedStage {
            sequence: 1,
            stage: failing,
        }],
        deferred: Vec::new(),
        lanes: 1,
        session_slots: 1,
    };
    let mut executor = fixture_executor(host(HostOs::Linux));
    let mut clock = SystemClock::new();
    let mut guard = ScriptedGuard::healthy();
    let mut journal = VecJournal::default();

    let report = run(&plan, &mut executor, &mut clock, &mut guard, &mut journal);

    assert_eq!(report.exit_code, 1);
    let path = report.stages[0]
        .output_path
        .as_deref()
        .expect("the failed stage keeps its output");
    assert_eq!(std::fs::read_to_string(path).expect("output"), "boom");
    std::fs::remove_file(path).expect("clean the kept file");
}

fn watch_record_kind(record: &std::collections::BTreeMap<String, serde_json::Value>) -> &str {
    record
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("start")
}

fn watch_record_start(record: &std::collections::BTreeMap<String, serde_json::Value>) -> &str {
    record
        .get("start")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
}

fn watch_temp_dir(name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir =
        std::env::temp_dir().join(format!("glance-gate-{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

#[test]
fn a_started_stage_is_recorded_and_its_end_is_recorded_once_it_is_polled() {
    // Finding 1: the detached watch helper can only end the stages the runner recorded, by exact
    // pid and start time. SHOULD-3: a stage that finished normally must also leave a matching
    // end record, so a later helper cannot kill an unrelated process that reuses the pid (even
    // within the same start-time second).
    let dir = watch_temp_dir("watch-stages");
    let stages = dir.join("watch-stages.jsonl");
    let mut executor = fixture_executor(host(HostOs::Linux)).with_watch_stages(&stages);
    let handle = executor
        .start(&shell("printf recorded; sleep 0.5"), Priority::Normal)
        .expect("start");
    while let Poll::Running = executor.poll(&handle).expect("poll") {
        sleep(Duration::from_millis(5));
    }
    let lines = glance_gate::watch::read_stages(&stages);
    assert_eq!(
        lines.len(),
        2,
        "a started stage appends one start line and one end line: {lines:?}"
    );
    let start_record = &lines[0];
    assert_eq!(watch_record_kind(start_record), "start", "{start_record:?}");
    assert_eq!(
        start_record.get("pid").and_then(serde_json::Value::as_u64),
        Some(u64::from(handle.pid)),
        "{start_record:?}"
    );
    assert_eq!(
        start_record
            .get("stage")
            .and_then(serde_json::Value::as_str),
        Some("/bin/sh"),
        "{start_record:?}"
    );
    let start = watch_record_start(start_record);
    assert!(
        !start.is_empty(),
        "the start time must be recorded: {start_record:?}"
    );
    let end_record = &lines[1];
    assert_eq!(watch_record_kind(end_record), "end", "{end_record:?}");
    assert_eq!(
        end_record.get("pid").and_then(serde_json::Value::as_u64),
        Some(u64::from(handle.pid)),
        "{end_record:?}"
    );
    assert_eq!(
        watch_record_start(end_record),
        start,
        "the end line must name the exact recorded start time: {end_record:?}"
    );
    executor.cleanup_all().expect("cleanup");
    // A finished and reaped child is not written twice by cleanup.
    let lines = glance_gate::watch::read_stages(&stages);
    assert_eq!(
        lines.len(),
        2,
        "the end line must be written once: {lines:?}"
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn a_stopped_stage_records_one_end_for_its_recorded_start() {
    // A stopped stage is reaped by `stop`, not by `poll`; it still needs its end record so a
    // helper that acts after a crash cannot touch a reused pid.
    let dir = watch_temp_dir("watch-stopped");
    let stages = dir.join("watch-stages.jsonl");
    let mut executor = fixture_executor(host(HostOs::Linux)).with_watch_stages(&stages);
    let handle = executor
        .start(&shell("sleep 30"), Priority::Normal)
        .expect("start");
    let started = glance_gate::watch::read_stages(&stages);
    assert_eq!(started.len(), 1, "{started:?}");
    let start = watch_record_start(&started[0]).to_owned();
    executor
        .stop(&handle, StopMode::ProcessGroup)
        .expect("stop the stage");
    executor.cleanup_all().expect("cleanup is idempotent");
    let lines = glance_gate::watch::read_stages(&stages);
    assert_eq!(lines.len(), 2, "one start and one end: {lines:?}");
    assert_eq!(watch_record_kind(&lines[1]), "end", "{lines:?}");
    assert_eq!(
        lines[1].get("pid").and_then(serde_json::Value::as_u64),
        Some(u64::from(handle.pid)),
        "{lines:?}"
    );
    assert_eq!(watch_record_start(&lines[1]), start, "{lines:?}");
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn every_spawned_stage_receives_its_wall_clock_start_in_ms_and_it_stays_out_of_the_key() {
    // SHOULD-2: `Scenarios.swift` filters detector events from GLANCE_STAGE_STARTED_MS, a Unix
    // epoch millisecond timestamp. Every spawned stage (normal and background) must receive it,
    // and it must never become a stage input: a timestamp in the key would make every pass stale.
    for priority in [Priority::Normal, Priority::Background] {
        let mut executor = fixture_executor(host(HostOs::Linux));
        let resolved = executor.resolve(&[], &BTreeMap::new()).expect("resolve");
        assert!(
            resolved
                .iter()
                .all(|input| input.key != "env.GLANCE_STAGE_STARTED_MS"),
            "the spawn timestamp must stay out of the stage key: {resolved:?}"
        );
        let before = glance_gate::watch::now_unix_ms();
        let handle = executor
            .start(
                &shell("printf '%s' \"${GLANCE_STAGE_STARTED_MS:-}\""),
                priority,
            )
            .expect("start");
        while let Poll::Running = executor.poll(&handle).expect("poll") {
            sleep(Duration::from_millis(5));
        }
        let after = glance_gate::watch::now_unix_ms();
        let printed = executor.output(&handle).expect("output");
        let started: u64 = printed.trim().parse().unwrap_or_else(|_| {
            panic!("{priority:?} stage did not print a millisecond timestamp: {printed:?}")
        });
        assert!(started > 0, "{priority:?} timestamp must be positive");
        assert!(
            before <= started && started <= after,
            "{priority:?} timestamp {started} is not between {before} and {after}"
        );
        executor.cleanup_all().expect("cleanup");
    }
}

#[test]
fn background_priority_requests_nice_19() {
    assert_eq!(glance_gate::process::BACKGROUND_NICE, 19);
}

#[cfg(target_os = "linux")]
#[test]
fn background_priority_uses_nice_19() {
    let mut executor = fixture_executor(host(HostOs::Linux));
    let handle = executor
        .start(&shell("cat /proc/self/stat"), Priority::Background)
        .expect("start");
    loop {
        match executor.poll(&handle).expect("poll") {
            Poll::Running => sleep(Duration::from_millis(5)),
            Poll::Finished(status) => {
                assert!(status.is_success());
                break;
            }
        }
    }
    let stat = executor.output(&handle).expect("stat");
    let fields: Vec<&str> = stat.split_whitespace().collect();
    assert_eq!(fields.get(18).copied(), Some("19"), "stat: {stat}");
    executor.cleanup_all().expect("cleanup");
}

#[cfg(target_os = "macos")]
#[test]
fn background_priority_uses_nice_19() {
    let mut executor = fixture_executor(host(HostOs::MacOs));
    let handle = executor
        .start(&shell("ps -o nice= -p $$"), Priority::Background)
        .expect("start");
    loop {
        match executor.poll(&handle).expect("poll") {
            Poll::Running => sleep(Duration::from_millis(5)),
            Poll::Finished(status) => {
                assert!(status.is_success());
                break;
            }
        }
    }
    let text = executor.output(&handle).expect("nice");
    let nice: i32 = text
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("ps nice: {text:?}"));
    assert!((19..=20).contains(&nice), "ps nice: {nice} (raw: {text:?})");
    executor.cleanup_all().expect("cleanup");
}

#[test]
fn a_stage_inherits_only_the_allowlist_and_its_declared_values() {
    let parent = BTreeMap::from([
        ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ("HOME".to_owned(), "/tmp/glance-gate-home".to_owned()),
        ("GLANCE_UNDECLARED".to_owned(), "leak".to_owned()),
        ("VSESSION_FIXED".to_owned(), "/tmp/product.app".to_owned()),
    ]);
    let mut executor = ProcessExecutor::with_parent_environment(host(HostOs::Linux), parent);
    let spec = CommandSpec {
        program: "/bin/sh".to_owned(),
        args: vec![
            "-c".to_owned(),
            "printf '%s|%s' \"${GLANCE_UNDECLARED:-}\" \"$GLANCE_DECLARED\"".to_owned(),
        ],
        env: BTreeMap::from([("GLANCE_DECLARED".to_owned(), "ok".to_owned())]),
        cwd: None,
    };
    let handle = executor.start(&spec, Priority::Normal).expect("start");
    loop {
        match executor.poll(&handle).expect("poll") {
            Poll::Running => sleep(Duration::from_millis(5)),
            Poll::Finished(status) => {
                assert!(status.is_success());
                break;
            }
        }
    }
    assert_eq!(executor.output(&handle).expect("output"), "|ok");
    assert_eq!(
        executor.dropped_environment(),
        vec!["GLANCE_UNDECLARED".to_owned(), "VSESSION_FIXED".to_owned()]
    );
    executor.cleanup_all().expect("cleanup");
}

#[test]
fn poll_after_completion_returns_the_real_exit_status() {
    let mut executor = fixture_executor(host(HostOs::Linux));
    let handle = executor
        .start(&shell("exit 7"), Priority::Normal)
        .expect("start");
    let first = loop {
        match executor.poll(&handle).expect("poll") {
            Poll::Running => sleep(Duration::from_millis(5)),
            Poll::Finished(status) => break status,
        }
    };
    assert_eq!(first.code, Some(7));
    let second = executor.poll(&handle).expect("poll again");
    assert_eq!(second, Poll::Finished(first));
    executor.cleanup_all().expect("cleanup");
}

#[test]
fn the_process_adapter_refuses_to_stop_a_handle_it_did_not_start() {
    let mut executor = fixture_executor(host(HostOs::Linux));
    let unknown = ProcessHandle {
        token: 99_999,
        pid: 1,
        pgid: Some(1),
    };
    assert!(executor.stop(&unknown, StopMode::ExactPid).is_err());
}

#[test]
fn stop_lets_the_shell_trap_run_before_the_group_dies() {
    let mut executor = fixture_executor(host(HostOs::Linux));
    let marker = std::env::temp_dir().join(format!(
        "glance-gate-trap-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let script = "trap 'printf trapped > \"$MARKER\"; exit 0' TERM; while :; do sleep 0.05; done";
    let handle = executor
        .start(
            &CommandSpec {
                program: "/bin/sh".to_owned(),
                args: vec!["-c".to_owned(), script.to_owned()],
                env: BTreeMap::from([("MARKER".to_owned(), marker.to_string_lossy().into_owned())]),
                cwd: None,
            },
            Priority::Normal,
        )
        .expect("start");
    sleep(Duration::from_millis(100));
    executor
        .stop(&handle, StopMode::ProcessGroup)
        .expect("stop group");
    assert!(marker.exists(), "TERM trap did not run");
    let _removed = std::fs::remove_file(marker);
    executor.cleanup_all().expect("cleanup");
}

#[test]
fn a_terr_ignoring_child_is_killed_after_the_grace_window() {
    let mut executor = fixture_executor(host(HostOs::Linux)).with_stop_grace(100);
    let handle = executor
        .start(
            &CommandSpec {
                program: "/bin/sh".to_owned(),
                args: vec![
                    "-c".to_owned(),
                    "trap '' TERM; while :; do sleep 0.05; done".to_owned(),
                ],
                env: BTreeMap::new(),
                cwd: None,
            },
            Priority::Normal,
        )
        .expect("start");
    sleep(Duration::from_millis(100));
    executor
        .stop(&handle, StopMode::ProcessGroup)
        .expect("stop group");
    let status = std::process::Command::new("/bin/kill")
        .args(["-0", &handle.pid.to_string()])
        .status()
        .expect("kill -0");
    assert!(!status.success(), "process {} survived KILL", handle.pid);
    executor.cleanup_all().expect("cleanup");
}

#[test]
fn a_started_process_group_can_be_stopped_by_its_own_handle() {
    let mut executor = fixture_executor(host(HostOs::Linux));
    let handle = executor
        .start(&shell("sleep 60"), Priority::Normal)
        .expect("start");
    sleep(Duration::from_millis(50));
    executor
        .stop(&handle, StopMode::ProcessGroup)
        .expect("stop own process group");
    executor.cleanup_all().expect("cleanup");
}

#[test]
fn a_stubborn_grandchild_does_not_outlive_its_stopped_parent() {
    let mut executor = fixture_executor(host(HostOs::Linux)).with_stop_grace(200);
    // The leader exits on TERM at once; its background child ignores TERM.
    let script = "(trap '' TERM; while :; do sleep 0.05; done) & echo $!; wait";
    let handle = executor
        .start(&shell(script), Priority::Normal)
        .expect("start");
    sleep(Duration::from_millis(150));
    let grandchild = executor.output(&handle).expect("output").trim().to_owned();
    assert!(!grandchild.is_empty());
    executor
        .stop(&handle, StopMode::ProcessGroup)
        .expect("stop group");
    sleep(Duration::from_millis(100));
    let stat = std::fs::read_to_string(format!("/proc/{grandchild}/stat")).unwrap_or_default();
    assert!(
        stat.is_empty() || stat.contains(") Z "),
        "grandchild survived: {stat}"
    );
    executor.cleanup_all().expect("cleanup");
}

#[test]
fn a_hung_session_stop_is_bounded_and_ends_the_exact_child() {
    let temp = std::env::temp_dir().join(format!(
        "glance-gate-session-stop-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&temp).expect("temp");
    let pid_file = temp.join("pid");
    let script = format!("echo $$ > {}; trap '' TERM; sleep 30", pid_file.display());
    let mut executor = fixture_executor(host(HostOs::Linux))
        .with_session_stop_timeout(120)
        .with_stop_grace(50);
    let started = std::time::Instant::now();
    let error = executor
        .session_stop(&shell(&script))
        .expect_err("must time out");
    assert!(error.to_string().contains("timed out"), "{error}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the stop must be bounded"
    );
    let pid: i32 = std::fs::read_to_string(&pid_file)
        .expect("child wrote its pid")
        .trim()
        .parse()
        .expect("pid");
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let alive = std::process::Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .status()
            .expect("kill -0")
            .success();
        if !alive {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the exact child {pid} survived the bounded stop"
        );
        sleep(Duration::from_millis(20));
    }
    drop(std::fs::remove_dir_all(&temp));
}

#[test]
fn preparing_a_stage_moves_its_old_evidence_aside_before_it_can_run_again() {
    let temp = std::env::temp_dir().join(format!(
        "glance-gate-prepare-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(temp.join("out/settings-hidden")).expect("temp");
    let old = temp.join("out/settings-hidden/gate.log");
    std::fs::write(&old, "GATE PASS from the previous attempt\n").expect("old evidence");
    let mut executor = fixture_executor(host(HostOs::Linux));
    let mut prepared_stage = stage("settings", Tier::Hidden, Phase::Normal, 5, 100);
    prepared_stage.evidence = vec![old.to_string_lossy().into_owned()];
    prepared_stage.stdout_path = Some(old.to_string_lossy().into_owned());

    let moved = executor
        .prepare_stage(&prepared_stage)
        .expect("prepare the stage");
    assert_eq!(moved, vec![old.to_string_lossy().into_owned()]);
    assert!(
        !old.exists(),
        "the old document must not be readable as this run's"
    );
    let stale = std::path::PathBuf::from(format!("{}.stale", old.display()));
    assert_eq!(
        std::fs::read_to_string(&stale).expect("the old document is kept aside"),
        "GATE PASS from the previous attempt\n"
    );
    drop(std::fs::remove_dir_all(&temp));
}

#[test]
fn dropping_the_executor_stops_a_running_child_and_records_its_end() {
    // A panic path drops the executor without cleanup_all; the child it started must not
    // outlive it. sleep 30 gives a wide window; the drop sends TERM to the process group.
    let dir = watch_temp_dir("watch-drop");
    let stages = dir.join("watch-stages.jsonl");
    let mut executor = fixture_executor(host(HostOs::Linux))
        .with_stop_grace(100)
        .with_watch_stages(&stages);
    let handle = executor
        .start(&shell("sleep 30"), Priority::Normal)
        .expect("start");
    sleep(Duration::from_millis(50));
    let pid = handle.pid;
    let started = glance_gate::watch::read_stages(&stages);
    assert_eq!(started.len(), 1, "{started:?}");
    let start = watch_record_start(&started[0]).to_owned();
    drop(executor);
    sleep(Duration::from_millis(100));
    let alive = std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .status()
        .expect("kill -0")
        .success();
    assert!(!alive, "process {pid} survived the executor's drop");
    // The drop reaped the child, so its end record must be there before the helper can act.
    let lines = glance_gate::watch::read_stages(&stages);
    assert_eq!(lines.len(), 2, "one start and one end: {lines:?}");
    assert_eq!(watch_record_kind(&lines[1]), "end", "{lines:?}");
    assert_eq!(
        lines[1].get("pid").and_then(serde_json::Value::as_u64),
        Some(u64::from(pid)),
        "{lines:?}"
    );
    assert_eq!(watch_record_start(&lines[1]), start, "{lines:?}");
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn a_dev_glance_the_gate_did_not_start_is_found_by_its_exact_app_path() {
    let prefix = "/Users/test/dev/glance-v13/t84/dist/Glance.app/Contents/MacOS/";
    let output = "\
  100 /usr/libexec/something
  4242 /Users/test/dev/glance-v13/t84/dist/Glance.app/Contents/MacOS/Glance
  7 /Users/test/dev/glance-v13/t84/dist/Glance.app/Contents/MacOS/Glance Helper
";
    assert_eq!(
        glance_gate::process::running_under(prefix, output),
        Some(4242)
    );
    assert_eq!(
        glance_gate::process::running_under(
            "/Users/test/dev/glance-v13/other/dist/Glance.app/Contents/MacOS/",
            output
        ),
        None
    );
}

#[test]
fn the_one_user_input_watch_is_in_every_stage_environment() {
    // Hidden work runs at background priority and away work at normal priority. Both are stage
    // processes, so both must receive the one detector's file; the `nice` branch must not be a
    // quiet second environment that forgets it.
    for priority in [Priority::Normal, Priority::Background] {
        assert_eq!(
            watch_seen_by_a_stage(priority),
            "/tmp/opencode/glance-user-input-watch.jsonl",
            "{priority:?} stage did not receive the live user-input watch"
        );
    }
}

fn watch_seen_by_a_stage(priority: Priority) -> String {
    let mut executor = fixture_executor(host(HostOs::Linux));
    executor.set_user_input_watch(Path::new("/tmp/opencode/glance-user-input-watch.jsonl"));
    let resolved = executor.resolve(&[], &BTreeMap::new()).expect("resolve");
    assert!(
        resolved
            .iter()
            .all(|input| !input.key.contains("GLANCE_USER_INPUT_WATCH")),
        "the per-run watch must stay out of the stage key: {resolved:?}"
    );
    let handle = executor
        .start(
            &shell("printf '%s' \"${GLANCE_USER_INPUT_WATCH:-}\""),
            priority,
        )
        .expect("start");
    loop {
        match executor.poll(&handle).expect("poll") {
            Poll::Running => sleep(Duration::from_millis(5)),
            Poll::Finished(status) => {
                assert!(status.is_success());
                break;
            }
        }
    }
    let output = executor.output(&handle).expect("output");
    executor.cleanup_all().expect("cleanup");
    output
}

/// A guard whose listen-only detector is alive and whose watch file exists, like the real
/// adapter. The runner only hands a stage the file when it can see it.
struct CreatingGuard {
    inner: ScriptedGuard,
    watch: Option<PathBuf>,
}

impl CreatingGuard {
    fn new() -> Self {
        Self {
            inner: ScriptedGuard::healthy(),
            watch: None,
        }
    }
}

impl Guard for CreatingGuard {
    fn sample(&mut self, sample: GuardSample) -> Result<GuardSnapshot, GuardError> {
        self.inner.sample(sample)
    }

    fn start_user_input(&mut self, watch: &Path) -> Result<(), GuardError> {
        std::fs::write(watch, b"").map_err(|error| {
            GuardError::new(format!(
                "create the detector file {}: {error}",
                watch.display()
            ))
        })?;
        self.watch = Some(watch.to_path_buf());
        Ok(())
    }

    fn user_input_watch(&self) -> Option<&Path> {
        self.watch.as_deref()
    }

    fn user_input_alive(&mut self) -> bool {
        true
    }
}

fn hidden_stage_that_records_the_watch(
    id: &str,
    group: StageGroup,
    out: &Path,
) -> glance_gate::stage::Stage {
    let mut item = stage(id, Tier::Hidden, Phase::Normal, 5, 100);
    item.group = group;
    item.starts_session = false;
    item.action = Action::Command {
        command: CommandSpec {
            program: "/bin/sh".to_owned(),
            args: vec![
                "-c".to_owned(),
                format!(
                    "printf '%s' \"${{GLANCE_USER_INPUT_WATCH:-}}\" > '{}'",
                    out.display()
                ),
            ],
            env: BTreeMap::new(),
            cwd: None,
        },
    };
    item
}

#[test]
fn a_hidden_run_hands_the_live_watch_to_hidden_stages_and_the_soak() {
    // The runner starts exactly one detector for a hidden run. Before this fix, hidden stages
    // took the `nice` branch, which never received the file, so no real hidden stage or soak
    // could ever read it. Run the real ProcessExecutor through run_with_lanes.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!(
        "glance-gate-hidden-watch-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).expect("temp root");
    let hidden_out = root.join("hidden-stage-watch.txt");
    let soak_out = root.join("soak-watch.txt");
    let host = host_with(root.clone(), PathBuf::from("/Users/test"), HostOs::Linux);
    let plan = Plan {
        schema: SCHEMA_VERSION,
        run_id: "hidden-watch".to_owned(),
        mode: Mode::Hidden,
        host: host.clone(),
        away_approved: false,
        approval: None,
        out_dir: None,
        artifact_dirs: Vec::new(),
        preflight: Vec::new(),
        stages: vec![
            PlannedStage {
                sequence: 1,
                stage: hidden_stage_that_records_the_watch(
                    "settings.hidden",
                    StageGroup::HiddenGate,
                    &hidden_out,
                ),
            },
            PlannedStage {
                sequence: 2,
                stage: hidden_stage_that_records_the_watch(
                    "soak.chained-10",
                    StageGroup::Soak,
                    &soak_out,
                ),
            },
        ],
        deferred: Vec::new(),
        lanes: 1,
        session_slots: 1,
    };
    let expected = root
        .join("target/glance-gate/watch")
        .join("user-input-hidden-watch.jsonl");
    let mut executor = fixture_executor(host);
    let mut clock = SystemClock::new();
    let mut guard = CreatingGuard::new();
    let mut journal = VecJournal::default();

    let report = run_with_lanes(
        &plan,
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
        RunOptions::default(),
        ScheduleOptions::default(),
    );

    assert_eq!(report.exit_code, 0, "{:#?}", report.verdict);
    assert_eq!(
        guard.watch.as_deref(),
        Some(expected.as_path()),
        "the run did not start the one user-input detector"
    );
    assert!(
        expected.is_file(),
        "the detector file the run passed does not exist"
    );
    assert!(
        !root
            .join("target/glance-gate/user-input-hidden-watch.jsonl")
            .exists(),
        "the watch file must not sit directly in the journal directory"
    );
    for (name, path) in [("hidden stage", &hidden_out), ("soak", &soak_out)] {
        let seen = std::fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("{name} did not run: {error}"));
        assert_eq!(
            seen,
            expected.to_string_lossy(),
            "{name} saw a different user-input watch"
        );
    }
    executor.cleanup_all().expect("cleanup");
    drop(std::fs::remove_dir_all(&root));
}
