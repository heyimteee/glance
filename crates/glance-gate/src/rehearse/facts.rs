//! Host facts for a rehearsal. The trait is deliberately small: everything the Mac must answer
//! that Linux cannot, plus process and mtime facts that tests need to control. A fact that cannot
//! be read is [`Fact::Unreadable`], never a silent pass.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use crate::plan::HostOs;

/// The answer to one host question. `Missing` is an answer ("there is no record", "the pid is
/// gone"); `Unreadable` means this host cannot answer it. The rehearsal reports the second as
/// "not checked here" and never as fine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fact<T> {
    Known(T),
    Missing,
    Unreadable(String),
}

impl<T> Fact<T> {
    pub fn known(value: T) -> Self {
        Self::Known(value)
    }

    pub fn is_known(&self) -> bool {
        matches!(self, Self::Known(_))
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Known(_) => None,
            Self::Missing => Some("missing"),
            Self::Unreadable(reason) => Some(reason),
        }
    }
}

/// The macOS facts a visible or real-cursor run depends on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostEnvironment {
    pub macos_build: String,
    pub hardware: String,
    pub display: String,
}

/// One process the host can see.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessFact {
    pub pid: u32,
    pub command: String,
}

/// One calibration record and the app commit it names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalibrationRecord {
    pub path: PathBuf,
    pub app_commit: Option<String>,
}

/// Facts that a Linux host may not be able to answer. The real adapter is used on the Mac; tests
/// provide a fixture adapter.
pub trait HostFacts {
    fn os(&self) -> HostOs;

    /// macOS build, hardware model and display profile.
    fn environment(&self) -> Fact<HostEnvironment>;

    fn free_disk_bytes(&self, path: &Path) -> Fact<u64>;

    fn tags(&self, root: &Path) -> Fact<Vec<String>>;

    /// One process. `Missing` means the pid is gone; `Unreadable` means this host cannot tell.
    fn process(&self, pid: u32) -> Fact<ProcessFact>;

    fn processes(&self) -> Fact<Vec<ProcessFact>>;

    /// The path a program resolves to. `Missing` is a program this host does not have; the
    /// rehearsal notes it on Linux and reports it on the Mac.
    fn program(&self, program: &str) -> Fact<PathBuf>;

    fn calibration(&self, root: &Path) -> Fact<Vec<CalibrationRecord>>;

    fn modified_ms(&self, path: &Path) -> Fact<u64>;

    /// The app-owned facts preparation reads again after it rebuilds the bundles. The default
    /// implementation reads the app on disk; a test fake may override one method to answer a
    /// different value, and an unreadable answer is never silently treated as fresh.
    fn app_commit(&self, app: &Path) -> Fact<String> {
        app_commit(app)
    }

    fn app_code_sha256(&self, app: &Path) -> Fact<String> {
        app_code_sha256(app)
    }

    fn app_bundle_id(&self, app: &Path) -> Fact<String> {
        app_bundle_id(app)
    }
}

/// The commit the built app records beside its binary.
pub fn app_commit(app: &Path) -> Fact<String> {
    let path = app.join("Contents/Resources/GlanceCommit");
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let commit = text.trim();
            if commit.is_empty() {
                Fact::Missing
            } else {
                Fact::Known(commit.to_owned())
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Fact::Missing,
        Err(error) => Fact::Unreadable(format!("read {}: {error}", path.display())),
    }
}

/// The bundle's own identifier.
pub fn app_bundle_id(app: &Path) -> Fact<String> {
    plist_string(app, "CFBundleIdentifier")
}

/// The bundle's own executable name (`CFBundleExecutable`). Best-effort for callers such as
/// the user-app inspector: a missing plist is `Missing`, never an error.
pub fn bundle_executable(app: &Path) -> Fact<String> {
    plist_string(app, "CFBundleExecutable")
}

/// SHA-256 of the app executable, the value the calibration record calls `app_code_sha256`.
pub fn app_code_sha256(app: &Path) -> Fact<String> {
    let executable = match plist_string(app, "CFBundleExecutable") {
        Fact::Known(value) => value,
        other => return other,
    };
    let binary = app.join("Contents/MacOS").join(executable);
    if !binary.is_file() {
        return Fact::Missing;
    }
    match crate::proved::sha256_file(&binary) {
        Some(sha) if !sha.is_empty() => Fact::Known(sha),
        Some(_) => Fact::Missing,
        None => Fact::Unreadable(format!("shasum did not hash {}", binary.display())),
    }
}

