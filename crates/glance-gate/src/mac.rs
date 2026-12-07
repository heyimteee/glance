//! macOS guard adapter. Parsing is pure and fixture-tested; the adapter only runs commands and
//! reads their output. It fails closed.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use crate::guard::{DeviceUse, Guard, GuardError, GuardSample, GuardSnapshot, WatcherHealth};

/// Parse `pgrep -f Discord.app/Contents/`: exit 0 is running, exit 1 is not running, anything
/// else is an error that blocks the stage.
pub fn parse_pgrep(code: Option<i32>, stdout: &str) -> Result<Option<u32>, GuardError> {
    match code {
        Some(0) => stdout
            .lines()
            .find_map(|line| line.trim().parse::<u32>().ok())
            .map(Some)
            .ok_or_else(|| GuardError::new("pgrep exited 0 without a pid")),
        Some(1) => Ok(None),
        other => Err(GuardError::new(format!(
            "pgrep failed with exit {}",
            other.map_or_else(|| "signal".to_owned(), |code| code.to_string())
        ))),
    }
}

/// Parse `pmset -g assertions`. A failure (None) is unknown for both devices.
pub fn parse_pmset(output: Option<&str>) -> (DeviceUse, DeviceUse) {
    let Some(output) = output else {
        return (DeviceUse::Unknown, DeviceUse::Unknown);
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
    (microphone, camera)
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

/// Parse `HIDIdleTime` in nanoseconds.
pub fn parse_hid_idle(output: Option<&str>) -> Option<u64> {
    let output = output?;
    let marker = "\"HIDIdleTime\" = ";
    let start = output.find(marker)? + marker.len();
    output[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

pub struct SystemGuard {
    root: PathBuf,
    watcher_dir: PathBuf,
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
        let detector_file = std::env::temp_dir().join(format!(
            "glance-gate-user-input-{}.jsonl",
            std::process::id()
        ));
        Self {
            root,
            watcher_dir,
            detector: None,
            detector_file,
            detector_offset: 0,
        }
    }

    fn watcher(&self) -> WatcherHealth {
        watcher_health(&self.watcher_dir)
    }

    fn discord(&self) -> Result<Option<u32>, GuardError> {
        let output = Command::new("/usr/bin/pgrep")
            .args(["-f", "Discord.app/Contents/"])
            .output()
            .map_err(|error| GuardError::new(format!("pgrep: {error}")))?;
        parse_pgrep(
            output.status.code(),
            &String::from_utf8_lossy(&output.stdout),
        )
    }

    fn devices(&self) -> (DeviceUse, DeviceUse) {
        let output = Command::new("/usr/bin/pmset")
            .args(["-g", "assertions"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned());
        parse_pmset(output.as_deref())
    }

    fn screen_locked(&self) -> bool {
        let output = Command::new("/usr/sbin/ioreg")
            .args(["-n", "Root", "-d", "1"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned());
        parse_screen_lock(output.as_deref())
    }

    fn hid_idle(&self) -> Result<u64, GuardError> {
        let output = Command::new("/usr/sbin/ioreg")
            .args(["-c", "IOHIDSystem", "-r", "-d", "1"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned());
        parse_hid_idle(output.as_deref()).ok_or_else(|| GuardError::new("cannot read HIDIdleTime"))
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

impl Guard for SystemGuard {
    fn sample(&mut self, sample: GuardSample) -> Result<GuardSnapshot, GuardError> {
        let watcher = self.watcher();
        match sample {
            GuardSample::HiddenWatch => Ok(GuardSnapshot {
                discord_process: None,
                microphone: DeviceUse::Idle,
                camera: DeviceUse::Idle,
                screen_locked: false,
                real_input_since_last: false,
                hidden_watcher: watcher,
                hid_idle: None,
            }),
            GuardSample::HiddenStart => {
                let (microphone, camera) = self.devices();
                Ok(GuardSnapshot {
                    discord_process: self.discord()?,
                    microphone,
                    camera,
                    screen_locked: self.screen_locked(),
                    real_input_since_last: false,
                    hidden_watcher: watcher,
                    hid_idle: Some(self.hid_idle()?),
                })
            }
            GuardSample::HiddenEnd => Ok(GuardSnapshot {
                discord_process: None,
                microphone: DeviceUse::Idle,
                camera: DeviceUse::Idle,
                screen_locked: false,
                real_input_since_last: false,
                hidden_watcher: watcher,
                hid_idle: Some(self.hid_idle()?),
            }),
            GuardSample::Visible => {
                let (microphone, camera) = self.devices();
                let real_input = self.real_input()?;
                Ok(GuardSnapshot {
                    discord_process: self.discord()?,
                    microphone,
                    camera,
                    screen_locked: self.screen_locked(),
                    real_input_since_last: real_input,
                    hidden_watcher: watcher,
                    hid_idle: None,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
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
        assert!(
            !guard.real_input().expect("second sample"),
            "the offset persisted; the same line is not reported twice"
        );
        let _ = std::fs::remove_dir_all(&guard.root);
    }
}
