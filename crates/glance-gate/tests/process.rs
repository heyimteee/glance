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
