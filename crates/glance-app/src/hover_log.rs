//! Low-volume hover-wake diagnostics in the app's own data root (#84).
//!
//! Each hover arm, disarm and suppression appends one line to `<data root>/Logs/hover.log`:
//!
//! ```text
//! t=1767000000123ms source=pointer decision=suppress reason=dismissal-fence
//! ```
//!
//! This is product-safe evidence for a user report: the file lives with the app's other data,
//! rotates once past 256 KiB, and the process writes at most 5000 lines per launch, so a
//! days-long session cannot grow it without bound. Nothing is written to stdout or the console.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LINES_PER_PROCESS: u32 = 5000;
const MAX_BYTES: u64 = 256 * 1024;

static WRITTEN: AtomicU32 = AtomicU32::new(0);
static LOG_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Appends one hover decision. Best effort: a missing data root or read-only disk is ignored.
pub fn trace(source: &str, decision: &str, reason: &str) {
    if WRITTEN.fetch_add(1, Ordering::Relaxed) >= MAX_LINES_PER_PROCESS {
        return;
    }
    let Some(log_dir) = LOG_DIR.get_or_init(|| {
        glance_core::data_root::DataRoot::resolve()
            .ok()
            .map(|root| root.logs_dir())
    }) else {
        return;
    };
    append(log_dir, source, decision, reason);
}

#[allow(clippy::let_underscore_must_use)] // diagnostics must never affect the caller
fn append(log_dir: &Path, source: &str, decision: &str, reason: &str) {
    if std::fs::create_dir_all(log_dir).is_err() {
        return;
    }
    let path = log_dir.join("hover.log");
    if std::fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_BYTES)
        && std::fs::rename(&path, log_dir.join("hover.log.1")).is_err()
    {
        return;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(
            file,
            "t={now}ms source={source} decision={decision} reason={reason}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "glance-hover-log-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp log dir");
        dir
    }

    #[test]
    #[allow(clippy::let_underscore_must_use)] // best-effort test cleanup
    fn appends_one_line_per_decision_and_rotates_a_large_file_once() {
        let dir = temp_dir("trace");
        append(&dir, "pointer", "suppress", "dismissal-fence");
        let path = dir.join("hover.log");
        let first = std::fs::read_to_string(&path).expect("hover log written");
        assert!(first.contains("source=pointer decision=suppress reason=dismissal-fence"));

        append(&dir, "monitor", "arm", "settings-closed");
        let second = std::fs::read_to_string(&path).expect("hover log appended");
        assert_eq!(second.lines().count(), 2);
        assert!(second.contains("source=monitor decision=arm reason=settings-closed"));

        // A file over the cap rotates once; the new line starts the fresh file.
        std::fs::write(&path, vec![b'x'; (MAX_BYTES + 1) as usize]).expect("inflate log");
        append(&dir, "pointer", "arm", "warm-dormant");
        assert!(dir.join("hover.log.1").exists());
        let fresh = std::fs::read_to_string(&path).expect("new hover log");
        assert_eq!(fresh.lines().count(), 1);
        assert!(fresh.contains("reason=warm-dormant"));

        let _ = std::fs::remove_dir_all(dir);
    }
}
