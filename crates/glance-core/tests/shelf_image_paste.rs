//! Pasted clipboard image titles (`#58`).
//!
//! The on-disk cache name stays content-addressed (so the same bytes are staged once), while
//! the Shelf shows a human title persisted as an optional override on the file entry:
//! "Screenshot" for a macOS screenshot signature, otherwise "Pasted Image". Ordinary files
//! and old `shelf.json` documents without the field must keep their real file name.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchPhase, NotchSession, NotchTab};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, ShelfClipboardItem};
use glance_core::shelf::{ShelfEntry, ShelfLoadStatus, ShelfStore};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-core-shelf-image-paste-{}-{tag}-{id}",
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

fn mbp_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MBP-SHELF-IMAGE-UUID".into(),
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

fn cached_image_path() -> PathBuf {
    PathBuf::from(
        "/Users/tester/Library/Application Support/Glance/Drop Cache/\
         Pasted Image 0123456789abcdef.png",
    )
}

#[test]
fn a_pasted_screenshot_shows_a_human_title_not_the_content_hash() {
    let path = cached_image_path();
    let mut session = start_session();
    session.dispatch(PlatformEvent::ShelfImagePasted {
        path: path.clone(),
        display_name: String::from("Screenshot"),
    });

    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
    assert_eq!(session.machine().active_tab(), NotchTab::Shelf);
    assert_eq!(session.machine().shelf().page(), 0);

    let items = session.machine().shelf().items();
    assert_eq!(items.len(), 1);
    let file = items[0].as_file().expect("a pasted image is a file entry");
    assert_eq!(
        items[0].display_name(),
        "Screenshot",
        "the Shelf title must be the human name"
    );
    assert!(
        !items[0].display_name().contains("0123456789abcdef"),
        "the content hash must never reach the tile title"
    );
    assert_eq!(
        file.display_name, "Pasted Image 0123456789abcdef.png",
        "the real on-disk name stays available for bookmarks and paths"
    );
    assert_eq!(
        file.display_name_override.as_deref(),
        Some("Screenshot"),
        "the override is the only persisted title change"
    );
    assert_eq!(file.path, path);
    assert_eq!(
        session.machine().shelf().selected_id(),
        Some(file.id.as_str())
    );
    assert!(session.machine().shelf().is_highlighted(&file.id));

    let commands = session.platform().commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            PlatformCommand::PrepareShelfItem { path: prepared, .. } if prepared == &path
        )),
        "the pasted image is prepared like any other pasted file"
    );
    let saved: Vec<&Vec<ShelfEntry>> = commands
        .iter()
        .filter_map(|command| match command {
            PlatformCommand::SaveShelf(items) => Some(items),
            _ => None,
        })
        .collect();
    assert_eq!(saved.len(), 1, "one atomic save for the paste");
    assert_eq!(
        saved[0][0]
            .as_file()
            .and_then(|file| file.display_name_override.as_deref()),
        Some("Screenshot"),
        "the override must be persisted with the entry"
    );
}

// REG-041: see docs/regressions.md
#[test]
fn a_generic_pasted_image_uses_pasted_image_and_repeats_do_not_duplicate() {
    let path = cached_image_path();
    let mut session = start_session();
    session.dispatch(PlatformEvent::ShelfImagePasted {
        path: path.clone(),
        display_name: String::from("Pasted Image"),
    });
    // The same clipboard image pasted again is deduplicated by its content-addressed path.
    session.dispatch(PlatformEvent::ShelfImagePasted {
        path: path.clone(),
        display_name: String::from("Pasted Image"),
    });

    let items = session.machine().shelf().items();
    assert_eq!(items.len(), 1, "a repeat paste must not duplicate");
    assert_eq!(items[0].display_name(), "Pasted Image");
    assert_eq!(
        items[0]
            .as_file()
            .and_then(|file| file.display_name_override.as_deref()),
        Some("Pasted Image")
    );
}

// REG-044: see docs/regressions.md
#[test]
fn a_repeat_image_paste_presents_the_existing_entry_on_its_page() {
    let path = cached_image_path();
    let mut session = start_session();
    session.dispatch(PlatformEvent::ShelfImagePasted {
        path: path.clone(),
        display_name: String::from("Pasted Image"),
    });
    let image_id = session.machine().shelf().items()[0].id().to_string();

    // Push the image to page 1, then leave the Shelf tab. A second paste of the same image is
    // not a duplicate; it must present the existing entry where it lives.
    for name in ["A", "B", "C", "D"] {
        session.dispatch(PlatformEvent::ShelfFilesPasted {
            paths: vec![PathBuf::from(format!(
                "/Users/tester/Desktop/repeat-{name}.pdf"
            ))],
        });
    }
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Home));
    assert_eq!(session.machine().shelf().items().len(), 5);
    assert_eq!(session.machine().shelf().page(), 0);

    session.dispatch(PlatformEvent::ShelfImagePasted {
        path: path.clone(),
        display_name: String::from("Pasted Image"),
    });

    let shelf = session.machine().shelf();
    assert_eq!(shelf.items().len(), 5, "a repeat paste must not duplicate");
    assert_eq!(
        session.machine().active_tab(),
        NotchTab::Shelf,
        "the repeat paste must reveal the Shelf"
    );
    assert_eq!(
        shelf.page(),
        1,
        "the Shelf must page to the existing image (index 4)"
    );
    assert_eq!(
        shelf.selected_id(),
        Some(image_id.as_str()),
        "the existing image is selected for the repeat paste"
    );
    assert!(
        shelf.is_highlighted(&image_id),
        "the existing image is highlighted like a fresh paste"
    );
    assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
}

