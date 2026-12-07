//! The user's own Glance, as a small seam. The away runner only needs to know whether a
//! production Glance is running from `/Applications`, ask it to quit politely, and reopen it in
//! the background. Tests use a fake; the macOS adapter records the exact pid and never sends a
//! kill signal.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::plan::AwayApproval;
use crate::stage::CommandSpec;

/// The production app path the shell scripts refuse to drive.
pub const PRODUCTION_PREFIX: &str = "/Applications/";

/// A running Glance instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningUserGlance {
    pub pid: u32,
    pub executable: PathBuf,
}

impl RunningUserGlance {
    pub fn runs_from_applications(&self) -> bool {
        self.executable
            .to_string_lossy()
            .starts_with(PRODUCTION_PREFIX)
    }

    /// `/Applications/Glance.app`, derived from the executable path. Used for the background
    /// reopen, so the exact app that was quit is the one that comes back.
    pub fn app_bundle(&self) -> Option<PathBuf> {
        let text = self.executable.to_string_lossy();
        let marker = "/Contents/MacOS/";
        let index = text.find(marker)?;
        Some(PathBuf::from(&text[..index]))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UserGlanceState {
    NotRunning,
    Running(RunningUserGlance),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserGlancePlan {
    /// The app was not running, or is not the production app; leave it alone.
    Leave,
    /// The production app is running and the approval allows quitting it.
    QuitAndReopen,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserGlanceError {
    pub message: String,
    /// True for an environment refusal (the user's app is in the way); false for a harness
    /// problem (our quit/reopen command failed).
    pub environment: bool,
}

impl UserGlanceError {
    pub fn environment(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            environment: true,
        }
    }

    pub fn harness(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            environment: false,
        }
    }
}

impl std::fmt::Display for UserGlanceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for UserGlanceError {}

/// The policy, pure: a production Glance is refused unless the typed approval explicitly allows
/// quitting it. A dev build or a not-running Glance is never touched.
pub fn plan_user_glance(
    state: &UserGlanceState,
    approval: &AwayApproval,
) -> Result<UserGlancePlan, UserGlanceError> {
    let UserGlanceState::Running(running) = state else {
        return Ok(UserGlancePlan::Leave);
    };
    if !running.runs_from_applications() {
        return Ok(UserGlancePlan::Leave);
    }
    if !approval.allows_quitting_user_glance() {
        return Err(UserGlanceError::environment(format!(
            "the user's Glance is running from {} (pid {}); the typed approval does not allow \
             quitting it",
            running.executable.display(),
            running.pid
        )));
    }
    Ok(UserGlancePlan::QuitAndReopen)
}

/// The exact command the macOS adapter sends. It is an Apple event (`quit`), never a kill.
pub fn quit_command(running: &RunningUserGlance) -> CommandSpec {
    let _ = running;
    CommandSpec::new("/usr/bin/osascript")
        .arg("-e")
        .arg("tell application id \"com.heyimteee.glance\" to quit")
}

/// Reopen the exact app bundle in the background (`-g`), without taking focus.
pub fn reopen_command(running: &RunningUserGlance) -> CommandSpec {
    let app = running
        .app_bundle()
        .unwrap_or_else(|| PathBuf::from("/Applications/Glance.app"));
    CommandSpec::new("/usr/bin/open")
        .arg("-g")
        .arg("-a")
        .arg(app.to_string_lossy().into_owned())
}

/// The user-app seam. `inspect` is read-only; `quit` and `reopen` act only on the instance
/// `inspect` returned.
pub trait UserGlance {
    fn inspect(&mut self) -> Result<UserGlanceState, UserGlanceError>;
    fn quit(&mut self, running: &RunningUserGlance) -> Result<(), UserGlanceError>;
    fn reopen(&mut self, running: &RunningUserGlance) -> Result<(), UserGlanceError>;
}

/// The macOS adapter. It finds the production executable by an exact command path, asks that
/// app to quit, waits for the exact pid to exit, and reopens the same app bundle in the
/// background. It never calls `kill` with a terminating signal.
pub struct SystemUserGlance {
    app_path: PathBuf,
    quit_timeout_ms: u64,
}

impl SystemUserGlance {
    pub fn new() -> Self {
        let app_path = std::env::var_os("GLANCE_USER_APP")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/Applications/Glance.app"));
        Self {
            app_path,
            quit_timeout_ms: 6_000,
        }
    }

    pub fn with_quit_timeout(mut self, milliseconds: u64) -> Self {
        self.quit_timeout_ms = milliseconds;
        self
    }

    fn executable(&self) -> PathBuf {
        self.app_path.join("Contents/MacOS/Glance")
    }
}

impl Default for SystemUserGlance {
    fn default() -> Self {
        Self::new()
    }
}

impl UserGlance for SystemUserGlance {
    fn inspect(&mut self) -> Result<UserGlanceState, UserGlanceError> {
        let output = Command::new("/bin/ps")
            .args(["-axo", "pid=,command="])
            .output()
            .map_err(|error| UserGlanceError::harness(format!("ps: {error}")))?;
        if !output.status.success() {
            return Err(UserGlanceError::harness("ps failed"));
        }
        Ok(parse_running_glance(
            &String::from_utf8_lossy(&output.stdout),
            &self.executable(),
        ))
    }

    fn quit(&mut self, running: &RunningUserGlance) -> Result<(), UserGlanceError> {
        let command = quit_command(running);
        let status = Command::new(&command.program)
            .args(&command.args)
            .status()
            .map_err(|error| UserGlanceError::harness(format!("quit request: {error}")))?;
        if !status.success() {
            return Err(UserGlanceError::harness(
                "the polite quit request failed; the app was not killed",
            ));
        }
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(self.quit_timeout_ms);
        while std::time::Instant::now() < deadline {
            if !pid_alive(running.pid) {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Err(UserGlanceError::environment(format!(
            "Glance pid {} did not quit within {} ms; it was not killed",
            running.pid, self.quit_timeout_ms
        )))
    }

    fn reopen(&mut self, running: &RunningUserGlance) -> Result<(), UserGlanceError> {
        let command = reopen_command(running);
        let status = Command::new(&command.program)
            .args(&command.args)
            .status()
            .map_err(|error| UserGlanceError::harness(format!("reopen: {error}")))?;
        if !status.success() {
            return Err(UserGlanceError::harness(format!(
                "could not reopen {}",
                running.executable.display()
            )));
        }
        Ok(())
    }
}

/// Find the exact production executable in `ps -axo pid=,command=` output. The first token is
/// the executable; arguments are ignored.
pub fn parse_running_glance(output: &str, expected: &Path) -> UserGlanceState {
    let expected = expected.to_string_lossy();
    for line in output.lines() {
        let line = line.trim_start();
        let Some((pid, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let Ok(pid) = pid.parse::<u32>() else {
            continue;
        };
        let executable = rest.split_whitespace().next().unwrap_or_default();
        if executable == expected {
            return UserGlanceState::Running(RunningUserGlance {
                pid,
                executable: PathBuf::from(executable),
            });
        }
    }
    UserGlanceState::NotRunning
}

/// `kill(pid, 0)` only checks existence; it delivers no signal.
#[allow(unsafe_code)]
fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 performs only existence/permission checking and has no handler.
    pid > 1 && unsafe { libc::kill(pid, 0) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_process_parser_matches_only_the_exact_production_executable() {
        let output = "  12 /Applications/Glance.app/Contents/MacOS/Glance --flag\n\
                      13 /Users/teee/dev/glance/dist/Glance.app/Contents/MacOS/Glance\n";
        assert_eq!(
            parse_running_glance(
                output,
                Path::new("/Applications/Glance.app/Contents/MacOS/Glance")
            ),
            UserGlanceState::Running(RunningUserGlance {
                pid: 12,
                executable: PathBuf::from("/Applications/Glance.app/Contents/MacOS/Glance"),
            })
        );
    }

    #[test]
    fn the_reopen_target_is_the_app_that_was_quit() {
        let running = RunningUserGlance {
            pid: 1,
            executable: PathBuf::from("/Applications/Glance.app/Contents/MacOS/Glance"),
        };
        assert_eq!(
            running.app_bundle(),
            Some(PathBuf::from("/Applications/Glance.app"))
        );
        assert_eq!(
            reopen_command(&running).args,
            vec!["-g", "-a", "/Applications/Glance.app"]
        );
    }
}
