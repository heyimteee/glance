//! Shelf durability: a corrupt or unreadable save file, a failed save, and the startup snapshot
//! must never let cache collection delete the only copy of pasted content (05-F1, 05-F3, 12-F3).

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::drop::DropZone;
use glance_core::drop_payload::{
    DropCache, DropCacheLimits, DropCacheRetention, PayloadTrash, TrashError,
};
use glance_core::machine::{NotchConfig, NotchSession};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent};
use glance_core::shelf::{
    BookmarkValidation, ShelfCollection, ShelfEntry, ShelfLoadStatus, ShelfStore,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-core-shelf-durability-{}-{tag}-{id}",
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

fn mbp_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MBP-SHELF-DURABILITY-UUID".into(),
        display_id: 1,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 657.0,
        aux_top_right_width: 657.0,
        is_primary: true,
    }
}

fn fast_config() -> NotchConfig {
    NotchConfig {
        hover_delay: Duration::from_millis(200),
        leave_delay: Duration::from_millis(250),
        deep_dormant_timeout: Duration::from_secs(60),
        hover_wake_in_fullscreen: true,
    }
}

fn start_session() -> NotchSession<FakePlatform> {
    NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]))
}

fn last_saved(session: &NotchSession<FakePlatform>) -> Vec<ShelfEntry> {
    session
        .platform()
        .commands()
        .iter()
        .rev()
        .find_map(|command| match command {
            PlatformCommand::SaveShelf(items) => Some(items.clone()),
            _ => None,
        })
        .expect("the mutation emits one SaveShelf")
}

/// The cache keep list the product derives from the item set it is about to persist.
fn retained_paths(items: &[ShelfEntry]) -> Vec<PathBuf> {
    items
        .iter()
        .filter_map(|item| item.path().map(Path::to_path_buf))
        .collect()
}

fn cache_in(tmp: &TempDir) -> DropCache {
    DropCache::new(tmp.path().join("Drop Cache"), DropCacheLimits::default())
}

/// Test-only Trash: moves the payload into a sibling `Trash` directory, like the macOS
/// `NSFileManager` adapter moves it into the user's Trash.
struct TestTrash(PathBuf);

impl TestTrash {
    fn new(root: impl Into<PathBuf>) -> Self {
        Self(root.into())
    }
}

impl PayloadTrash for TestTrash {
    fn trash(&self, path: &Path, friendly_name: &str) -> Result<(), TrashError> {
        fs::create_dir_all(&self.0).expect("create fake Trash");
        fs::rename(path, self.0.join(friendly_name))
            .map_err(|err| TrashError::new("test", err.to_string()))
    }
}

