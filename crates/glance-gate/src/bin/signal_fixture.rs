//! Test-only child that installs the real signal handlers, starts a process tree and cleans up
//! on SIGTERM. The integration test sends the signal and checks that nothing outlives it.

use std::collections::BTreeMap;
use std::path::PathBuf;

use glance_gate::executor::{Executor, Priority, StopMode};
use glance_gate::plan::Host;
use glance_gate::process::ProcessExecutor;
use glance_gate::stage::CommandSpec;

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().expect("root"));
    let pid_file = PathBuf::from(args.next().expect("pid file"));
    let mut host = Host::for_repo(root.clone());
    host.root = root;
    let mut executor = ProcessExecutor::new(host);
    let command = CommandSpec {
        program: "/bin/sh".to_owned(),
        args: vec![
            "-c".to_owned(),
            "trap 'exit 0' TERM; while :; do sleep 0.05; done".to_owned(),
        ],
        env: BTreeMap::new(),
        cwd: None,
    };
    let handle = executor.start(&command, Priority::Normal).expect("start");
    std::fs::write(&pid_file, handle.pid.to_string()).expect("pid file");
    loop {
        if let Some(interrupt) = executor.interrupted() {
            let _stopped = executor.stop(&handle, StopMode::ProcessGroup);
            let _cleaned = executor.cleanup_all();
            eprintln!("interrupted {}", interrupt.name());
            std::process::exit(0);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
