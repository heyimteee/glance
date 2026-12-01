//! Opt-in session diagnostics for the manual `.dev` Settings check.
//!
//! Writes timestamped lines to `~/Library/Logs/GlanceDev.log` when the bundle id ends in `.dev`
//! or `GLANCE_DEV_DIAG` is set. Nothing is written by the production bundle.

use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn enabled() -> bool {
    if std::env::var_os("GLANCE_DEV_DIAG").is_some() {
        return true;
    }
    let bundle = objc2_foundation::NSBundle::mainBundle();
    bundle
        .bundleIdentifier()
        .map(|id| id.to_string())
        .is_some_and(|id| id.contains(".dev"))
}

fn path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let mut path = PathBuf::from(home);
    path.push("Library/Logs");
    std::fs::create_dir_all(&path).ok();
    path.push("GlanceDev.log");
    Some(path)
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
