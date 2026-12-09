//! The small pieces every command adapter repeats: the macOS build, the host facts, the journal
//! path and the guard a non-macOS host cannot provide. One copy, so the three commands cannot
//! drift apart.

use std::path::{Path, PathBuf};

use crate::guard::{Guard, GuardError, GuardSample, GuardSnapshot};
use crate::plan::{Host, HostOs};

/// `sw_vers -buildVersion`, or `None` when it cannot be read.
pub fn sw_vers() -> Option<String> {
    let output = std::process::Command::new("/usr/bin/sw_vers")
        .arg("-buildVersion")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// The host every command plans for. `--app` replaces the fixed app; on the Mac the build is
/// read so a stored key and the journal carry it.
pub fn host_for(root: PathBuf, app: Option<PathBuf>) -> Host {
    let mut host = Host::for_repo(root);
    if let Some(app) = app {
        host.app.fixed = app;
    }
    if host.os == HostOs::MacOs && host.macos_build.is_none() {
        host.macos_build = sw_vers();
    }
    host
}

/// `<root>/target/glance-gate/<run-id>.jsonl`, unless the caller named a path.
pub fn journal_path(root: &Path, run_id: &str, explicit: Option<PathBuf>) -> PathBuf {
    explicit.unwrap_or_else(|| {
        root.join("target/glance-gate")
            .join(format!("{run_id}.jsonl"))
    })
}

/// A guard for a host that cannot run the Gate. Every sample is an error, so a stage on this
/// host fails closed as environment rather than passing unobserved.
pub fn unreachable_guard() -> impl Guard {
    struct NoGuard;
    impl Guard for NoGuard {
        fn sample(&mut self, _sample: GuardSample) -> Result<GuardSnapshot, GuardError> {
            Err(GuardError::new("no guard on this host"))
        }
    }
    NoGuard
}
