//! The Shelf recovery and collection decisions must be diagnosable from the product log
//! (05-F7, 12-F3). This file holds exactly one test because `diag::start` is process-wide.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use glance_core::diag;
use glance_core::shelf::{ShelfCollection, ShelfEntry, ShelfLoadStatus, ShelfStore};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-core-shelf-recovery-log-{}-{tag}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).expect("write temp file");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.0) {
            eprintln!("temp dir cleanup {}: {err}", self.0.display());
        }
    }
}

// REG-T93-1: see docs/regressions.md
#[test]
fn recovery_backup_and_collection_hold_are_logged_with_event_codes() {
    let tmp = TempDir::new("log");
    let log_path = tmp.path().join("Glance.log");
    assert!(
        diag::start(diag::Config::new(&log_path)),
        "test owns the process log"
    );

    let shelf_path = tmp.path().join("shelf.json");
    let corrupt = b"{\"version\":1,\"items\":[";
    fs::write(&shelf_path, corrupt).expect("write corrupt shelf.json");
    let store = ShelfStore::new(&shelf_path);

    let loaded = store.load_or_empty();
    assert!(matches!(
        loaded.status,
        ShelfLoadStatus::RecoveredFromCorrupt { .. }
    ));
    let backup = loaded
        .quarantined
        .clone()
        .expect("the unreadable file is kept as a timestamped backup");

    let dropped = ShelfEntry::from_path(tmp.file("Dropped.pdf", b"drop"));
    let commit = store
        .save_then_collect(&[dropped], |_| {
            panic!("a recovery load must never run cache collection")
        })
        .expect("the new shelf saves");
    assert_eq!(commit.collected, ShelfCollection::HeldByRecovery);

    assert!(diag::flush(Duration::from_secs(2)), "log flushes");
    let log = fs::read_to_string(&log_path).expect("read product log");
    assert!(
        log.contains("code=shelf.recovery_entered"),
        "recovery needs an event code:\n{log}"
    );
    assert!(
        log.contains("code=shelf.recovery_backup"),
        "the backup needs an event code:\n{log}"
    );
    assert!(
        log.contains("code=shelf.collection_held"),
        "the held collection needs an event code:\n{log}"
    );
    assert!(
        !log.contains(&backup.display().to_string()),
        "the backup path is personal content and must be hashed:\n{log}"
    );
    assert_eq!(fs::read(&backup).expect("read backup"), corrupt);
}
