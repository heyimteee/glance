//! The user's own Glance, as a small seam. The away runner only needs to know whether a
//! production Glance is running from `/Applications`, ask it to quit politely, and reopen it in
//! the background. Tests use a fake; the macOS adapter records the exact pid and never sends a
//! kill signal.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::plan::AwayApproval;
use crate::rehearse::facts::Fact;
use crate::stage::CommandSpec;

/// The production app path the shell scripts refuse to drive.
pub const PRODUCTION_PREFIX: &str = "/Applications/";

/// The configured user-app bundle: `$GLANCE_USER_APP` when set and non-empty, else the
/// production `/Applications/Glance.app`. Tests point it at a temporary Applications tree.
pub fn configured_app_path() -> PathBuf {
    match std::env::var_os("GLANCE_USER_APP") {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => PathBuf::from("/Applications/Glance.app"),
    }
}

/// The `Contents/MacOS` directory for a bundle path, a `Contents/MacOS` path, or (legacy
/// callers) a full executable path directly inside `Contents/MacOS`.
fn macos_dir_for(path: &Path) -> PathBuf {
    if path.file_name().is_some_and(|name| name == "MacOS") {
        return path.to_path_buf();
    }
    if let Some(parent) = path.parent()
        && parent.file_name().is_some_and(|name| name == "MacOS")
    {
        return parent.to_path_buf();
    }
    path.join("Contents/MacOS")
}

/// True when `executable` is a single-component executable directly inside
/// `{app}/Contents/MacOS` — any name (`Glance`, `GlanceProduction`, whatever
/// `CFBundleExecutable` names), never a subdirectory and never a sibling bundle.
pub fn is_direct_bundle_executable(executable: &Path, app: &Path) -> bool {
    let macos = macos_dir_for(app);
    executable
        .parent()
        .is_some_and(|parent| parent == macos.as_path())
        && executable.file_name().is_some_and(|name| !name.is_empty())
}

/// True when a `ps` command string's first token (its executable; arguments are ignored) is a
/// direct bundle executable of `app`.
pub fn command_runs_bundle_executable(command: &str, app: &Path) -> bool {
    let Some(executable) = command.split_whitespace().next() else {
        return false;
    };
    is_direct_bundle_executable(Path::new(executable), app)
}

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

/// The compiled `NSRunningApplication` helper. It asks the exact pid to terminate and never
/// uses a signal or a pattern. The lead's morning script uses the same method instead of an
/// Apple event, because `osascript` can raise an Automation prompt.
pub fn quit_helper_path() -> PathBuf {
    std::env::var_os("GLANCE_GATE_QUIT_HELPER")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join("dev/glance-v13/hidden-watch/quit-glance")
        })
}

