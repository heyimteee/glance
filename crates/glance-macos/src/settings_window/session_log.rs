//! Opt-in session diagnostics for the manual `.dev` Settings check.
//!
//! Writes timestamped lines to `<data root>/Logs/GlanceDev.log` when the bundle id ends in
//! `.dev` or `GLANCE_DEV_DIAG` is set. Nothing is written by the production bundle.

use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use glance_core::data_root::DataRoot;

pub fn enabled() -> bool {
    if std::env::var_os("GLANCE_DEV_DIAG").is_some() {
        return true;
    }
    crate::app_identity::bundle_identifier().is_some_and(|id| id.contains(".dev"))
}

fn path() -> Option<PathBuf> {
    let root = DataRoot::resolve().ok()?;
    let path = root.logs_dir();
    std::fs::create_dir_all(&path).ok();
    Some(root.log_file("GlanceDev.log"))
}

pub fn log(line: &str) {
    if !enabled() {
        return;
    }
    let Some(path) = path() else { return };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        writeln!(file, "t={now}ms {line}").ok();
        file.flush().ok();
    }
}
