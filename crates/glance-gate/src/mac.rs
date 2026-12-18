//! macOS guard adapter. Parsing is pure and fixture-tested; the adapter only runs commands and
//! reads their output. It fails closed.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use crate::guard::{DeviceUse, Guard, GuardError, GuardSample, GuardSnapshot, WatcherHealth};

/// One `pmset -g assertions` reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Assertions {
    pub microphone: DeviceUse,
    pub camera: DeviceUse,
    /// A display-sleep assertion held by another process, which is the morning script's rule
    /// for a playing video. caffeinate's own assertion is ignored.
    pub video_playing: bool,
}

/// Parse `pmset -g assertions`. A failure (None) is unknown for both devices and does not claim
/// a video: only an explicit assertion line does.
pub fn parse_assertions(output: Option<&str>) -> Assertions {
    let Some(output) = output else {
        return Assertions {
            microphone: DeviceUse::Unknown,
            camera: DeviceUse::Unknown,
            video_playing: false,
        };
    };
    let microphone = if output.lines().any(|line| line.contains("audio-in")) {
        DeviceUse::InUse
    } else {
        DeviceUse::Idle
    };
    let camera = if output
        .lines()
        .any(|line| line.contains("cameracaptured-idle"))
    {
        DeviceUse::InUse
    } else {
        DeviceUse::Idle
    };
    let video_playing = output.lines().any(|line| {
        (line.contains("NoDisplaySleepAssertion") || line.contains("PreventUserIdleDisplaySleep"))
            && line.contains("pid ")
            && !line.contains("(caffeinate)")
    });
    Assertions {
        microphone,
        camera,
        video_playing,
    }
}

