//! Removed or evicted Glance-owned copies go to the user's Trash, never to `unlink`
//! (spec #88 decision 9, 05 §9 Q1).
//!
//! The tests drive the Shelf's own remove and cap-eviction paths, then run the product's one
//! persistence path ([`ShelfStore::save_then_collect`]) with a recording Trash seam. A Finder
//! reference must never reach the Trash because Glance does not own it.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::drop::DropZone;
use glance_core::drop_payload::{
    DropCache, DropCacheLimits, DropCacheRetention, PayloadTrash, TrashError,
};
use glance_core::machine::{NotchConfig, NotchSession};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent};
use glance_core::shelf::{ShelfEntry, ShelfStore};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-core-shelf-trash-{}-{tag}-{id}",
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
        uuid: "MBP-SHELF-TRASH-UUID".into(),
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

fn retained_paths(items: &[ShelfEntry]) -> Vec<PathBuf> {
    items
        .iter()
        .filter_map(|item| item.path().map(Path::to_path_buf))
        .collect()
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(33);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(b"IHDR");
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&[8, 6, 0, 0, 0]);
    out.extend_from_slice(&[0, 0, 0, 0]);
    out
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

    fn names(&self) -> Vec<String> {
        self.requests()
            .into_iter()
            .map(|request| request.friendly_name)
            .collect()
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

fn cache_in(tmp: &TempDir) -> DropCache {
    DropCache::new(tmp.path().join("Drop Cache"), DropCacheLimits::default())
}

fn save_and_collect(
    store: &ShelfStore,
    items: &[ShelfEntry],
    cache: &mut DropCache,
    trash: &RecordingTrash,
) {
    store
        .save_then_collect(items, |plan| {
            cache.retain_only_except(&retained_paths(plan.items), plan.protected, trash)
        })
        .expect("the shelf save succeeds");
}

fn loaded_empty_store(tmp: &TempDir) -> ShelfStore {
    let store = ShelfStore::new(tmp.path().join("shelf.json"));
    store.save(&[]).expect("seed an empty, valid shelf.json");
    let loaded = store.load_or_empty();
    assert_eq!(loaded.status, glance_core::shelf::ShelfLoadStatus::Loaded);
    store
}

// REG-T94-1: see docs/regressions.md
#[test]
fn removing_a_pasted_image_sends_its_glance_owned_copy_to_the_trash_with_its_friendly_name() {
    let tmp = TempDir::new("remove-image");
    let store = loaded_empty_store(&tmp);
    let trash = RecordingTrash::new(tmp.path().join("Trash"));
    let mut cache = cache_in(&tmp);

    let image = png(20, 20);
    let payload = cache
        .materialize_image_content_addressed("Screenshot", &image, DropCacheRetention::Retained)
        .expect("materialize the pasted image");
    let mut session = start_session();
    session.dispatch(PlatformEvent::ShelfImagePasted {
        path: payload.clone(),
        display_name: String::from("Screenshot"),
    });
    let items = last_saved(&session);
    save_and_collect(&store, &items, &mut cache, &trash);
    assert!(payload.exists(), "a referenced pasted image is kept");
    assert!(trash.requests().is_empty());

    let id = items[0].id().to_owned();
    session.dispatch(PlatformEvent::RemoveShelfItem { id });
    let items = last_saved(&session);
    assert!(items.is_empty());
    save_and_collect(&store, &items, &mut cache, &trash);

    assert!(
        !payload.exists(),
        "the removed payload left the content-addressed cache"
    );
    assert_eq!(
        trash.requests(),
        vec![TrashRequest {
            source: payload.clone(),
            friendly_name: String::from("Screenshot.png"),
        }],
        "the removed copy went to the Trash, once, under its human title"
    );
    let trashed = tmp.path().join("Trash").join("Screenshot.png");
    assert_eq!(
        fs::read(&trashed).expect("the trashed payload is recoverable"),
        image,
        "the Trash holds the user's bytes, not a placeholder"
    );
}

// REG-T94-1: see docs/regressions.md
#[test]
fn removing_a_received_file_promise_sends_it_to_the_trash_under_its_name() {
    let tmp = TempDir::new("remove-promise");
    let store = loaded_empty_store(&tmp);
    let trash = RecordingTrash::new(tmp.path().join("Trash"));
    let mut cache = cache_in(&tmp);

    let promise_source = tmp.file("Quarterly Report.pdf", b"the promised file");
    let payload = cache
        .materialize_file(&promise_source, DropCacheRetention::Retained)
        .expect("materialize the promised file");
    let mut session = start_session();
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::Shelf,
        paths: vec![payload.clone()],
    });
    let items = last_saved(&session);
    save_and_collect(&store, &items, &mut cache, &trash);
    assert!(payload.exists());

    let id = items[0].id().to_owned();
    session.dispatch(PlatformEvent::RemoveShelfItem { id });
    let items = last_saved(&session);
    save_and_collect(&store, &items, &mut cache, &trash);

    assert!(!payload.exists());
    assert_eq!(
        trash.names(),
        vec![String::from("Quarterly Report.pdf")],
        "a promised file keeps its own name in the Trash, without the cache prefix"
    );
    assert_eq!(
        fs::read(tmp.path().join("Trash").join("Quarterly Report.pdf"))
            .expect("the promised file is recoverable"),
        b"the promised file"
    );
}

