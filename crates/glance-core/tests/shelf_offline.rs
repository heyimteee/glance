//! Offline Shelf entries: a staged file on an ejected or unreadable volume survives startup
//! validation with an offline badge, refuses outbound actions, and becomes live again when the
//! path is reachable (05-F2, spec #88 decision 9).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use glance_core::diag;
use glance_core::display::{DisplayGeometry, Rect};
use glance_core::machine::{NotchConfig, NotchSession, NotchTab};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent};
use glance_core::share::ShareTarget;
use glance_core::shelf::{
    BookmarkValidation, ShelfEntry, ShelfPathAvailability, ShelfStore, classify_shelf_path,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-core-shelf-offline-{}-{tag}-{id}",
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
        uuid: "MBP-SHELF-OFFLINE-UUID".into(),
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

fn open_shelf(session: &mut NotchSession<FakePlatform>, items: Vec<ShelfEntry>) {
    session.dispatch(PlatformEvent::ShelfItemsLoaded(items));
    session.dispatch(PlatformEvent::ToggleNotch);
    session.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
}

fn offline_entry(path: impl Into<PathBuf>) -> ShelfEntry {
    let mut entry = ShelfEntry::from_path(path.into());
    entry.as_file_mut().expect("file entry").mark_offline();
    entry
}

fn commands_of<T>(
    session: &NotchSession<FakePlatform>,
    f: impl Fn(&PlatformCommand) -> Option<T>,
) -> Vec<T> {
    session.platform().commands().iter().filter_map(f).collect()
}

fn find_revalidated(session: &NotchSession<FakePlatform>) -> Option<Vec<ShelfEntry>> {
    session
        .platform()
        .commands()
        .iter()
        .find_map(|command| match command {
            PlatformCommand::RevalidateShelfItems(entries) => Some(entries.clone()),
            _ => None,
        })
}

// REG-T95-1: see docs/regressions.md
#[test]
fn an_unreachable_path_survives_validation_with_an_offline_marker_and_a_deleted_one_is_pruned() {
    let tmp = TempDir::new("ejected");
    let shelf_path = tmp.path().join("shelf.json");
    let store = ShelfStore::new(&shelf_path);

    // A file on a volume that will be ejected. Its mount point is the parent directory here.
    let volume = tmp.path().join("Volume");
    fs::create_dir_all(&volume).expect("create volume");
    let on_volume = volume.join("Photo.png");
    fs::write(&on_volume, b"only copy on the external drive").expect("write volume file");

    // A file deleted from a live directory: the parent is reachable, so this is a real deletion.
    let deleted = tmp.file("Deleted.txt", b"deleted");
    fs::remove_file(&deleted).expect("delete temp file");

    let kept = ShelfEntry::from_path(&on_volume);
    let gone = ShelfEntry::from_path(&deleted);
    let kept_path = kept.path().expect("kept path").to_path_buf();
    let gone_path = gone.path().expect("gone path").to_path_buf();
    store.save(&[kept, gone]).expect("seed shelf");
    let saved_bytes = fs::read(&shelf_path).expect("read seeded shelf");

    // Eject the volume: the mount point itself disappears while its parent stays reachable.
    fs::rename(&volume, tmp.path().join("Volume-away")).expect("eject volume");

    let validated = store.load_and_prune_existing();
    assert_eq!(
        validated.pruned_count, 1,
        "only the genuinely deleted file is pruned"
    );
    assert_eq!(validated.offline_count, 1);
    assert_eq!(validated.items.len(), 1, "offline entry stays on the Shelf");
    let offline = validated
        .items
        .iter()
        .find(|entry| entry.path() == Some(kept_path.as_path()))
        .expect("the ejected-volume entry survives");
    assert!(
        offline.is_offline(),
        "the ejected-volume entry is marked offline"
    );
    assert!(
        !validated
            .items
            .iter()
            .any(|entry| entry.path() == Some(gone_path.as_path())),
        "a deleted file is still removed"
    );
    assert_eq!(
        fs::read(&shelf_path).expect("read shelf after validation"),
        saved_bytes,
        "an absent volume must not rewrite shelf.json"
    );
}

// REG-T95-1: see docs/regressions.md
#[test]
fn the_offline_marker_clears_when_the_volume_returns() {
    let tmp = TempDir::new("returns");
    let shelf_path = tmp.path().join("shelf.json");
    let store = ShelfStore::new(&shelf_path);

    let volume = tmp.path().join("Volume");
    fs::create_dir_all(&volume).expect("create volume");
    let on_volume = volume.join("Photo.png");
    fs::write(&on_volume, b"comes back").expect("write volume file");
    let entry = ShelfEntry::from_path(&on_volume);
    store
        .save(std::slice::from_ref(&entry))
        .expect("seed shelf");

    fs::rename(&volume, tmp.path().join("Volume-away")).expect("eject volume");
    let offline = store.load_and_prune_existing();
    assert!(offline.items[0].is_offline());
    assert!(
        !offline.dirty,
        "an absent volume alone never dirties the persisted document"
    );

    // Plug the volume back in: the same persisted entry validates live with no badge.
    fs::rename(tmp.path().join("Volume-away"), &volume).expect("reconnect volume");
    let live = store.load_and_prune_existing();
    assert_eq!(live.offline_count, 0);
    assert!(!live.items[0].is_offline(), "the badge clears on return");
    assert_eq!(live.pruned_count, 0);
}

// REG-T95-1: see docs/regressions.md
#[test]
fn path_classification_separates_a_missing_entry_from_an_unreachable_volume() {
    let tmp = TempDir::new("classify");
    let live = tmp.file("Live.txt", b"live");
    assert_eq!(
        classify_shelf_path(&live, &std::io::Error::from(std::io::ErrorKind::NotFound)),
        ShelfPathAvailability::Live,
        "an existing path is live whatever the stale error says"
    );

    let missing = tmp.path().join("Missing.txt");
    let err = fs::metadata(&missing).expect_err("missing file");
    assert_eq!(
        classify_shelf_path(&missing, &err),
        ShelfPathAvailability::Missing,
        "a missing file in a reachable directory was deleted"
    );

    let ejected = tmp.path().join("Ejected").join("Photo.png");
    let err = fs::metadata(&ejected).expect_err("unreachable volume");
    assert_eq!(
        classify_shelf_path(&ejected, &err),
        ShelfPathAvailability::Offline,
        "a missing mount point is an absent volume, not a deletion"
    );

    let denied = tmp.path().join("Denied.txt");
    assert_eq!(
        classify_shelf_path(
            &denied,
            &std::io::Error::from(std::io::ErrorKind::PermissionDenied)
        ),
        ShelfPathAvailability::Offline,
        "an unreadable path is offline, never a deletion"
    );
}

// REG-T95-1: see docs/regressions.md
#[test]
fn an_offline_entry_refuses_copy_preview_share_and_reveal_but_can_be_removed() {
    let mut session = start_session();
    let offline = offline_entry("/Volumes/Ejected/Photo.png");
    let offline_id = offline.id().to_owned();
    let text = ShelfEntry::text("still available").expect("text entry");
    let text_id = text.id().to_owned();
    open_shelf(&mut session, vec![offline, text]);

    // The Shelf opens with the offline entry selected; adding the text makes a mixed selection.
    session.dispatch(PlatformEvent::ToggleShelfSelection {
        id: text_id.clone(),
    });
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::ShelfCopyRequested);
    let copied = commands_of(&session, |command| match command {
        PlatformCommand::WritePasteboardSelection { items } => Some(items.clone()),
        _ => None,
    });
    assert_eq!(copied.len(), 1, "the text still copies");
    assert_eq!(
        copied[0].len(),
        1,
        "the offline file is left out of the pasteboard write"
    );

    session.dispatch(PlatformEvent::ShelfQuickLookRequested);
    let previewed = commands_of(&session, |command| match command {
        PlatformCommand::PreviewShelfItems { entries } => Some(entries.clone()),
        _ => None,
    });
    assert_eq!(previewed.len(), 1, "the text still previews");
    assert!(
        !previewed[0].iter().any(|entry| entry.id() == offline_id),
        "an offline file is never handed to Quick Look"
    );

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShareShelfItem {
        id: offline_id.clone(),
        target: ShareTarget::AirDrop,
        anchor: None,
    });
    session.dispatch(PlatformEvent::ShareStagedShelfItems {
        target: ShareTarget::SystemShare,
        anchor: None,
    });
    session.dispatch(PlatformEvent::RevealShelfItem {
        id: offline_id.clone(),
    });
    assert!(
        !session.platform().commands().iter().any(|command| matches!(
            command,
            PlatformCommand::ShareItems { .. } | PlatformCommand::RevealShelfItem { .. }
        )),
        "Share, AirDrop and Reveal refuse an offline entry"
    );

    // Remove is the one action that always works: the user can still clear the stage.
    session.dispatch(PlatformEvent::RemoveShelfItem { id: offline_id });
    assert!(
        !session.machine().shelf().items().iter().any(|entry| {
            entry
                .path()
                .is_some_and(|path| path == Path::new("/Volumes/Ejected/Photo.png"))
        }),
        "an offline entry can be removed"
    );
}

