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
//!
//! Hover decisions are dispatched from AppKit callbacks and the Rune frame, so the caller only
//! formats nothing and never touches the filesystem: entries go to a bounded channel served by
//! one background writer. A full queue drops the entry instead of blocking the UI.

use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LINES_PER_PROCESS: u32 = 5000;
const MAX_BYTES: u64 = 256 * 1024;
/// Bounded so a burst of hover decisions can never grow an unbounded backlog.
const QUEUE_DEPTH: usize = 256;

type Entry = (u64, &'static str, &'static str, &'static str);

static WRITTEN: AtomicU32 = AtomicU32::new(0);
static WRITER: OnceLock<Option<SyncSender<Entry>>> = OnceLock::new();

/// Appends one hover decision. Best effort: a missing data root or read-only disk is ignored,
/// and the caller never performs filesystem I/O.
pub fn trace(source: &'static str, decision: &'static str, reason: &'static str) {
    if WRITTEN.fetch_add(1, Ordering::Relaxed) >= MAX_LINES_PER_PROCESS {
        return;
    }
    let Some(tx) = writer() else {
        return;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    // Drop on a full queue: a hover decision must never wait for the disk.
    let _ = enqueue(tx, (now, source, decision, reason));
}

/// Lazily creates the log directory (once) and starts the single writer thread.
fn writer() -> Option<&'static SyncSender<Entry>> {
    WRITER
        .get_or_init(|| {
            let dir = glance_core::data_root::DataRoot::resolve().ok()?.logs_dir();
            std::fs::create_dir_all(&dir).ok()?;
            let (tx, rx) = mpsc::sync_channel(QUEUE_DEPTH);
            std::thread::Builder::new()
                .name("glance-hover-log".into())
                .spawn(move || writer_loop(dir, rx))
                .ok()?;
            Some(tx)
        })
        .as_ref()
}

fn enqueue(tx: &SyncSender<Entry>, entry: Entry) -> bool {
    tx.try_send(entry).is_ok()
}

fn writer_loop(dir: PathBuf, rx: Receiver<Entry>) {
    let mut file = LogFile::new(dir);
    for (now, source, decision, reason) in rx {
        drop(file.write(now, source, decision, reason));
    }
}

/// One append handle that rotates the file once past the cap without reopening per line.
struct LogFile {
    dir: PathBuf,
    file: Option<File>,
}

impl LogFile {
    fn new(dir: PathBuf) -> Self {
        Self { dir, file: None }
    }

    #[allow(clippy::let_underscore_must_use)] // diagnostics must never affect the caller
    fn write(
        &mut self,
        now: u64,
        source: &str,
        decision: &str,
        reason: &str,
    ) -> std::io::Result<()> {
        let path = self.dir.join("hover.log");
        if self
            .file
            .as_ref()
            .and_then(|file| file.metadata().ok())
            .is_some_and(|meta| meta.len() > MAX_BYTES)
        {
            self.file = None;
            let _ = std::fs::rename(&path, self.dir.join("hover.log.1"));
        }
        if self.file.is_none() {
            self.file = Some(
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)?,
            );
        }
        if let Some(file) = self.file.as_mut() {
            writeln!(
                file,
                "t={now}ms source={source} decision={decision} reason={reason}"
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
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

    // REG-153: see docs/regressions.md
    #[test]
    fn appends_one_line_per_decision_and_rotates_a_large_file_once() {
        let dir = temp_dir("trace");
        let mut file = LogFile::new(dir.clone());
        file.write(1, "pointer", "suppress", "dismissal-fence")
            .expect("write");
        let path = dir.join("hover.log");
        let first = std::fs::read_to_string(&path).expect("hover log written");
        assert!(first.contains("source=pointer decision=suppress reason=dismissal-fence"));

        file.write(2, "monitor", "arm", "settings-closed")
            .expect("append");
        let second = std::fs::read_to_string(&path).expect("hover log appended");
        assert_eq!(second.lines().count(), 2);
        assert!(second.contains("source=monitor decision=arm reason=settings-closed"));

        // A file over the cap rotates once; the new line starts the fresh file.
        std::fs::write(&path, vec![b'x'; (MAX_BYTES + 1) as usize]).expect("inflate log");
        file.write(3, "pointer", "arm", "warm-dormant")
            .expect("rotate");
        assert!(dir.join("hover.log.1").exists());
        let fresh = std::fs::read_to_string(&path).expect("new hover log");
        assert_eq!(fresh.lines().count(), 1);
        assert!(fresh.contains("reason=warm-dormant"));

        drop(std::fs::remove_dir_all(dir));
    }

    // REG-153: see docs/regressions.md
    #[test]
    fn a_full_queue_drops_the_entry_instead_of_blocking_the_main_thread() {
        let (tx, _rx) = mpsc::sync_channel(1);
        assert!(enqueue(&tx, (1, "pointer", "arm", "first")));
        assert!(
            !enqueue(&tx, (2, "pointer", "arm", "second")),
            "a full hover-log queue must drop instead of blocking the caller"
        );
    }
}
