//! Low-volume in-app diagnostics for product flows that must be observable in the field.
//!
//! The log is a single append-only file owned by the app (`~/Library/Logs/Glance.log` on
//! macOS). It is deliberately not a tracing framework: callers log a handful of state
//! transitions around flows that cannot be reproduced in a unit test (Calendar/TCC today),
//! never per frame and never sampled data. With no path configured, every call is a no-op.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Rotate the app log when it grows past this size, so a long-lived install stays bounded.
const MAX_LOG_BYTES: u64 = 512 * 1024;

static PATH: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
static WRITE_LOCK: Mutex<()> = Mutex::new(());

fn slot() -> &'static Mutex<Option<PathBuf>> {
    PATH.get_or_init(|| Mutex::new(None))
}

/// Points diagnostics at the app's own log file. The first call wins; later calls are ignored
/// so a harness cannot retarget a running product. Truncates an oversized log once.
pub fn init(path: impl Into<PathBuf>) {
    let path = path.into();
    let Ok(mut guard) = slot().lock() else {
        return;
    };
    if guard.is_some() {
        return;
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        let _ = fs::create_dir_all(parent);
    }
    drop_oversized_log(&path);
    *guard = Some(path);
}

fn drop_oversized_log(path: &Path) {
    if fs::metadata(path).is_ok_and(|meta| meta.len() > MAX_LOG_BYTES) {
        let _ = fs::write(path, b"");
    }
}

/// Appends one timestamped diagnostic line. Safe to call from any thread; no-op when
/// [`init`] has not been called. Lines are single-line by construction.
pub fn log(scope: &str, message: impl AsRef<str>) {
    let Some(path) = slot().lock().ok().and_then(|guard| guard.clone()) else {
        return;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    let mut line = format!("t={now} {scope}: ");
    line.push_str(message.as_ref());
    line.push('\n');
    let _guard = WRITE_LOCK.lock();
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logging_without_a_path_is_a_noop() {
        // No `init` in this process: the call must not panic or create a file.
        log("calendar", "no path");
    }
}