// REG-T95-1: see docs/regressions.md
#[test]
fn opening_the_shelf_rechecks_offline_entries_and_a_returned_file_becomes_live_again() {
    let tmp = TempDir::new("revalidate");
    let returned = tmp.file("Returned.png", b"back again");
    let mut session = start_session();
    let offline = offline_entry(returned.clone());
    let id = offline.id().to_owned();
    open_shelf(&mut session, vec![offline]);

    let revalidated =
        find_revalidated(&session).expect("opening the Shelf rechecks offline entries");
    assert_eq!(revalidated.len(), 1);
    assert_eq!(revalidated[0].id(), id);

    // The worker resolved the path and reports it through the same prepared event a fresh drop
    // uses; the marker clears and a later outbound action works again.
    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfItemPrepared {
        id: id.clone(),
        canonical_path: returned.clone(),
        bookmark_b64: None,
        file_size: 9,
        is_dir: false,
        export_path: None,
    });
    assert!(
        !session
            .machine()
            .shelf()
            .get(&id)
            .expect("entry still staged")
            .is_offline(),
        "a reachable file is live again"
    );

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::ShelfCopyRequested);
    assert!(
        session
            .platform()
            .commands()
            .iter()
            .any(|command| matches!(command, PlatformCommand::WritePasteboardSelection { .. })),
        "the returned file is copyable again"
    );
}