/// Find Discord in `ps -axo pid=,comm=` output: any app folder whose name starts with
/// `Discord` (stable, PTB, Canary), any command name starting with `Discord`, or the
/// `com.hnc.Discord` bundle id. A helper process is part of the app.
pub fn parse_discord_ps(output: &str) -> Option<u32> {
    for line in output.lines() {
        let line = line.trim_start();
        let Some((pid, command)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let Ok(pid) = pid.parse::<u32>() else {
            continue;
        };
        let command = command.trim();
        let app_folder = command
            .split('/')
            .any(|part| part.starts_with("Discord") && part.ends_with(".app"));
        let name = command.rsplit('/').next().unwrap_or(command);
        let named_discord = name.to_ascii_lowercase().starts_with("discord");
        if app_folder || named_discord || command.contains("com.hnc.Discord") {
            return Some(pid);
        }
    }
    None
}

/// Run one guard probe with a hard 2 s limit. A hang, an error or unreadable output is an
/// error: the caller then blocks the stage instead of guessing.
fn bounded_output(program: &str, args: &[&str]) -> Result<Output, String> {
    let mut command = Command::new(program);
    command.args(args);
    crate::bounded::output(command, Duration::from_secs(2))
}

/// macOS omits `CGSSessionScreenIsLocked` when the screen is unlocked. If the console-users
/// entry is present and the key is absent, the screen is unlocked; `Yes`/`<true/>` is locked;
/// unreadable output is locked.
pub fn parse_screen_lock(output: Option<&str>) -> bool {
    let Some(output) = output else {
        return true;
    };
    if !output.contains("IOConsoleUsers") {
        return true;
    }
    let Some(index) = output.find("CGSSessionScreenIsLocked") else {
        return false;
    };
    // `ioreg` writes `"Key" = Value` at the top level and `"Key"=Value` inside a dictionary.
    // Judge only this key's own value; anything but an explicit "no" is locked.
    let value = output[index + "CGSSessionScreenIsLocked".len()..]
        .trim_start_matches(|c: char| c == '"' || c == '=' || c.is_whitespace());
    !(value.starts_with("No") || value.starts_with("<false/>"))
}

/// The lock state of one account's own session, from `ioreg -n Root -d 1`'s `IOConsoleUsers`
/// (one dictionary per logged-in session). A Stage host judges its own hidden session, not the
/// console's. A missing session or unreadable output is locked.
pub fn parse_session_lock(output: Option<&str>, uid: u32) -> bool {
    let Some(output) = output else {
        return true;
    };
    let Some(users) = output.find("IOConsoleUsers").map(|index| &output[index..]) else {
        return true;
    };
    let needle = format!("\"kCGSSessionUserIDKey\"={uid}");
    for session in users.split('{').skip(1) {
        let session = session.split('}').next().unwrap_or_default();
        let ours = session.split(',').any(|field| field.trim() == needle);
        if ours {
            return parse_screen_lock(Some(&format!("IOConsoleUsers {session}")));
        }
    }
    true
}

pub struct SystemGuard {
    /// A Stage host (a hidden test account, `GLANCE_STAGE=1`): the console user's Discord,
    /// devices, screen lock, playing video and HID input are another session's and cannot be
    /// disturbed by this one, so visible/away samples judge only this session's own lock.
    stage_host: bool,
    root: PathBuf,
    watcher_dir: PathBuf,
    ps: PathBuf,
    pmset: PathBuf,
    ioreg: PathBuf,
    detector: Option<Child>,
    detector_file: PathBuf,
    detector_offset: u64,
}

impl SystemGuard {
    pub fn new(root: PathBuf) -> Self {
        let watcher_dir = std::env::var_os("GLANCE_GATE_HIDDEN_WATCH")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .map(|home| home.join("dev/glance-v13/hidden-watch"))
            })
            .unwrap_or_else(|| PathBuf::from("hidden-watch"));
        Self::with_watcher_dir(root, watcher_dir)
    }

    /// A guard whose watcher directory is explicit, for tests and for a host that names it.
    pub fn with_watcher_dir(root: PathBuf, watcher_dir: PathBuf) -> Self {
        let detector_file = std::env::temp_dir().join(format!(
            "glance-gate-user-input-{}.jsonl",
            std::process::id()
        ));
        Self {
            stage_host: crate::plan::HostProfile::detect() == crate::plan::HostProfile::Stage,
            root,
            watcher_dir,
            ps: PathBuf::from("/bin/ps"),
            pmset: PathBuf::from("/usr/bin/pmset"),
            ioreg: PathBuf::from("/usr/sbin/ioreg"),
            detector: None,
            detector_file,
            detector_offset: 0,
        }
    }

    /// Replace the three system probes. Tests use this to put a Discord process into `ps` and
    /// keep `pmset` quiet without a Mac.
    pub fn with_commands(
        mut self,
        ps: impl Into<PathBuf>,
        pmset: impl Into<PathBuf>,
        ioreg: impl Into<PathBuf>,
    ) -> Self {
        self.ps = ps.into();
        self.pmset = pmset.into();
        self.ioreg = ioreg.into();
        self
    }

    fn watcher(&self) -> WatcherHealth {
        watcher_health(&self.watcher_dir)
    }

    fn discord(&self) -> Result<Option<u32>, GuardError> {
        let output = bounded_output(&self.ps.to_string_lossy(), &["-axo", "pid=,comm="])
            .map_err(GuardError::new)?;
        if !output.status.success() {
            return Err(GuardError::new("ps failed"));
        }
        Ok(parse_discord_ps(&String::from_utf8_lossy(&output.stdout)))
    }

    fn assertions(&self) -> Result<Assertions, GuardError> {
        let output = bounded_output(&self.pmset.to_string_lossy(), &["-g", "assertions"])
            .map_err(GuardError::new)?;
        if !output.status.success() {
            return Err(GuardError::new("pmset failed"));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        if !text.contains("Assertion status") && !text.contains("No assertions") {
            return Err(GuardError::new("unrecognized pmset output"));
        }
        Ok(parse_assertions(Some(&text)))
    }

    fn own_session_locked(&self) -> Result<bool, GuardError> {
        let output = bounded_output(&self.ioreg.to_string_lossy(), &["-n", "Root", "-d", "1"])
            .map_err(GuardError::new)?;
        if !output.status.success() {
            return Err(GuardError::new("ioreg failed"));
        }
        #[allow(unsafe_code)]
        // SAFETY: getuid has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() };
        Ok(parse_session_lock(
            Some(&String::from_utf8_lossy(&output.stdout)),
            uid,
        ))
    }

    fn screen_locked(&self) -> Result<bool, GuardError> {
        let output = bounded_output(&self.ioreg.to_string_lossy(), &["-n", "Root", "-d", "1"])
            .map_err(GuardError::new)?;
        if !output.status.success() {
            return Err(GuardError::new("ioreg failed"));
        }
        Ok(parse_screen_lock(Some(&String::from_utf8_lossy(
            &output.stdout,
        ))))
    }

    fn ensure_detector(&mut self) -> Result<(), GuardError> {
        if let Some(child) = &mut self.detector {
            if child
                .try_wait()
                .map_err(|error| GuardError::new(format!("user-input detector: {error}")))?
                .is_some()
            {
                self.detector = None;
                return Err(GuardError::new("user-input detector died"));
            }
            return Ok(());
        }
        let detector = self
            .root
            .join("tools/vsession/user-input/build/user-input-detect");
        let _created = std::fs::File::create(&self.detector_file)
            .map_err(|error| GuardError::new(format!("user-input file: {error}")))?;
        self.detector_offset = 0;
        let child = Command::new(&detector)
            .arg("--watch-out")
            .arg(&self.detector_file)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .spawn()
            .map_err(|error| {
                GuardError::new(format!(
                    "cannot start user-input detector {}: {error}",
                    detector.display()
                ))
            })?;
        self.detector = Some(child);
        Ok(())
    }

    fn real_input(&mut self) -> Result<bool, GuardError> {
        self.ensure_detector()?;
        let metadata = match std::fs::metadata(&self.detector_file) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => {
                return Err(GuardError::new(format!("user-input file: {error}")));
            }
        };
        if metadata.len() <= self.detector_offset {
            return Ok(false);
        }
        self.detector_offset = metadata.len();
        Ok(true)
    }

    /// The detector counts only while its process runs. A child that has exited (or was never
    /// spawned) leaves the watch file behind; treating the file as proof would excuse a missing
    /// event after the detector died.
    fn detector_alive(&mut self) -> bool {
        let alive = match self.detector.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        };
        if !alive {
            self.detector = None;
        }
        alive
    }
}

