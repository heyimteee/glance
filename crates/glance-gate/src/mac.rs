//! Thin macOS guard adapter. It reads only what the safety policy needs and fails closed:
//! unknown microphone/camera state blocks a visible stage. Read-only; it never touches an app.

use std::path::PathBuf;
use std::process::Command;

use crate::guard::{DeviceUse, Guard, GuardError, GuardSnapshot, WatcherHealth};

pub struct SystemGuard {
    watcher_dir: PathBuf,
    last_hid_idle: Option<u64>,
}

impl SystemGuard {
    pub fn new() -> Self {
        let watcher_dir = std::env::var_os("GLANCE_GATE_HIDDEN_WATCH")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .map(|home| home.join("dev/glance-v13/hidden-watch"))
            })
            .unwrap_or_else(|| PathBuf::from("hidden-watch"));
        Self {
            watcher_dir,
            last_hid_idle: None,
        }
    }

    fn pgrep(&self, pattern: &str, full: bool) -> Option<u32> {
        let mut command = Command::new("/usr/bin/pgrep");
        if full {
            command.arg("-f");
        } else {
            command.arg("-x");
        }
        let output = command.arg(pattern).output().ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .next()
            .and_then(|line| line.trim().parse().ok())
    }

    /// `ioreg` exposes the HID idle time; a decrease means real input arrived since the last
    /// sample. An unreadable value never fabricates activity.
    fn hid_idle(&self) -> Option<u64> {
        let output = Command::new("/usr/sbin/ioreg")
            .args(["-c", "IOHIDSystem", "-r", "-d", "1"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        let marker = "\"HIDIdleTime\" = ";
        let start = text.find(marker)? + marker.len();
        let rest = &text[start..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    }

    fn screen_locked(&self) -> bool {
        let output = Command::new("/usr/sbin/ioreg")
            .args(["-n", "Root", "-d", "1"])
            .output()
            .ok();
        let Some(output) = output else {
            return true;
        };
        let text = String::from_utf8_lossy(&output.stdout);
        // ioreg prints `"CGSSessionScreenIsLocked" = Yes`; absence or an unreadable value is
        // treated as locked, which is the safe answer for a visible stage.
        if let Some(index) = text.find("CGSSessionScreenIsLocked") {
            let tail = &text[index..];
            !tail.contains("= No")
        } else {
            true
        }
    }

    fn watcher(&self) -> WatcherHealth {
        if self.watcher_dir.join("VIOLATION").exists() {
            return WatcherHealth::Violation;
        }
        let pid_path = self.watcher_dir.join("watch.pid");
        let Some(pid) = std::fs::read_to_string(&pid_path)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
        else {
            return WatcherHealth::Missing;
        };
        match Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .status()
        {
            Ok(status) if status.success() => WatcherHealth::Healthy,
            _ => WatcherHealth::Missing,
        }
    }
}

impl Default for SystemGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Guard for SystemGuard {
    fn sample(&mut self) -> Result<GuardSnapshot, GuardError> {
        let discord_process = self
            .pgrep("Discord", false)
            .or_else(|| self.pgrep("Discord Helper", true));
        let idle = self.hid_idle();
        let real_input = match (self.last_hid_idle, idle) {
            (Some(previous), Some(current)) => current < previous,
            _ => false,
        };
        self.last_hid_idle = idle.or(self.last_hid_idle);
        Ok(GuardSnapshot {
            discord_process,
            // CoreAudio/CoreMediaIO in-use state has no stable command-line reader here. Unknown
            // is conservative: it blocks a visible stage. A hidden stage still runs, in the
            // background lane.
            microphone: DeviceUse::Unknown,
            camera: DeviceUse::Unknown,
            screen_locked: self.screen_locked(),
            real_input_since_last: real_input,
            hidden_watcher: self.watcher(),
        })
    }
}