// REG-T95-1: see docs/regressions.md
// REG-T95-1: see docs/regressions.md
#[test]
fn validation_logs_the_offline_count_without_personal_paths() {
    let tmp = TempDir::new("log");
    let log_path = tmp.path().join("Glance.log");
    assert!(
        diag::start(diag::Config::new(&log_path)),
        "test owns the process log"
    );
    let store = ShelfStore::new(tmp.path().join("shelf.json"));
    let offline = offline_entry(tmp.path().join("Ejected").join("Secret Project.mov"));

    let validated = store.validate_loaded(
        glance_core::shelf::LoadedShelf {
            items: vec![offline],
            status: glance_core::shelf::ShelfLoadStatus::Loaded,
            quarantined: None,
        },
        |_| BookmarkValidation::Offline,
    );
    assert_eq!(validated.offline_count, 1);

    assert!(diag::flush(Duration::from_secs(2)), "log flushes");
    let log = fs::read_to_string(&log_path).expect("read product log");
    assert!(
        log.contains("code=shelf.validation "),
        "startup validation keeps its event code:\n{log}"
    );
    assert!(
        log.contains("offline=1"),
        "the validation line records how many entries are offline:\n{log}"
    );
    assert!(
        !log.contains("Secret Project"),
        "personal paths never enter the log:\n{log}"
    );
}
