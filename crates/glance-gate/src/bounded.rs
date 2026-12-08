//! Run one short command with a hard deadline and collect its output.
//!
//! The output is read while the command runs: a full `ps` on a real Mac is larger than a pipe
//! holds, so waiting for the exit first would block the command for ever. The command gets its own
//! process group, and only that group is ended at the deadline.

use std::io::Read;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// How long a command may take to end itself after TERM before it gets KILL.
const TERM_GRACE: Duration = Duration::from_millis(500);

pub fn output(mut command: Command, timeout: Duration) -> Result<Output, String> {
    use std::os::unix::process::CommandExt;

    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|error| format!("{program}: {error}"))?;
    let deadline = Instant::now() + timeout;
    let stdout = read_all(child.stdout.take());
    let stderr = read_all(child.stderr.take());
    let collected = until(&stdout, deadline).and_then(|out| Ok((out, until(&stderr, deadline)?)));
    let finished = collected.and_then(|(stdout, stderr)| {
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return Ok(Output {
                        status,
                        stdout,
                        stderr,
                    });
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(None) => return Err("timed out".to_owned()),
                Err(error) => return Err(error.to_string()),
            }
        }
    });
    finished.map_err(|reason| {
        end_group(&mut child);
        format!(
            "{program}: {reason} after {} ms and was ended",
            timeout.as_millis()
        )
    })
}

fn read_all(pipe: Option<impl Read + Send + 'static>) -> Receiver<std::io::Result<Vec<u8>>> {
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = match pipe {
            Some(mut pipe) => pipe.read_to_end(&mut bytes).map(|_| bytes),
            None => Ok(bytes),
        };
        let _receiver_gone = sender.send(result);
    });
    receiver
}

fn until(
    receiver: &Receiver<std::io::Result<Vec<u8>>>,
    deadline: Instant,
) -> Result<Vec<u8>, String> {
    match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(error)) => Err(error.to_string()),
        Err(RecvTimeoutError::Timeout) => Err("timed out".to_owned()),
        Err(RecvTimeoutError::Disconnected) => Err("its output reader stopped".to_owned()),
    }
}

#[allow(unsafe_code)]
fn end_group(child: &mut std::process::Child) {
    let Ok(group) = i32::try_from(child.id()) else {
        return;
    };
    // SAFETY: the group was created for this child alone and the child isn't reaped yet, so the
    // id can't belong to anyone else.
    let signal = |signal| unsafe { libc::kill(-group, signal) };
    signal(libc::SIGTERM);
    let grace = Instant::now() + TERM_GRACE;
    while Instant::now() < grace && signal(0) == 0 && !matches!(child.try_wait(), Ok(Some(_))) {
        std::thread::sleep(Duration::from_millis(10));
    }
    signal(libc::SIGKILL);
    let _reaped = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn output_larger_than_a_pipe_is_collected_in_time() {
        let script = "i=0; while [ $i -lt 4000 ]; do echo 'a line of about sixty characters, like one line of ps output'; i=$((i+1)); done; echo err >&2";
        let output = output(shell(script), Duration::from_secs(5)).expect("output");
        assert!(output.status.success());
        assert!(output.stdout.len() > 200_000, "{}", output.stdout.len());
        assert_eq!(output.stderr, b"err\n");
    }

    #[test]
    fn a_hung_command_and_its_child_are_ended_at_the_deadline() {
        let started = Instant::now();
        let error = output(shell("sleep 30 & wait"), Duration::from_millis(200)).expect_err("hung");
        assert!(error.contains("timed out"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