/// One `<key>...</key><string>...</string>` value from the app's Info.plist. The plist is a small
/// local XML file; this is a host fact, not a general plist parser.
fn plist_string(app: &Path, key: &str) -> Fact<String> {
    let path = app.join("Contents/Info.plist");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Fact::Missing,
        Err(error) => return Fact::Unreadable(format!("read {}: {error}", path.display())),
    };
    let marker = format!("<key>{key}</key>");
    let Some(start) = text.find(&marker) else {
        return Fact::Missing;
    };
    let tail = &text[start + marker.len()..];
    let Some(value_start) = tail.find("<string>") else {
        return Fact::Missing;
    };
    let value = &tail[value_start + "<string>".len()..];
    let Some(value_end) = value.find("</string>") else {
        return Fact::Missing;
    };
    let value = value[..value_end].trim();
    if value.is_empty() {
        Fact::Missing
    } else {
        Fact::Known(value.to_owned())
    }
}

/// The real adapter. Every command it starts is a host query (`sw_vers`, `ps`, `df`, `git tag`),
/// never a Gate tool or an app.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemFacts;

impl SystemFacts {
    pub fn new() -> Self {
        Self
    }
}

impl HostFacts for SystemFacts {
    fn os(&self) -> HostOs {
        match std::env::consts::OS {
            "macos" => HostOs::MacOs,
            "linux" => HostOs::Linux,
            _ => HostOs::Other,
        }
    }

    fn environment(&self) -> Fact<HostEnvironment> {
        if self.os() != HostOs::MacOs {
            return Fact::Unreadable(
                "the macOS build, hardware model and display need the Mac".to_owned(),
            );
        }
        let macos_build = output("/usr/bin/sw_vers", &["-buildVersion"]);
        let hardware = output("/usr/sbin/sysctl", &["-n", "hw.model"]);
        let display = Command::new("/usr/sbin/system_profiler")
            .args(["-json", "SPDisplaysDataType"])
            .output()
            .ok()
            .filter(|output| output.status.success() && !output.stdout.is_empty())
            .map(|output| format!("system_profiler:{}", crate::digest::bytes(&output.stdout)));
        match (macos_build, hardware, display) {
            (Some(macos_build), Some(hardware), Some(display)) => Fact::Known(HostEnvironment {
                macos_build,
                hardware,
                display,
            }),
            _ => Fact::Unreadable("sw_vers, sysctl or system_profiler did not answer".to_owned()),
        }
    }

    fn free_disk_bytes(&self, path: &Path) -> Fact<u64> {
        let output = Command::new("df").args(["-k"]).arg(path).output();
        let Ok(output) = output else {
            return Fact::Unreadable("df is not available".to_owned());
        };
        if !output.status.success() {
            return Fact::Missing;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let Some(line) = text.lines().last() else {
            return Fact::Unreadable("df printed no rows".to_owned());
        };
        let fields: Vec<&str> = line.split_whitespace().collect();
        // Filesystem 1024-blocks Used Available Capacity ...
        let Some(available_kb) = fields.get(3).and_then(|value| value.parse::<u64>().ok()) else {
            return Fact::Unreadable(format!("df row has no available column: {line}"));
        };
        Fact::Known(available_kb.saturating_mul(1024))
    }

    fn tags(&self, root: &Path) -> Fact<Vec<String>> {
        let output = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["tag", "--list"])
            .env("GIT_OPTIONAL_LOCKS", "0")
            .output();
        let Ok(output) = output else {
            return Fact::Unreadable("git is not available".to_owned());
        };
        if !output.status.success() {
            return Fact::Unreadable(format!(
                "git tag failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Fact::Known(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect(),
        )
    }

    fn process(&self, pid: u32) -> Fact<ProcessFact> {
        if self.os() == HostOs::Linux {
            let path = PathBuf::from(format!("/proc/{pid}/cmdline"));
            return match std::fs::read(&path) {
                Ok(bytes) => {
                    let command = bytes
                        .split(|byte| *byte == 0)
                        .filter(|part| !part.is_empty())
                        .map(|part| String::from_utf8_lossy(part).into_owned())
                        .collect::<Vec<_>>()
                        .join(" ");
                    Fact::Known(ProcessFact { pid, command })
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Fact::Missing,
                Err(error) => Fact::Unreadable(format!("read {}: {error}", path.display())),
            };
        }
        if !cfg!(unix) {
            return Fact::Unreadable("processes need a Unix host".to_owned());
        }
        let output = Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "command="])
            .output();
        match output {
            Ok(output) if output.status.success() => {
                let command = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                if command.is_empty() {
                    Fact::Missing
                } else {
                    Fact::Known(ProcessFact { pid, command })
                }
            }
            Ok(_) => Fact::Missing,
            Err(error) => Fact::Unreadable(format!("ps: {error}")),
        }
    }

    fn processes(&self) -> Fact<Vec<ProcessFact>> {
        let output = Command::new("ps").args(["-axo", "pid=,command="]).output();
        let Ok(output) = output else {
            return Fact::Unreadable("ps is not available".to_owned());
        };
        if !output.status.success() {
            return Fact::Unreadable("ps failed".to_owned());
        }
        let mut processes = Vec::new();
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let line = line.trim_start();
            let Some((pid, command)) = line.split_once(char::is_whitespace) else {
                continue;
            };
            let Ok(pid) = pid.parse::<u32>() else {
                continue;
            };
            let command = command.trim().to_owned();
            if !command.is_empty() {
                processes.push(ProcessFact { pid, command });
            }
        }
        Fact::Known(processes)
    }

