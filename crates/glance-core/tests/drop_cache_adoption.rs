//! The one-time Drop Cache adoption must honour payload ownership before it enforces the cache
//! bound (#145, 05-F1): a pre-session payload in a held/recovery session is never evicted, and an
//! eviction in a clean session goes to the Trash under a human name instead of `unlink`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use glance_core::diag;
use glance_core::drop_payload::{
    DropCache, DropCacheLimits, DropCacheRetention, DropPayloadError, PayloadTrash, TrashError,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-core-drop-adoption-{}-{tag}-{id}",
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
        let mut permissions = match fs::metadata(&self.0) {
            Ok(metadata) => metadata.permissions(),
            Err(_) => return,
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            permissions.set_mode(0o700);
            fs::set_permissions(&self.0, permissions).ok();
        }
        #[cfg(not(unix))]
        {
            permissions.set_readonly(false);
            fs::set_permissions(&self.0, permissions).ok();
        }
        if let Err(err) = fs::remove_dir_all(&self.0) {
            eprintln!("temp dir cleanup {}: {err}", self.0.display());
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TrashRequest {
    source: PathBuf,
    friendly_name: String,
}

/// The Trash seam test double: records every request and moves the payload into a fake Trash
/// directory, exactly like the macOS adapter moves it into the user's Trash.
#[derive(Debug, Default)]
struct RecordingTrash {
    root: PathBuf,
    requests: Mutex<Vec<TrashRequest>>,
}

impl RecordingTrash {
    fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<TrashRequest> {
        self.requests.lock().expect("trash requests lock").clone()
    }
}

impl PayloadTrash for RecordingTrash {
    fn trash(&self, path: &Path, friendly_name: &str) -> Result<(), TrashError> {
        self.requests
            .lock()
            .expect("trash requests lock")
            .push(TrashRequest {
                source: path.to_path_buf(),
                friendly_name: friendly_name.to_owned(),
            });
        fs::create_dir_all(&self.root).map_err(|err| TrashError::new("test", err.to_string()))?;
        fs::rename(path, self.root.join(friendly_name))
            .map_err(|err| TrashError::new("test", err.to_string()))
    }
}

/// A Trash that refuses every request, like an unavailable `NSFileManager` Trash.
struct RefusingTrash;

impl PayloadTrash for RefusingTrash {
    fn trash(&self, _path: &Path, _friendly_name: &str) -> Result<(), TrashError> {
        Err(TrashError::with_code(
            "test",
            7,
            "the fake Trash is unavailable",
        ))
    }
}

fn cache_in(tmp: &TempDir, max_entries: usize) -> DropCache {
    DropCache::new(
        tmp.path().join("Drop Cache"),
        DropCacheLimits {
            max_entries,
            max_bytes: 1 << 20,
            max_item_bytes: 1 << 20,
        },
    )
}

/// Writes one payload left by an earlier session and gives it a deterministic modification time,
/// so the adoption scan's oldest-first order cannot depend on filesystem timestamp granularity.
fn preexisting_payload(tmp: &TempDir, name: &str, age_secs: u64, bytes: &[u8]) -> PathBuf {
    let path = tmp.path().join("Drop Cache").join(name);
    fs::create_dir_all(path.parent().expect("cache root")).expect("create cache root");
    fs::write(&path, bytes).expect("write pre-session payload");
    let file = fs::File::options()
        .write(true)
        .open(&path)
        .expect("open pre-session payload");
    file.set_times(
        fs::FileTimes::new().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(age_secs)),
    )
    .expect("set payload modification time");
    path
}

// REG-T145-1: see docs/regressions.md
#[test]
fn over_bound_adoption_in_a_clean_session_trashes_the_oldest_payload_with_its_human_name() {
    let tmp = TempDir::new("clean");
    let trash = RecordingTrash::new(tmp.path().join("Trash"));
    let oldest = preexisting_payload(&tmp, "0002-Quarterly Report.pdf", 10, b"report");
    let middle = preexisting_payload(&tmp, "Screenshot 0123456789abcdef.png", 20, b"screenshot");
    let newest = preexisting_payload(&tmp, "0003-Notes.txt", 30, b"notes");
    let mut cache = cache_in(&tmp, 2);

    let removed = cache
        .adopt_preexisting_payloads(&[], &[], &trash)
        .expect("the adoption scan runs");

    assert_eq!(removed, 1, "one payload left the over-bound cache");
    assert_eq!(
        trash.requests(),
        vec![TrashRequest {
            source: oldest.clone(),
            friendly_name: String::from("Quarterly Report.pdf"),
        }],
        "the oldest payload went to the Trash once, under its human name"
    );
    assert!(
        !oldest.exists(),
        "the evicted payload left the content-addressed cache"
    );
    assert_eq!(
        fs::read(tmp.path().join("Trash").join("Quarterly Report.pdf"))
            .expect("the evicted payload is recoverable"),
        b"report",
        "the Trash holds the user's bytes, not a placeholder"
    );
    assert!(
        middle.exists() && newest.exists(),
        "the cache keeps its bound"
    );
    assert_eq!(cache.len(), 2);
}

// REG-T145-1: see docs/regressions.md
#[test]
fn over_bound_adoption_never_evicts_a_protected_pre_session_payload_in_a_held_session() {
    let tmp = TempDir::new("held");
    let trash = RecordingTrash::new(tmp.path().join("Trash"));
    let report = preexisting_payload(&tmp, "0002-Quarterly Report.pdf", 10, b"report");
    let screenshot =
        preexisting_payload(&tmp, "Screenshot 0123456789abcdef.png", 20, b"screenshot");
    let notes = preexisting_payload(&tmp, "0003-Notes.txt", 30, b"notes");
    let protected = vec![report.clone(), screenshot.clone(), notes.clone()];
    let mut cache = cache_in(&tmp, 2);

    let removed = cache
        .adopt_preexisting_payloads(&[], &protected, &trash)
        .expect("the adoption scan runs");

    assert_eq!(removed, 0, "a held session collects nothing it adopted");
    assert!(
        trash.requests().is_empty(),
        "a pre-session payload in a held session never reaches the Trash"
    );
    for path in [&report, &screenshot, &notes] {
        assert!(path.exists(), "{} must survive adoption", path.display());
    }
    assert_eq!(
        cache.len(),
        3,
        "the protected payloads are adopted over the bound instead of destroyed"
    );
}

// REG-T145-1: see docs/regressions.md
#[test]
fn a_payload_the_persisted_shelf_references_is_never_evicted_by_the_bound() {
    let tmp = TempDir::new("referenced");
    let trash = RecordingTrash::new(tmp.path().join("Trash"));
    let referenced = preexisting_payload(&tmp, "0002-Quarterly Report.pdf", 10, b"report");
    let unreferenced =
        preexisting_payload(&tmp, "Screenshot 0123456789abcdef.png", 20, b"screenshot");
    let newest = preexisting_payload(&tmp, "0003-Notes.txt", 30, b"notes");
    let mut cache = cache_in(&tmp, 2);

    let removed = cache
        .adopt_preexisting_payloads(std::slice::from_ref(&referenced), &[], &trash)
        .expect("the adoption scan runs");

    assert_eq!(removed, 1);
    assert!(referenced.exists(), "a referenced payload is never evicted");
    assert_eq!(
        trash.requests(),
        vec![TrashRequest {
            source: unreferenced.clone(),
            friendly_name: String::from("Screenshot.png"),
        }],
        "the oldest unreferenced payload is the one that leaves"
    );
    assert!(newest.exists());
    assert_eq!(cache.len(), 2);
}

// REG-T145-1: see docs/regressions.md
#[test]
fn a_refused_trash_keeps_the_payload_and_logs_shelf_trash_failed() {
    let tmp = TempDir::new("refused");
    let log_path = tmp.path().join("Glance.log");
    assert!(
        diag::start(diag::Config::new(&log_path)),
        "test owns the process log"
    );

    let report = preexisting_payload(&tmp, "0002-Quarterly Report.pdf", 10, b"report");
    let screenshot =
        preexisting_payload(&tmp, "Screenshot 0123456789abcdef.png", 20, b"screenshot");
    let notes = preexisting_payload(&tmp, "0003-Notes.txt", 30, b"notes");
    let mut cache = cache_in(&tmp, 2);

    let removed = cache
        .adopt_preexisting_payloads(&[], &[], &RefusingTrash)
        .expect("a refused Trash is not an adoption error");

    assert_eq!(removed, 0, "nothing leaves the cache without the Trash");
    for path in [&report, &screenshot, &notes] {
        assert!(
            path.exists(),
            "{} must survive a refused Trash",
            path.display()
        );
    }
    assert_eq!(cache.len(), 3);

    assert!(diag::flush(Duration::from_secs(2)), "log flushes");
    let log = fs::read_to_string(&log_path).expect("read product log");
    assert!(
        log.contains("code=shelf.trash_failed "),
        "a refused Trash is logged:\n{log}"
    );
    assert!(
        !log.contains(&report.display().to_string()),
        "a payload path is personal content and must be hashed:\n{log}"
    );
    assert!(
        !log.contains("Quarterly Report.pdf"),
        "the friendly Trash name is personal content and must be hashed:\n{log}"
    );
}

// REG-T145-1: see docs/regressions.md
#[test]
fn a_cache_used_before_any_adoption_policy_keeps_every_adopted_payload() {
    let tmp = TempDir::new("no-policy");
    let report = preexisting_payload(&tmp, "0002-Quarterly Report.pdf", 10, b"report");
    let screenshot =
        preexisting_payload(&tmp, "Screenshot 0123456789abcdef.png", 20, b"screenshot");
    let notes = preexisting_payload(&tmp, "0003-Notes.txt", 30, b"notes");
    let mut cache = cache_in(&tmp, 2);

    // The lazy scan cannot know which payloads are owned, so it only adopts. It refuses the new
    // payload because the adopted cache is over bound; it never removes one.
    let refused = cache.materialize_bytes(
        "New",
        "txt",
        b"a payload created in this session",
        DropCacheRetention::Transient,
    );
    assert!(
        matches!(refused, Err(DropPayloadError::CacheFull { .. })),
        "an over-bound adopted cache refuses the new payload instead of deleting an old one"
    );

    for path in [&report, &screenshot, &notes] {
        assert!(
            path.exists(),
            "{} must survive the lazy adoption scan",
            path.display()
        );
    }
    assert_eq!(cache.len(), 3);
}