/// The exact command the macOS adapter sends: the helper and the inspected pid, nothing else.
/// There is deliberately no fallback to `osascript` or a signal.
pub fn quit_command(running: &RunningUserGlance) -> CommandSpec {
    CommandSpec::new(quit_helper_path().to_string_lossy().into_owned()).arg(running.pid.to_string())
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

/// The macOS adapter. It finds the production executable as a direct child of the configured
/// bundle's `Contents/MacOS` (preferring the bundle's `CFBundleExecutable` name when its plist
/// is readable), asks that app to quit, waits for the exact pid to exit, and reopens the same
/// app bundle in the background. It never calls `kill` with a terminating signal.
pub struct SystemUserGlance {
    app_path: PathBuf,
    helper: PathBuf,
    quit_timeout_ms: u64,
    quit_settle_ms: u64,
    command_timeout_ms: u64,
}

impl SystemUserGlance {
    pub fn new() -> Self {
        let app_path = configured_app_path();
        Self {
            app_path,
            helper: quit_helper_path(),
            quit_timeout_ms: 15_000,
            quit_settle_ms: 5_000,
            command_timeout_ms: 5_000,
        }
    }

    /// Use the quit helper the preparation step compiled, instead of the default path.
    pub fn with_helper(helper: impl Into<PathBuf>) -> Self {
        Self {
            helper: helper.into(),
            ..Self::new()
        }
    }

    /// The bundle's `CFBundleExecutable`, best-effort: a missing/unreadable plist (Linux, tests)
    /// yields `None` and matching falls back to any direct child. Never an error.
    fn bundle_executable_name(&self) -> Option<String> {
        match crate::rehearse::facts::bundle_executable(&self.app_path) {
            Fact::Known(name)
                if !name.is_empty()
                    && Path::new(&name)
                        .file_name()
                        .is_some_and(|file| file == name.as_str()) =>
            {
                Some(name)
            }
            _ => None,
        }
    }
}

impl Default for SystemUserGlance {
    fn default() -> Self {
        Self::new()
    }
}

impl UserGlance for SystemUserGlance {
    fn inspect(&mut self) -> Result<UserGlanceState, UserGlanceError> {
        // Only this account's processes: a Glance in another macOS session (the console user's,
        // seen from a Stage test account) is not this run's to quit, and could not be signalled.
        // On the console the user's Glance runs under this same uid, so nothing changes there.
        #[allow(unsafe_code)]
        // SAFETY: getuid has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() };
        let output = bounded_output(
            "/bin/ps",
            &[
                "-x".to_owned(),
                "-U".to_owned(),
                uid.to_string(),
                "-o".to_owned(),
                "pid=,command=".to_owned(),
            ],
            self.command_timeout_ms,
        )?;
        if !output.status.success() {
            return Err(UserGlanceError::harness("ps failed"));
        }
        Ok(parse_running_glance_preferred(
            &String::from_utf8_lossy(&output.stdout),
            &self.app_path,
            self.bundle_executable_name().as_deref(),
        ))
    }

    fn quit(&mut self, running: &RunningUserGlance) -> Result<(), UserGlanceError> {
        let mut command = quit_command(running);
        command.program = self.helper.to_string_lossy().into_owned();
        let request = bounded_output(&command.program, &command.args, self.command_timeout_ms);
        // Wait for the exact pid even when osascript returned non-zero: the quit request can
        // still have been delivered, and a slow quit must not lose the user's app.
        let mut deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(self.quit_timeout_ms);
        loop {
            while std::time::Instant::now() < deadline {
                if !pid_alive(running.pid) {
                    return match request {
                        Ok(output) if output.status.success() => Ok(()),
                        _ => Err(UserGlanceError::harness(
                            "the polite quit request failed but Glance has exited",
                        )),
                    };
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            // The first deadline is the normal quit wait. A late quit gets one bounded settle
            // window so an app that exits at 16 s still comes back, then we stop checking.
            if self.quit_settle_ms == 0 {
                break;
            }
            deadline =
                std::time::Instant::now() + std::time::Duration::from_millis(self.quit_settle_ms);
            self.quit_settle_ms = 0;
        }
        match request {
            Ok(output) if output.status.success() => Err(UserGlanceError::environment(format!(
                "Glance pid {} did not quit within {} ms; it was not killed",
                running.pid, self.quit_timeout_ms
            ))),
            _ => Err(UserGlanceError::environment(format!(
                "the polite quit request failed and Glance pid {} is still running; it was not killed",
                running.pid
            ))),
        }
    }

    fn reopen(&mut self, running: &RunningUserGlance) -> Result<(), UserGlanceError> {
        let command = reopen_command(running);
        let output = bounded_output(&command.program, &command.args, self.command_timeout_ms)?;
        if !output.status.success() {
            return Err(UserGlanceError::harness(format!(
                "could not reopen {}",
                running.executable.display()
            )));
        }
        Ok(())
    }
}

/// The outcome of the one restore attempt after a quit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreOutcome {
    /// True only when Glance is running from the inspected path at the end.
    pub ok: bool,
    /// True when this restore issued a reopen.
    pub reopened: bool,
    pub note: String,
}

/// Owns the reopen obligation. Once `quit` has been attempted, every exit path must end with
/// Glance running: the normal path calls [`Self::restore`] and a panic unwinds through Drop.
pub struct UserGlanceGuard<'a> {
    user: &'a mut dyn UserGlance,
    running: RunningUserGlance,
    quit_attempted: bool,
    finished: bool,
}

impl<'a> UserGlanceGuard<'a> {
    pub fn new(user: &'a mut dyn UserGlance, running: RunningUserGlance) -> Self {
        Self {
            user,
            running,
            quit_attempted: false,
            finished: false,
        }
    }

    /// Send the quit request and remember that the app must be restored whatever it returns.
    pub fn quit(&mut self) -> Result<(), UserGlanceError> {
        self.quit_attempted = true;
        self.user.quit(&self.running)
    }

    /// Reopen if the app is gone; leave it alone if it is still running. Then verify with a
    /// bounded inspect that the app running from the recorded path is the one that came back.
    pub fn restore(&mut self) -> RestoreOutcome {
        if !self.quit_attempted {
            return RestoreOutcome {
                ok: true,
                reopened: false,
                note: "no quit request was sent; the user's Glance was not touched".to_owned(),
            };
        }
        match self.user.inspect() {
            Ok(UserGlanceState::NotRunning) => match self.user.reopen(&self.running) {
                Ok(()) => match self.user.inspect() {
                    Ok(UserGlanceState::Running(running))
                        if running.executable == self.running.executable =>
                    {
                        RestoreOutcome {
                            ok: true,
                            reopened: true,
                            note: format!(
                                "reopened {} in the background; inspect confirms the same path (pid {})",
                                running.executable.display(),
                                running.pid
                            ),
                        }
                    }
                    Ok(UserGlanceState::Running(running)) => RestoreOutcome {
                        ok: false,
                        reopened: true,
                        note: format!(
                            "reopened, but inspect found {} instead of {}; the report cannot claim the user's Glance is back",
                            running.executable.display(),
                            self.running.executable.display()
                        ),
                    },
                    Ok(UserGlanceState::NotRunning) => RestoreOutcome {
                        ok: false,
                        reopened: true,
                        note: format!(
                            "reopened {} but inspect does not see it running",
                            self.running.executable.display()
                        ),
                    },
                    Err(error) => RestoreOutcome {
                        ok: false,
                        reopened: true,
                        note: format!(
                            "reopened {} but inspect failed: {error}; the report cannot claim it is back",
                            self.running.executable.display()
                        ),
                    },
                },
                Err(error) => RestoreOutcome {
                    ok: false,
                    reopened: false,
                    note: format!(
                        "Glance was gone and could not be reopened: {error}; the user's app is not running"
                    ),
                },
            },
            Ok(UserGlanceState::Running(running))
                if running.executable == self.running.executable =>
            {
                RestoreOutcome {
                    ok: true,
                    reopened: false,
                    note: format!(
                        "Glance is still running from {} (pid {}); left alone, no reopen event",
                        running.executable.display(),
                        running.pid
                    ),
                }
            }
            Ok(UserGlanceState::Running(running)) => RestoreOutcome {
                ok: false,
                reopened: false,
                note: format!(
                    "a different Glance is running from {} (pid {}); not reopened",
                    running.executable.display(),
                    running.pid
                ),
            },
            Err(error) => RestoreOutcome {
                ok: false,
                reopened: false,
                note: format!(
                    "could not inspect after the quit request: {error}; not reopened because a launch event on a running app can show a window"
                ),
            },
        }
    }

    /// The normal path has finished; a later Drop must not restore a second time.
    pub fn disarm(&mut self) {
        self.finished = true;
    }
}

impl Drop for UserGlanceGuard<'_> {
    fn drop(&mut self) {
        if self.quit_attempted && !self.finished {
            let _ = self.restore();
        }
    }
}