    fn program(&self, program: &str) -> Fact<PathBuf> {
        let path = Path::new(program);
        if path.is_absolute() {
            return if path.is_file() {
                Fact::Known(path.to_path_buf())
            } else {
                Fact::Missing
            };
        }
        match std::env::var_os("PATH") {
            Some(paths) => match std::env::split_paths(&paths)
                .map(|dir| dir.join(program))
                .find(|candidate| candidate.is_file())
            {
                Some(path) => Fact::Known(path),
                None => Fact::Missing,
            },
            None => Fact::Unreadable("PATH is not set".to_owned()),
        }
    }

    fn calibration(&self, root: &Path) -> Fact<Vec<CalibrationRecord>> {
        let directory = root.join("tools/vsession/calibration");
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return if self.os() == HostOs::MacOs {
                    Fact::Missing
                } else {
                    Fact::Unreadable("the calibration record lives in the Mac checkout".to_owned())
                };
            }
            Err(error) => {
                return Fact::Unreadable(format!("read {}: {error}", directory.display()));
            }
        };
        let mut records = Vec::new();
        for entry in entries {
            let Ok(entry) = entry else {
                continue;
            };
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(error) => {
                    return Fact::Unreadable(format!("read {}: {error}", path.display()));
                }
            };
            let value: serde_json::Value = match serde_json::from_str(&text) {
                Ok(value) => value,
                Err(error) => {
                    return Fact::Unreadable(format!("parse {}: {error}", path.display()));
                }
            };
            let app_commit = value
                .get("provenance")
                .and_then(|provenance| provenance.get("app_commit"))
                .and_then(|commit| commit.as_str())
                .map(str::to_owned);
            records.push(CalibrationRecord { path, app_commit });
        }
        records.sort_by(|left, right| left.path.cmp(&right.path));
        if records.is_empty() && self.os() != HostOs::MacOs && directory.exists() {
            return Fact::Unreadable("the calibration record lives in the Mac checkout".to_owned());
        }
        Fact::Known(records)
    }

    fn modified_ms(&self, path: &Path) -> Fact<u64> {
        match std::fs::metadata(path) {
            Ok(metadata) => match metadata.modified() {
                Ok(modified) => match modified.duration_since(UNIX_EPOCH) {
                    Ok(duration) => {
                        Fact::Known(duration.as_millis().min(u128::from(u64::MAX)) as u64)
                    }
                    Err(error) => Fact::Unreadable(format!("modified time: {error}")),
                },
                Err(error) => Fact::Unreadable(format!("modified time: {error}")),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Fact::Missing,
            Err(error) => Fact::Unreadable(format!("stat {}: {error}", path.display())),
        }
    }
}

fn output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}