impl Drop for SystemGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.detector.take() {
            let _killed = child.kill();
            let _reaped = child.wait();
        }
    }
}

/// The hidden watcher is the directory plus its `watch.pid`; `VIOLATION` wins.
pub fn watcher_health(dir: &std::path::Path) -> WatcherHealth {
    if dir.join("VIOLATION").exists() {
        return WatcherHealth::Violation;
    }
    let Some(pid) = std::fs::read_to_string(dir.join("watch.pid"))
        .ok()
        .and_then(|text| text.trim().parse::<i32>().ok())
    else {
        return WatcherHealth::Missing;
    };
    if pid_alive(pid) {
        WatcherHealth::Healthy
    } else {
        WatcherHealth::Missing
    }
}

/// `kill(pid, 0)` is the no-process check used for the watcher. It is safe: signal 0 performs
/// only existence/permission checking and has no handler.
#[allow(unsafe_code)]
fn pid_alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks existence and permission; it has no handler and does not
    // affect the target process.
    pid > 0 && unsafe { libc::kill(pid, 0) == 0 }
}

impl SystemGuard {
    /// Stop the watcher with its own STOP file and verify the recorded pid exited. A watcher
    /// that does not stop is an environment error: a visible stage must never run beside it.
    pub fn stop_watcher(&mut self) -> Result<(), GuardError> {
        let stop = self.watcher_dir.join("STOP");
        std::fs::write(&stop, b"stop\n")
            .map_err(|error| GuardError::new(format!("write {}: {error}", stop.display())))?;
        let pid_file = self.watcher_dir.join("watch.pid");
        let pid = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|text| text.trim().parse::<i32>().ok());
        let Some(pid) = pid else {
            return Ok(());
        };
        for _ in 0..20 {
            if !pid_alive(pid) {
                // Remove the gone watcher's pid file: a stale pid could later match an unrelated
                // process reusing that macOS PID while visible stages run.
                match std::fs::remove_file(&pid_file) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(GuardError::new(format!(
                            "remove {}: {error}",
                            pid_file.display()
                        )));
                    }
                }
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        Err(GuardError::new(format!(
            "the hidden watcher pid {pid} did not stop within 10 s"
        )))
    }

    /// Remove STOP and start the watcher again if its recorded pid is gone, exactly as the
    /// morning script's exit handler does.
    pub fn restart_watcher(&mut self) -> Result<(), GuardError> {
        let stop = self.watcher_dir.join("STOP");
        match std::fs::remove_file(&stop) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(GuardError::new(format!(
                    "remove {}: {error}",
                    stop.display()
                )));
            }
        }
        let pid = std::fs::read_to_string(self.watcher_dir.join("watch.pid"))
            .ok()
            .and_then(|text| text.trim().parse::<i32>().ok());
        if pid.is_some_and(pid_alive) {
            return Ok(());
        }
        let watcher = self.watcher_dir.join("hidden-watch");
        // The watcher outlives this run: start it in its own directory so it never pins the
        // checkout it was started from (a checkout replace must not orphan its cwd).
        let child = Command::new(&watcher)
            .args(["--interval", "0.1", "--seconds", "43200"])
            .current_dir(&self.watcher_dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .spawn()
            .map_err(|error| {
                GuardError::new(format!(
                    "start the hidden watcher {}: {error}",
                    watcher.display()
                ))
            })?;
        std::fs::write(
            self.watcher_dir.join("watch.pid"),
            format!("{}\n", child.id()),
        )
        .map_err(|error| GuardError::new(format!("write watch.pid: {error}")))?;
        Ok(())
    }
}