// REG-T93-1: see docs/regressions.md
#[test]
fn a_corrupt_shelf_keeps_its_backup_and_never_collects_cached_payloads_after_a_drop() {
    let tmp = TempDir::new("corrupt-drop");
    let shelf_path = tmp.path().join("shelf.json");
    let corrupt = b"{\"version\":1,\"items\":[";
    fs::write(&shelf_path, corrupt).expect("write corrupt shelf.json");
    let store = ShelfStore::new(&shelf_path);

    // A payload left by the previous session. It is the only copy of a pasted screenshot, so
    // the cache scan that runs on first use adopts it as a Shelf-owned retained file.
    let cache_root = tmp.path().join("Drop Cache");
    fs::create_dir_all(&cache_root).expect("create cache root");
    let payload = cache_root.join("0000-Pasted Image.png");
    fs::write(&payload, b"the only copy of a pasted screenshot").expect("write cached payload");
    store.record_preexisting_payloads([payload.clone()]);

    // Startup load recovers from the unreadable file, keeps it byte-for-byte as a timestamped
    // backup, and enters the process-wide recovery state.
    let loaded = store.load_or_empty();
    assert!(matches!(
        loaded.status,
        ShelfLoadStatus::RecoveredFromCorrupt { .. }
    ));
    assert!(loaded.items.is_empty());
    assert!(store.recovery_held());
    let backup = loaded
        .quarantined
        .expect("the unreadable file is kept as a timestamped backup");
    assert_eq!(fs::read(&backup).expect("read backup"), corrupt);
    assert!(!shelf_path.exists(), "the unreadable file was moved aside");

    // One drop, exactly as the worker receives it.
    let mut session = start_session();
    let dropped = tmp.file("Dropped.pdf", b"a newly dropped file");
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::Shelf,
        paths: vec![dropped],
    });
    let items = last_saved(&session);

    // The first cache use in this process adopts the previous session's file as a retained
    // entry, exactly as a paste or image drop does before its SaveShelf.
    let mut cache = cache_in(&tmp);
    let trash = TestTrash::new(tmp.path().join("Trash"));
    let session_payload = cache
        .materialize_bytes(
            "New Drop",
            "png",
            b"a new payload",
            DropCacheRetention::Retained,
        )
        .expect("first cache use prepares the existing entries");

    let commit = store
        .save_then_collect(&items, |plan| {
            cache.retain_only_except(&retained_paths(plan.items), plan.protected, &trash)
        })
        .expect("the recovered shelf persists the new drop");
    assert!(
        payload.exists(),
        "a recovery load must never collect a payload that predates the session"
    );
    assert!(
        !session_payload.exists(),
        "payloads created during the session are collected as usual"
    );
    assert_eq!(commit.protected, 1);
    assert_eq!(commit.collected, ShelfCollection::Collected { removed: 1 });
    assert_eq!(
        store.load().expect("reload the new shelf").len(),
        1,
        "the drop is durable while the old payload is held"
    );
}

// REG-T93-1: see docs/regressions.md
#[test]
fn a_relaunched_missing_shelf_never_collects_payloads_from_the_previous_session() {
    let tmp = TempDir::new("missing-relaunch");
    // The corrupt file was quarantined by the previous launch, so this launch sees `Missing`.
    let shelf_path = tmp.path().join("shelf.json");
    assert!(!shelf_path.exists());
    let store = ShelfStore::new(&shelf_path);

    let cache_root = tmp.path().join("Drop Cache");
    fs::create_dir_all(&cache_root).expect("create cache root");
    let previous_payload = cache_root.join("0000-Pasted Image.png");
    fs::write(&previous_payload, b"only copy from the previous session")
        .expect("write previous payload");
    store.record_preexisting_payloads([previous_payload.clone()]);

    let loaded = store.load_or_empty();
    assert_eq!(loaded.status, ShelfLoadStatus::Missing);
    assert!(loaded.items.is_empty());

    let mut session = start_session();
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::Shelf,
        paths: vec![tmp.file("Dropped.pdf", b"drop")],
    });
    let items = last_saved(&session);

    let mut cache = cache_in(&tmp);
    let trash = TestTrash::new(tmp.path().join("Trash"));
    let session_payload = cache
        .materialize_bytes(
            "New Drop",
            "png",
            b"a payload created in this session",
            DropCacheRetention::Retained,
        )
        .expect("first cache use prepares the existing entries");
    let commit = store
        .save_then_collect(&items, |plan| {
            cache.retain_only_except(&retained_paths(plan.items), plan.protected, &trash)
        })
        .expect("the missing-shelf session saves its drop");
    assert!(
        previous_payload.exists(),
        "a Missing session must not collect a payload that predates the session"
    );
    assert!(
        !session_payload.exists(),
        "payloads created during this session are still collected"
    );
    assert_eq!(commit.protected, 1);
    assert_eq!(commit.collected, ShelfCollection::Collected { removed: 1 });
}