// REG-T94-1: see docs/regressions.md
#[test]
fn the_seventeenth_item_eviction_sends_the_oldest_glance_owned_copy_to_the_trash() {
    let tmp = TempDir::new("cap-eviction");
    let store = loaded_empty_store(&tmp);
    let trash = RecordingTrash::new(tmp.path().join("Trash"));
    let mut cache = cache_in(&tmp);
    let mut session = start_session();

    let mut payloads = Vec::new();
    for index in 0..17u32 {
        let payload = cache
            .materialize_image_content_addressed(
                "Pasted Image",
                &png(10 + index, 10),
                DropCacheRetention::Retained,
            )
            .expect("materialize a pasted image");
        payloads.push(payload.clone());
        session.dispatch(PlatformEvent::ShelfImagePasted {
            path: payload,
            display_name: String::from("Pasted Image"),
        });
        // The cache collection runs after each durable save, exactly as the worker does it.
        let items = last_saved(&session);
        save_and_collect(&store, &items, &mut cache, &trash);
    }

    let items = last_saved(&session);
    assert_eq!(items.len(), 16, "the Shelf cap is unchanged");
    assert!(
        items
            .iter()
            .all(|item| item.path() != Some(payloads[0].as_path())),
        "the 17th item evicts the oldest entry"
    );
    assert!(
        !payloads[0].exists(),
        "the evicted copy left the content-addressed cache"
    );
    assert_eq!(
        trash.requests(),
        vec![TrashRequest {
            source: payloads[0].clone(),
            friendly_name: String::from("Pasted Image.png"),
        }],
        "only the evicted Glance-owned copy was trashed"
    );
    assert_eq!(
        fs::read(tmp.path().join("Trash").join("Pasted Image.png"))
            .expect("the evicted copy is recoverable"),
        png(10, 10),
        "cap eviction is recoverable instead of destructive"
    );
    for payload in &payloads[1..] {
        assert!(payload.exists(), "the 16 surviving payloads are kept");
    }
}

// REG-T94-1: see docs/regressions.md
#[test]
fn removing_a_finder_reference_never_touches_the_original() {
    let tmp = TempDir::new("finder-reference");
    let store = loaded_empty_store(&tmp);
    let trash = RecordingTrash::new(tmp.path().join("Trash"));
    let mut cache = cache_in(&tmp);

    let original = tmp.file("Quarterly Report.pdf", b"the user's only copy");
    let mut session = start_session();
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::Shelf,
        paths: vec![original.clone()],
    });
    let items = last_saved(&session);
    save_and_collect(&store, &items, &mut cache, &trash);

    let id = items[0].id().to_owned();
    session.dispatch(PlatformEvent::RemoveShelfItem { id });
    let items = last_saved(&session);
    save_and_collect(&store, &items, &mut cache, &trash);

    assert_eq!(
        fs::read(&original).expect("the Finder reference still exists"),
        b"the user's only copy"
    );
    assert!(
        trash.requests().is_empty(),
        "Glance never trashes a file it does not own: {:?}",
        trash.requests()
    );
}

// REG-T94-1: see docs/regressions.md
#[test]
fn unreferenced_payloads_adopted_from_a_previous_session_are_trashed_with_a_human_name() {
    let tmp = TempDir::new("adopted");
    let store = loaded_empty_store(&tmp);
    let trash = RecordingTrash::new(tmp.path().join("Trash"));

    // Files left by a previous session: a promised report (numeric cache prefix) and a
    // content-addressed screenshot. The next cache use adopts them as retained payloads.
    let cache_root = tmp.path().join("Drop Cache");
    fs::create_dir_all(&cache_root).expect("create cache root");
    let report = cache_root.join("0002-Quarterly Report.pdf");
    fs::write(&report, b"old promise").expect("write adopted report");
    let screenshot = cache_root.join("Screenshot 0123456789abcdef.png");
    fs::write(&screenshot, b"old screenshot").expect("write adopted screenshot");

    let mut cache = cache_in(&tmp);
    let kept = cache
        .materialize_bytes(
            "Keep",
            "png",
            b"a new payload that stays referenced",
            DropCacheRetention::Retained,
        )
        .expect("first cache use adopts the previous session's files");
    let items = vec![ShelfEntry::from_path(&kept)];
    save_and_collect(&store, &items, &mut cache, &trash);

    assert!(!report.exists() && !screenshot.exists());
    let mut names = trash.names();
    names.sort();
    assert_eq!(
        names,
        vec![
            String::from("Quarterly Report.pdf"),
            String::from("Screenshot.png"),
        ],
        "the Trash names are human names, never the cache prefix or content hash"
    );
    assert_eq!(
        fs::read(tmp.path().join("Trash").join("Quarterly Report.pdf"))
            .expect("adopted promise is recoverable"),
        b"old promise"
    );
}
