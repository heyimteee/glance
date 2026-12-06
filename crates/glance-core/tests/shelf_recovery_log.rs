//! The Shelf recovery and collection decisions must be diagnosable from the product log
//! (05-F7, 12-F3). This file holds exactly one test because `diag::start` is process-wide.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use glance_core::diag;
use glance_core::drop_payload::{
    DropCache, DropCacheLimits, DropCacheRetention, PayloadTrash, TrashError,
};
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

/// Test-only Trash: moves the payload into a sibling `Trash` directory (or refuses, for the
/// failure-log case).
struct TestTrash {
    root: PathBuf,
    fail: bool,
}

impl TestTrash {
    fn new(root: impl Into<PathBuf>, fail: bool) -> Self {
        Self {
            root: root.into(),
            fail,
        }
    }
}

impl PayloadTrash for TestTrash {
    fn trash(&self, path: &Path, friendly_name: &str) -> Result<(), TrashError> {
        if self.fail {
            return Err(TrashError::with_code(
                "test",
                7,
                "the fake Trash is unavailable",
            ));
        }
        fs::create_dir_all(&self.root).expect("create fake Trash");
        fs::rename(path, self.root.join(friendly_name))
            .map_err(|err| TrashError::new("test", err.to_string()))
    }
}

// REG-T93-1: see docs/regressions.md
// REG-T94-1: see docs/regressions.md
#[test]
fn recovery_backup_and_protected_collection_are_logged_with_event_codes() {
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

    let cache_root = tmp.path().join("Drop Cache");
    fs::create_dir_all(&cache_root).expect("create cache root");
    let previous_payload = cache_root.join("0000-Pasted Image.png");
    fs::write(&previous_payload, b"only copy from the previous session")
        .expect("write previous payload");
    store.record_preexisting_payloads([previous_payload.clone()]);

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
    let mut cache = DropCache::new(&cache_root, DropCacheLimits::default());
    let session_payload = cache
        .materialize_bytes(
            "New Drop",
            "png",
            b"a payload created in this session",
            DropCacheRetention::Retained,
        )
        .expect("first cache use prepares the existing entries");
    let commit = store
        .save_then_collect(&[dropped], |plan| {
            cache.retain_only_except(
                &plan
                    .items
                    .iter()
                    .filter_map(|item| item.path().map(Path::to_path_buf))
                    .collect::<Vec<_>>(),
                plan.protected,
                &TestTrash::new(tmp.path().join("Trash"), false),
            )
        })
        .expect("the new shelf saves");
    assert!(
        previous_payload.exists(),
        "the previous session's payload is protected"
    );
    assert!(
        !session_payload.exists(),
        "a payload created in this session is collected"
    );
    assert_eq!(commit.protected, 1);
    assert_eq!(commit.collected, ShelfCollection::Collected { removed: 1 });

    // A payload whose Trash operation fails must stay in the cache and be logged; deleting it
    // as a fallback would defeat the whole recovery promise.
    let uncollected = cache
        .materialize_bytes(
            "No Trash",
            "png",
            b"a payload the Trash refuses",
            DropCacheRetention::Retained,
        )
        .expect("materialize the failing payload");
    let kept = store.load().expect("reload the persisted shelf");
    let commit = store
        .save_then_collect(&kept, |plan| {
            cache.retain_only_except(&[], plan.protected, &TestTrash::new("", true))
        })
        .expect("the shelf still saves when the Trash fails");
    assert_eq!(commit.collected, ShelfCollection::Collected { removed: 0 });
    assert!(
        uncollected.exists(),
        "a failed Trash operation never falls back to unlink"
    );

    assert!(diag::flush(Duration::from_secs(2)), "log flushes");
    let log = fs::read_to_string(&log_path).expect("read product log");
    for code in [
        "shelf.recovery_entered",
        "shelf.recovery_backup",
        "shelf.collection_protected",
        "shelf.trash_failed",
    ] {
        assert!(
            log.contains(&format!("code={code} ")),
            "{code} needs an event code:\n{log}"
        );
    }
    assert!(
        !log.contains(&backup.display().to_string()),
        "the backup path is personal content and must be hashed:\n{log}"
    );
    assert!(
        !log.contains(&uncollected.display().to_string()),
        "a payload path is personal content and must be hashed:\n{log}"
    );
    assert!(
        !log.contains("No Trash.png"),
        "the friendly Trash name is personal content and must be hashed:\n{log}"
    );
    assert_eq!(fs::read(&backup).expect("read backup"), corrupt);
}