// REG-T93-1: see docs/regressions.md
#[test]
fn a_valid_loaded_session_still_collects_unreferenced_payloads() {
    let tmp = TempDir::new("loaded-collects");
    let shelf_path = tmp.path().join("shelf.json");
    let store = ShelfStore::new(&shelf_path);
    let keep = ShelfEntry::from_path(tmp.file("Keep.pdf", b"keep"));
    store
        .save(std::slice::from_ref(&keep))
        .expect("seed a valid shelf");

    let cache_root = tmp.path().join("Drop Cache");
    fs::create_dir_all(&cache_root).expect("create cache root");
    let old_payload = cache_root.join("0000-Old.png");
    fs::write(&old_payload, b"unreferenced payload").expect("write old payload");
    store.record_preexisting_payloads([old_payload.clone()]);

    let loaded = store.load_or_empty();
    assert_eq!(loaded.status, ShelfLoadStatus::Loaded);

    let mut cache = cache_in(&tmp);
    let trash = TestTrash::new(tmp.path().join("Trash"));
    let session_payload = cache
        .materialize_bytes(
            "New Drop",
            "png",
            b"a payload created in this session",
            DropCacheRetention::Retained,
        )
        .expect("first cache use prepares the existing entries");
    let commit = store
        .save_then_collect(std::slice::from_ref(&keep), |plan| {
            cache.retain_only_except(&retained_paths(plan.items), plan.protected, &trash)
        })
        .expect("the loaded session saves");
    assert!(
        !old_payload.exists(),
        "a Loaded session still collects an unreferenced payload"
    );
    assert!(!session_payload.exists());
    assert_eq!(commit.protected, 0);
    assert_eq!(commit.collected, ShelfCollection::Collected { removed: 2 });
}

// REG-T93-1: see docs/regressions.md
#[test]
fn a_failed_validation_protects_pre_session_payloads() {
    let tmp = TempDir::new("validation-failed");
    let shelf_path = tmp.path().join("shelf.json");
    let store = ShelfStore::new(&shelf_path);
    let keep = ShelfEntry::from_path(tmp.file("Keep.pdf", b"keep"));
    store
        .save(std::slice::from_ref(&keep))
        .expect("seed a valid shelf");

    let cache_root = tmp.path().join("Drop Cache");
    fs::create_dir_all(&cache_root).expect("create cache root");
    let previous_payload = cache_root.join("0000-Pasted Image.png");
    fs::write(&previous_payload, b"only copy from the previous session")
        .expect("write previous payload");
    store.record_preexisting_payloads([previous_payload.clone()]);

    let loaded = store.load_or_empty();
    assert_eq!(loaded.status, ShelfLoadStatus::Loaded);
    // A startup-validation spawn failure or contained panic marks the session failed.
    store.mark_validation_failed();

    let mut cache = cache_in(&tmp);
    let trash = TestTrash::new(tmp.path().join("Trash"));
    let session_payload = cache
        .materialize_bytes(
            "New Drop",
            "png",
            b"a payload created in this session",
            DropCacheRetention::Retained,
        )
        .expect("first cache use prepares the existing entries");
    let commit = store
        .save_then_collect(std::slice::from_ref(&keep), |plan| {
            cache.retain_only_except(&retained_paths(plan.items), plan.protected, &trash)
        })
        .expect("the failed-validation session saves");
    assert!(
        previous_payload.exists(),
        "a failed validation must not collect a payload that predates the session"
    );
    assert!(
        !session_payload.exists(),
        "payloads created during this session are still collected"
    );
    assert_eq!(commit.protected, 1);
    assert_eq!(commit.collected, ShelfCollection::Collected { removed: 1 });
}