impl Guard for SystemGuard {
    fn start_user_input(&mut self, watch: &Path) -> Result<(), GuardError> {
        if self.detector.is_some() {
            return Ok(());
        }
        // The detector creates the watch file itself. Keep the caller's path but make its
        // directory first: a watch file must never force a caller to know the detector's
        // directory layout, and it must never fail with NotFound after the parent was missed.
        crate::journal::ensure_parent(watch)
            .map_err(|error| GuardError::new(format!("user-input file: {error}")))?;
        self.detector_file = watch.to_path_buf();
        self.detector_offset = 0;
        self.ensure_detector()
    }

    fn user_input_watch(&self) -> Option<&Path> {
        self.detector.as_ref().map(|_| self.detector_file.as_path())
    }

    fn user_input_alive(&mut self) -> bool {
        self.detector_alive()
    }

    fn sample(&mut self, sample: GuardSample) -> Result<GuardSnapshot, GuardError> {
        let watcher = self.watcher();
        if self.stage_host
            && matches!(
                sample,
                GuardSample::AwayStart | GuardSample::VisibleStart | GuardSample::Visible
            )
        {
            return Ok(GuardSnapshot {
                discord_process: None,
                microphone: DeviceUse::Idle,
                camera: DeviceUse::Idle,
                screen_locked: self.own_session_locked()?,
                video_playing: false,
                real_input_since_last: false,
                hidden_watcher: watcher,
                hid_idle: None,
            });
        }
        match sample {
            GuardSample::HiddenWatch => Ok(GuardSnapshot {
                discord_process: None,
                microphone: DeviceUse::Idle,
                camera: DeviceUse::Idle,
                screen_locked: false,
                video_playing: false,
                real_input_since_last: false,
                hidden_watcher: watcher,
                hid_idle: None,
            }),
            GuardSample::HiddenStart => {
                let assertions = self.assertions()?;
                Ok(GuardSnapshot {
                    discord_process: self.discord()?,
                    microphone: assertions.microphone,
                    camera: assertions.camera,
                    screen_locked: self.screen_locked()?,
                    video_playing: false,
                    real_input_since_last: false,
                    hidden_watcher: watcher,
                    hid_idle: None,
                })
            }
            GuardSample::HiddenEnd => Ok(GuardSnapshot {
                discord_process: None,
                microphone: DeviceUse::Idle,
                camera: DeviceUse::Idle,
                screen_locked: false,
                video_playing: false,
                real_input_since_last: false,
                hidden_watcher: watcher,
                hid_idle: None,
            }),
            GuardSample::AwayStart | GuardSample::VisibleStart => {
                let assertions = self.assertions()?;
                let real_input = self.real_input()?;
                Ok(GuardSnapshot {
                    discord_process: self.discord()?,
                    microphone: assertions.microphone,
                    camera: assertions.camera,
                    screen_locked: self.screen_locked()?,
                    video_playing: assertions.video_playing,
                    real_input_since_last: real_input,
                    hidden_watcher: watcher,
                    hid_idle: None,
                })
            }
            GuardSample::Visible => {
                // Twice a second, exactly the morning script's in-flight pair: ps and pmset.
                // No ioreg and no second pmset call, so the latency sample is not slowed.
                let assertions = self.assertions()?;
                let real_input = self.real_input()?;
                Ok(GuardSnapshot {
                    discord_process: self.discord()?,
                    microphone: assertions.microphone,
                    camera: assertions.camera,
                    screen_locked: false,
                    video_playing: false,
                    real_input_since_last: real_input,
                    hidden_watcher: watcher,
                    hid_idle: None,
                })
            }
        }
    }

