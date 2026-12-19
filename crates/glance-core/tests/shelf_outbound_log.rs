//! Outbound resolution failures must be diagnosable from the product log without writing
//! personal paths or file names in plaintext (05-F4/F7, #136). One test per log file because
//! `diag::start` is process-wide.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use glance_core::diag;
use glance_core::shelf::{OutboundPurpose, ShelfEntry, ShelfOutboundResolver};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-core-shelf-outbound-log-{}-{tag}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.0) {
            eprintln!("temp dir cleanup {}: {err}", self.0.display());
        }
    }
}

#[test]
fn a_failed_outbound_resolution_logs_a_hashed_event_and_never_the_plain_path() {
    let tmp = TempDir::new("failure");
    let log_path = tmp.path().join("Glance.log");
    assert!(
        diag::start(diag::Config::new(&log_path)),
        "test owns the process log"
    );

    let missing = tmp.path().join("Private Report.pdf");
    let entry = ShelfEntry::from_path_with_meta(&missing, 42, false, Some(b"stale-bookmark"));
    let resolver = ShelfOutboundResolver::new();

    let result = resolver.resolve(&entry, OutboundPurpose::Share, &|_bytes: &[u8]| {
        Err(String::from("bookmark could not resolve"))
    });
    assert!(result.is_err(), "an unresolvable moved file fails");

    assert!(diag::flush(Duration::from_secs(2)), "log flushes");
    let log = fs::read_to_string(&log_path).expect("read product log");
    assert!(
        log.contains("code=shelf.outbound_failed "),
        "outbound failures are logged:\n{log}"
    );
    assert!(
        log.contains("purpose=share "),
        "the log names the outbound purpose:\n{log}"
    );
    assert!(
        log.contains("reason=bookmark_failed ") || log.contains("reason=missing_target "),
        "the log has a stable failure reason:\n{log}"
    );
    assert!(
        !log.contains(&missing.display().to_string()),
        "the absolute path is personal content and must be hashed:\n{log}"
    );
    assert!(
        !log.contains("Private Report.pdf"),
        "the file name is personal content and must be hashed:\n{log}"
    );
    assert!(
        !log.contains("bookmark could not resolve"),
        "the arbitrary error detail is logged hashed, never verbatim:\n{log}"
    );
}