fn bounded_output(
    program: &str,
    args: &[String],
    timeout_ms: u64,
) -> Result<std::process::Output, UserGlanceError> {
    let mut command = Command::new(program);
    command.args(args);
    crate::bounded::output(command, std::time::Duration::from_millis(timeout_ms))
        .map_err(UserGlanceError::harness)
}

/// Find the user's Glance in `ps -axo pid=,command=` output: any single-component executable
/// directly under `{app}/Contents/MacOS`, whatever `CFBundleExecutable` names it. The first
/// token of each line is the executable; arguments are ignored, so a process that merely
/// mentions the bundle path as an argument never matches. `app` may be the bundle path, its
/// `Contents/MacOS` directory, or (legacy callers) a full executable path inside `MacOS`.
/// When several direct children run, the first line wins — quit then targets that one pid
/// only; no multi-instance behaviour is invented.
pub fn parse_running_glance(output: &str, app: &Path) -> UserGlanceState {
    parse_running_glance_preferred(output, app, None)
}

/// [`parse_running_glance`] with a preferred executable name (the bundle's
/// `CFBundleExecutable`): a running direct child with that name wins over earlier lines, and
/// any other direct child still matches when the name is absent or not running.
fn parse_running_glance_preferred(
    output: &str,
    app: &Path,
    preferred: Option<&str>,
) -> UserGlanceState {
    let mut candidates: Vec<RunningUserGlance> = Vec::new();
    for line in output.lines() {
        let line = line.trim_start();
        let Some((pid, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let Ok(pid) = pid.parse::<u32>() else {
            continue;
        };
        let Some(executable) = rest.split_whitespace().next() else {
            continue;
        };
        let executable = PathBuf::from(executable);
        if is_direct_bundle_executable(&executable, app) {
            candidates.push(RunningUserGlance { pid, executable });
        }
    }
    if let Some(name) = preferred
        && let Some(running) = candidates.iter().find(|running| {
            running
                .executable
                .file_name()
                .is_some_and(|file| file == name)
        })
    {
        return UserGlanceState::Running(running.clone());
    }
    match candidates.into_iter().next() {
        Some(running) => UserGlanceState::Running(running),
        None => UserGlanceState::NotRunning,
    }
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
    fn the_quit_helper_is_given_the_exact_pid_and_never_a_script() {
        let running = RunningUserGlance {
            pid: 4242,
            executable: PathBuf::from("/Applications/Glance.app/Contents/MacOS/Glance"),
        };
        let quit = quit_command(&running);
        assert!(!quit.program.contains("osascript"));
        assert!(!quit.args.iter().any(|arg| arg.contains("tell application")));
        assert_eq!(quit.args, vec!["4242"]);
        assert!(quit.program.ends_with("quit-glance"));
    }

    #[test]
    fn the_glance_production_executable_is_the_running_user_glance() {
        // The installed app's executable is whatever CFBundleExecutable names; on the user's
        // machine that is GlanceProduction, not Glance (PID 35449 during v136-rc1-away1).
        let output = " 35449 /Applications/Glance.app/Contents/MacOS/GlanceProduction --flag\n\
                      13 /Users/tristan/dev/glance-v13/phase2/dist/GlanceProduction.app/Contents/MacOS/GlanceProduction\n";
        let state = parse_running_glance(output, Path::new("/Applications/Glance.app"));
        assert_eq!(
            state,
            UserGlanceState::Running(RunningUserGlance {
                pid: 35449,
                executable: PathBuf::from(
                    "/Applications/Glance.app/Contents/MacOS/GlanceProduction"
                ),
            })
        );
        let UserGlanceState::Running(running) = &state else {
            panic!("GlanceProduction is running");
        };
        assert_eq!(
            running.app_bundle(),
            Some(PathBuf::from("/Applications/Glance.app"))
        );
        assert_eq!(quit_command(running).args, vec!["35449"]);
        assert_eq!(
            reopen_command(running).args,
            vec!["-g", "-a", "/Applications/Glance.app"]
        );
        let allowed = AwayApproval::new_at("the user said away", 1_766_000_000_000)
            .expect("approval")
            .allowing_quitting_user_glance();
        assert_eq!(
            plan_user_glance(&state, &allowed).expect("allowed"),
            UserGlancePlan::QuitAndReopen
        );
    }

    #[test]
    fn the_glance_executable_matches_by_bundle_and_by_legacy_executable_argument() {
        let output = " 12 /Applications/Glance.app/Contents/MacOS/Glance\n";
        let expected = UserGlanceState::Running(RunningUserGlance {
            pid: 12,
            executable: PathBuf::from("/Applications/Glance.app/Contents/MacOS/Glance"),
        });
        assert_eq!(
            parse_running_glance(output, Path::new("/Applications/Glance.app")),
            expected
        );
        // Callers that pass the full executable path (the pre-fix convention) keep working.
        assert_eq!(
            parse_running_glance(
                " 35449 /Applications/Glance.app/Contents/MacOS/GlanceProduction\n",
                Path::new("/Applications/Glance.app/Contents/MacOS/Glance")
            ),
            UserGlanceState::Running(RunningUserGlance {
                pid: 35449,
                executable: PathBuf::from(
                    "/Applications/Glance.app/Contents/MacOS/GlanceProduction"
                ),
            })
        );
    }

    #[test]
    fn only_a_direct_child_of_the_configured_bundle_is_the_user_glance() {
        let bundle = Path::new("/tmp/glance-user-app-test/Applications/Glance.app");
        let macos = "/tmp/glance-user-app-test/Applications/Glance.app/Contents/MacOS";
        // A configured (non-/Applications) bundle: any direct child name matches.
        assert_eq!(
            parse_running_glance(&format!(" 42 {macos}/GlanceNext\n"), bundle),
            UserGlanceState::Running(RunningUserGlance {
                pid: 42,
                executable: PathBuf::from(format!("{macos}/GlanceNext")),
            })
        );
        for line in [
            // A dev build outside /Applications is never the user's production app.
            " 7 /Users/tristan/dev/glance-v13/phase2/dist/GlanceProduction.app/Contents/MacOS/GlanceProduction\n"
                .to_owned(),
            // An unrelated app in the same parent directory.
            " 8 /tmp/glance-user-app-test/Applications/Other.app/Contents/MacOS/Other\n".to_owned(),
            // A subdirectory of MacOS is not a direct child.
            format!(" 9 {macos}/sub/GlanceProduction\n"),
            // The bundle named only as another process's argument (first token is the exe).
            format!(" 10 /usr/bin/editor {macos}/GlanceProduction\n"),
            // A sibling whose path merely starts with the bundle's text.
            " 11 /tmp/glance-user-app-test/Applications/Glance.app-evil/Contents/MacOS/GlanceProduction\n"
                .to_owned(),
        ] {
            assert_eq!(
                parse_running_glance(&line, bundle),
                UserGlanceState::NotRunning,
                "{line}"
            );
        }
        assert_eq!(
            parse_running_glance(
                " 7 /Users/tristan/dev/glance-v13/phase2/dist/GlanceProduction.app/Contents/MacOS/GlanceProduction\n",
                Path::new("/Applications/Glance.app")
            ),
            UserGlanceState::NotRunning
        );
    }

    #[test]
    fn the_bundle_executable_name_is_preferred_but_never_required() {
        let output = " 1 /Applications/Glance.app/Contents/MacOS/GlanceProduction\n\
                      2 /Applications/Glance.app/Contents/MacOS/Glance\n";
        let app = Path::new("/Applications/Glance.app");
        // No plist answer: the first direct child wins.
        assert_eq!(
            parse_running_glance_preferred(output, app, None),
            UserGlanceState::Running(RunningUserGlance {
                pid: 1,
                executable: PathBuf::from(
                    "/Applications/Glance.app/Contents/MacOS/GlanceProduction"
                ),
            })
        );
        // The plist names Glance: that process wins over the earlier line.
        assert_eq!(
            parse_running_glance_preferred(output, app, Some("Glance")),
            UserGlanceState::Running(RunningUserGlance {
                pid: 2,
                executable: PathBuf::from("/Applications/Glance.app/Contents/MacOS/Glance"),
            })
        );
        // A name that is not running falls back to the first direct child, never to nothing.
        assert_eq!(
            parse_running_glance_preferred(output, app, Some("GlanceMissing")),
            UserGlanceState::Running(RunningUserGlance {
                pid: 1,
                executable: PathBuf::from(
                    "/Applications/Glance.app/Contents/MacOS/GlanceProduction"
                ),
            })
        );
        assert!(is_direct_bundle_executable(
            Path::new("/Applications/Glance.app/Contents/MacOS/GlanceProduction"),
            app
        ));
        assert!(!is_direct_bundle_executable(
            Path::new("/Applications/Glance.app/Contents/MacOS"),
            app
        ));
        assert!(!command_runs_bundle_executable(
            "/usr/bin/editor /Applications/Glance.app/Contents/MacOS/GlanceProduction",
            app
        ));
        assert!(command_runs_bundle_executable(
            "/Applications/Glance.app/Contents/MacOS/GlanceProduction --flag",
            app
        ));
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