// REG-T93-1: see docs/regressions.md
#[test]
fn a_non_clean_session_without_a_cache_snapshot_holds_all_collection() {
    let tmp = TempDir::new("no-snapshot");
    let store = ShelfStore::new(tmp.path().join("shelf.json"));
    let loaded = store.load_or_empty();
    assert_eq!(loaded.status, ShelfLoadStatus::Missing);
    // Deliberately no `record_preexisting_payloads`: a caller that cannot say what predates the
    // session must not collect anything.

    let mut cache = cache_in(&tmp);
    let trash = TestTrash::new(tmp.path().join("Trash"));
    let session_payload = cache
        .materialize_bytes(
            "New Drop",
            "png",
            b"a payload created in this session",
            DropCacheRetention::Retained,
        )
        .expect("materialize a session payload");
    let commit = store
        .save_then_collect(&[], |plan| {
            cache.retain_only_except(&retained_paths(plan.items), plan.protected, &trash)
        })
        .expect("the session saves");
    assert_eq!(commit.collected, ShelfCollection::HeldForUnknownCache);
    assert!(
        session_payload.exists(),
        "a non-clean session without a cache snapshot collects nothing"
    );
}

// REG-T93-1: see docs/regressions.md
#[test]
fn an_unreadable_cache_snapshot_holds_all_collection() {
    let tmp = TempDir::new("unknown-cache");
    let store = ShelfStore::new(tmp.path().join("shelf.json"));
    let loaded = store.load_or_empty();
    assert_eq!(loaded.status, ShelfLoadStatus::Missing);

    // The product calls this when the cache root cannot be listed at startup.
    store.hold_all_collection();

    let mut cache = cache_in(&tmp);
    let trash = TestTrash::new(tmp.path().join("Trash"));
    let session_payload = cache
        .materialize_bytes(
            "New Drop",
            "png",
            b"a payload created in this session",
            DropCacheRetention::Retained,
        )
        .expect("materialize a session payload");
    let commit = store
        .save_then_collect(&[], |plan| {
            cache.retain_only_except(&retained_paths(plan.items), plan.protected, &trash)
        })
        .expect("the session saves");
    assert_eq!(commit.collected, ShelfCollection::HeldForUnknownCache);
    assert!(
        session_payload.exists(),
        "an unknown pre-session cache means nothing is collected"
    );
}

// REG-T93-1: see docs/regressions.md
#[test]
fn a_failed_save_never_collects_cached_payloads() {
    let tmp = TempDir::new("failed-save");
    let shelf_path = tmp.path().join("shelf.json");
    let store = ShelfStore::new(&shelf_path);
    let seed = ShelfEntry::from_path(tmp.file("Seed.pdf", b"seed"));
    store.save(std::slice::from_ref(&seed)).expect("seed save");

    let mut cache = cache_in(&tmp);
    let trash = TestTrash::new(tmp.path().join("Trash"));
    let payload = cache
        .materialize_bytes(
            "Pasted Image",
            "png",
            b"the only copy of a pasted screenshot",
            DropCacheRetention::Retained,
        )
        .expect("materialize a retained payload");

    // Make the next atomic rename fail deterministically: the save target is a directory.
    fs::remove_file(&shelf_path).expect("remove seed file");
    fs::create_dir(&shelf_path).expect("occupy the save path with a directory");

    let collected = Cell::new(false);
    let result = store.save_then_collect(std::slice::from_ref(&seed), |plan| {
        collected.set(true);
        cache.retain_only_except(&retained_paths(plan.items), &[], &trash)
    });

    assert!(result.is_err(), "the save fails");
    assert!(
        !collected.get(),
        "collection must not run after a failed save"
    );
    assert!(
        payload.exists(),
        "a failed save never deletes a cached payload"
    );
}