    fn stop_hidden_watcher(&mut self) -> Result<(), GuardError> {
        self.stop_watcher()
    }

    fn restart_hidden_watcher(&mut self) -> Result<(), GuardError> {
        self.restart_watcher()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_stage_session_lock_is_read_from_its_own_console_users_entry() {
        let two = r#"+-o Root  <class IORegistryEntry>
    "IOConsoleLocked" = No
    "IOConsoleUsers" = ({"kCGSSessionOnConsoleKey"=No,"kCGSSessionUserNameKey"="glance-stage","kCGSSessionUserIDKey"=502,"CGSSessionScreenIsLocked"=Yes},{"kCGSSessionOnConsoleKey"=Yes,"kCGSSessionUserNameKey"="tristan","kCGSSessionUserIDKey"=501})"#;
        assert!(super::parse_session_lock(Some(two), 502));
        assert!(!super::parse_session_lock(Some(two), 501));
        assert!(
            super::parse_session_lock(Some(two), 503),
            "a missing session is locked"
        );
        assert!(super::parse_session_lock(None, 502));
    }

    use super::*;
    use std::time::{Duration, Instant};

    fn temp_root() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "glance-gate-mac-guard-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ))
    }

    #[test]
    fn the_detector_stays_alive_and_keeps_its_offset_between_samples() {
        let root = temp_root();
        let detector = root.join("tools/vsession/user-input/build/user-input-detect");
        std::fs::create_dir_all(detector.parent().expect("parent")).expect("dirs");
        std::fs::write(
            &detector,
            "#!/bin/sh\nout=\"$2\"\nprintf '{\"event\":\"first\"}\\n' > \"$out\"\nsleep 30\n",
        )
        .expect("write detector");
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&detector)
                .expect("metadata")
                .permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&detector, permissions).expect("chmod");
        }
        let mut guard = SystemGuard::new(root);
        guard.ensure_detector().expect("start detector");
        let deadline = Instant::now() + Duration::from_secs(2);
        while std::fs::metadata(&guard.detector_file)
            .map(|metadata| metadata.len() == 0)
            .unwrap_or(true)
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(guard.real_input().expect("first sample"), "first line seen");
        assert!(
            guard.ensure_detector().is_ok(),
            "the detector is still alive between stages"
        );
        assert!(guard.user_input_alive(), "a running detector is proof");
        assert!(
            !guard.real_input().expect("second sample"),
            "the offset persisted; the same line is not reported twice"
        );
        drop(std::fs::remove_dir_all(&guard.root));
    }

    #[test]
    fn a_detector_that_exited_is_not_alive_even_with_its_watch_file() {
        let root = temp_root();
        let detector = root.join("tools/vsession/user-input/build/user-input-detect");
        std::fs::create_dir_all(detector.parent().expect("parent")).expect("dirs");
        std::fs::write(&detector, "#!/bin/sh\nexit 0\n").expect("write detector");
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&detector)
                .expect("metadata")
                .permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&detector, permissions).expect("chmod");
        }
        let mut guard = SystemGuard::new(root);
        guard.ensure_detector().expect("start detector");
        assert!(
            guard.detector_file.is_file(),
            "the watch file is created before the detector starts"
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while guard.user_input_alive() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !guard.user_input_alive(),
            "an exited detector cannot vouch for a missing event"
        );
        assert!(
            guard.detector_file.is_file(),
            "the stale watch file still exists; liveness, not the file, is the proof"
        );
        drop(std::fs::remove_dir_all(&guard.root));
    }
}
