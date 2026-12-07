#![cfg(unix)]

use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[test]
fn a_sigterm_to_the_runner_leaves_no_child_behind() {
    let temp = std::env::temp_dir().join(format!(
        "glance-gate-signal-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&temp).expect("temp dir");
    let pid_file = temp.join("child.pid");
    let mut fixture = Command::new(env!("CARGO_BIN_EXE_glance-gate-signal-fixture"))
        .arg(&temp)
        .arg(&pid_file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn fixture");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !pid_file.exists() && Instant::now() < deadline {
        sleep(Duration::from_millis(20));
    }
    let child_pid: i32 = std::fs::read_to_string(&pid_file)
        .expect("fixture wrote its child pid")
        .trim()
        .parse()
        .expect("pid");
    let fixture_pid = fixture.id();
    assert!(
        Command::new("/bin/kill")
            .args(["-TERM", &fixture_pid.to_string()])
            .status()
            .expect("send SIGTERM")
            .success()
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = fixture.try_wait().expect("wait fixture") {
            break status;
        }
        assert!(Instant::now() < deadline, "fixture did not exit on SIGTERM");
        sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "fixture exit: {status}");
    let alive = Command::new("/bin/kill")
        .args(["-0", &child_pid.to_string()])
        .status()
        .expect("kill -0");
    assert!(
        !alive.success(),
        "child {child_pid} survived the runner's SIGTERM cleanup"
    );
    let _removed = std::fs::remove_dir_all(&temp);
}