// REG-T93-1: see docs/regressions.md
#[test]
fn the_startup_fence_releases_once_the_machine_applies_the_snapshot() {
    let tmp = TempDir::new("startup-ack");
    let shelf_path = tmp.path().join("shelf.json");
    let store = ShelfStore::new(&shelf_path);
    let keep = ShelfEntry::from_path(tmp.file("Keep.pdf", b"keep"));
    let remove = ShelfEntry::from_path(tmp.file("Remove.pdf", b"remove"));
    store.save(&[keep.clone(), remove]).expect("seed shelf");

    let loaded = store.load_or_empty();
    assert_eq!(loaded.items.len(), 2);

    // The machine has not applied the startup snapshot yet: a save that omits one snapshot
    // item is held, because it may be a pre-merge drop-only view.
    let held = store
        .save_then_collect(std::slice::from_ref(&keep), |_| 0)
        .expect("pre-merge save");
    assert_eq!(held.collected, ShelfCollection::HeldForStartup);

    // The main thread dispatches `ShelfItemsLoaded` and releases the fence in the same turn.
    // A later save that omits an item is a real removal and collection resumes.
    store.mark_startup_applied();
    let released = store
        .save_then_collect(std::slice::from_ref(&keep), |_| 0)
        .expect("post-merge save");
    assert_eq!(
        released.collected,
        ShelfCollection::Collected { removed: 0 }
    );
}

// REG-T93-1: see docs/regressions.md
#[test]
fn startup_validation_never_writes_and_the_worker_persists_the_merged_shelf() {
    let tmp = TempDir::new("startup-order");
    let shelf_path = tmp.path().join("shelf.json");
    let store = ShelfStore::new(&shelf_path);
    let keep = ShelfEntry::from_path(tmp.file("Keep.pdf", b"keep"));
    let prune = ShelfEntry::from_path(tmp.file("Gone.pdf", b"gone"));
    let prune_path = prune.path().expect("file path").to_path_buf();
    store
        .save(&[keep.clone(), prune.clone()])
        .expect("seed shelf");

    // The startup snapshot is read before the validation thread starts.
    let loaded = store.load_or_empty();
    assert_eq!(loaded.items.len(), 2);

    // A drop reaches the machine before the startup snapshot is validated and dispatched.
    let mut session = start_session();
    let dropped = tmp.file("Dropped.pdf", b"drop");
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::Shelf,
        paths: vec![dropped],
    });
    let premerge = last_saved(&session);
    assert_eq!(premerge.len(), 1);
    let first = store
        .save_then_collect(&premerge, |_| 0)
        .expect("the pre-merge drop saves");
    assert_eq!(
        first.collected,
        ShelfCollection::HeldForStartup,
        "a save that omits the startup snapshot is a partial view"
    );
    let premerge_bytes = fs::read(&shelf_path).expect("read pre-merge shelf");

    // Startup validation finishes later. Its result is read-only, so it cannot clobber the
    // worker's newer save even though it was started first.
    let validated = store.validate_loaded(loaded, |file| {
        if file.path == prune_path {
            BookmarkValidation::Invalid
        } else {
            BookmarkValidation::Valid {
                resolved_path: file.path.clone(),
                file_size: 1,
                is_dir: false,
            }
        }
    });
    assert!(validated.dirty);
    assert_eq!(validated.pruned_count, 1);
    assert_eq!(
        fs::read(&shelf_path).expect("read shelf after validation"),
        premerge_bytes,
        "startup validation must never act as a second writer"
    );

    // The machine merges the validated startup snapshot with the drop it already holds; the
    // single writer then persists the merged shelf and collection resumes.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfItemsLoaded(validated.items));
    let merged = last_saved(&session);
    assert_eq!(merged.len(), 2, "keep + dropped; the pruned file is gone");
    let second = store
        .save_then_collect(&merged, |_| 0)
        .expect("the merged shelf saves");
    assert_eq!(second.collected, ShelfCollection::Collected { removed: 0 });
    assert!(second.generation > first.generation);

    let reloaded = store.load().expect("reload merged shelf");
    assert_eq!(reloaded.len(), 2);
    assert!(
        reloaded
            .iter()
            .any(|item| item.display_name() == "Keep.pdf")
    );
    assert!(
        reloaded
            .iter()
            .any(|item| item.display_name() == "Dropped.pdf")
    );
    assert!(
        !reloaded
            .iter()
            .any(|item| item.display_name() == "Gone.pdf")
    );
}