#[test]
fn ordinary_pasted_files_never_get_a_display_name_override() {
    let tmp = TempDir::new("ordinary-file");
    let path = tmp.path().join("Budget.pdf");
    fs::write(&path, b"not an image").expect("write file");

    let mut session = start_session();
    session.dispatch(PlatformEvent::ShelfFilesPasted {
        paths: vec![path.clone()],
    });

    let items = session.machine().shelf().items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].display_name(), "Budget.pdf");
    assert!(
        items[0]
            .as_file()
            .and_then(|file| file.display_name_override.as_deref())
            .is_none(),
        "only pasted images carry a title override"
    );
}

#[test]
fn a_pasted_image_copies_from_its_friendly_export_path() {
    let tmp = TempDir::new("export");
    let cached = tmp.path().join("Pasted Image 0123456789abcdef.png");
    let export = tmp
        .path()
        .join("Exports")
        .join("0123456789abcdef")
        .join("Screenshot.png");
    fs::create_dir_all(export.parent().expect("export parent")).expect("create export dir");
    fs::write(&cached, b"image bytes").expect("write cached image");
    fs::write(&export, b"image bytes").expect("write export link stand-in");

    let mut session = start_session();
    session.dispatch(PlatformEvent::ShelfImagePasted {
        path: cached.clone(),
        display_name: String::from("Screenshot"),
    });
    let id = session.machine().shelf().items()[0].id().to_string();
    session.dispatch(PlatformEvent::ShelfItemPrepared {
        id: id.clone(),
        canonical_path: cached.clone(),
        bookmark_b64: None,
        file_size: 11,
        is_dir: false,
        export_path: Some(export.clone()),
    });

    let file = session
        .machine()
        .shelf()
        .get(&id)
        .expect("staged image")
        .as_file()
        .expect("file");
    assert_eq!(file.path, cached, "dedupe identity stays the cache path");
    assert_eq!(
        file.export_path.as_deref(),
        Some(export.as_path()),
        "the friendly export path is persisted"
    );
    assert_eq!(
        file.outgoing_path(),
        export.as_path(),
        "drag/copy use the friendly link when it exists"
    );

    session.dispatch(PlatformEvent::ShelfCopyRequested);
    let copied: Vec<PathBuf> = session
        .platform()
        .commands()
        .iter()
        .flat_map(|command| match command {
            PlatformCommand::WritePasteboardSelection { items } => items
                .iter()
                .filter_map(|item| match item {
                    ShelfClipboardItem::File(spec) => Some(spec.path.clone()),
                    ShelfClipboardItem::Text(_) => None,
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(
        copied,
        vec![export],
        "Cmd+V/Cmd+C must write the friendly file name, not the cache hash"
    );
}

#[test]
fn old_shelf_json_without_the_override_loads_and_new_json_round_trips_it() {
    let tmp = TempDir::new("serde");
    let store_path = tmp.path().join("shelf.json");
    let store = ShelfStore::new(&store_path);
    let cached = cached_image_path();

    // A v1.2 document predating the field must load unchanged.
    let old_json = format!(
        r#"{{"version":1,"items":[{{"id":"0123456789abcdef","display_name":"Pasted Image 0123456789abcdef.png","path":"{}","file_size":1200000,"category":"image","extension":"png"}}]}}"#,
        cached.to_string_lossy(),
    );
    fs::write(&store_path, old_json).expect("write old shelf.json");
    let loaded = store.load_or_empty();
    assert_eq!(loaded.status, ShelfLoadStatus::Loaded);
    assert_eq!(loaded.items.len(), 1);
    assert_eq!(
        loaded.items[0].display_name(),
        "Pasted Image 0123456789abcdef.png",
        "an old entry keeps its real name until it is pasted again"
    );
    assert!(
        loaded.items[0]
            .as_file()
            .expect("file entry")
            .display_name_override
            .is_none()
    );

    // Adding the override persists it and survives a reload.
    let mut entry = loaded.items[0].clone();
    entry
        .as_file_mut()
        .expect("file entry")
        .display_name_override = Some(String::from("Screenshot"));
    store.save(&[entry]).expect("save shelf.json");
    let raw = fs::read_to_string(&store_path).expect("read shelf.json");
    assert!(
        raw.contains("\"display_name_override\": \"Screenshot\""),
        "the override must be written: {raw}"
    );
    let reloaded = store.load_or_empty();
    assert_eq!(reloaded.items.len(), 1);
    assert_eq!(reloaded.items[0].display_name(), "Screenshot");
    assert_eq!(
        reloaded.items[0]
            .as_file()
            .expect("file entry")
            .display_name,
        "Pasted Image 0123456789abcdef.png",
        "resolved metadata and the raw name stay intact"
    );
}
