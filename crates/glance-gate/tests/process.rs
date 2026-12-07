mod support;

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::Duration;

use glance_gate::executor::{Executor, Poll, Priority, ProcessHandle, StopMode};
use glance_gate::plan::HostOs;
use glance_gate::process::ProcessExecutor;
use glance_gate::stage::CommandSpec;

use support::host;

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
    let mut executor = ProcessExecutor::new(host(HostOs::Linux));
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
fn background_priority_requests_nice_19() {
    assert_eq!(glance_gate::process::BACKGROUND_NICE, 19);
}

#[test]
fn background_priority_uses_nice_19() {
    let mut executor = ProcessExecutor::new(host(HostOs::Linux));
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
    let mut executor = ProcessExecutor::new(host(HostOs::Linux));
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
    let mut executor = ProcessExecutor::new(host(HostOs::Linux));
    let unknown = ProcessHandle {
        token: 99_999,
        pid: 1,
        pgid: Some(1),
    };
    assert!(executor.stop(&unknown, StopMode::ExactPid).is_err());
}

#[test]
fn stop_lets_the_shell_trap_run_before_the_group_dies() {
    let mut executor = ProcessExecutor::new(host(HostOs::Linux));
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
    let mut executor = ProcessExecutor::new(host(HostOs::Linux)).with_stop_grace(100);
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
    let mut executor = ProcessExecutor::new(host(HostOs::Linux));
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
    let mut executor = ProcessExecutor::new(host(HostOs::Linux)).with_stop_grace(200);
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
    let mut executor = ProcessExecutor::new(host(HostOs::Linux))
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
