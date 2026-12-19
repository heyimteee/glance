//! #136 single-owner Shelf contract: one outbound resolver for every action, one storage
//! owner for save/cache/exports with a retention invariant, and one batched command reducer
//! so a 16-file drop emits strictly one save.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use glance_core::display::{DisplayGeometry, Rect};
use glance_core::drop::DropZone;
use glance_core::drop_payload::{DropCacheRetention, PayloadTrash, TrashError};
use glance_core::machine::{NotchConfig, NotchSession};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent};
use glance_core::shelf::{
    OutboundPurpose, ShelfCommand, ShelfEntry, ShelfFile, ShelfLoadStatus, ShelfOutboundResolver,
    ShelfSelectMode, ShelfState, ShelfStorage, StageBatch, StageSelection, normalize_path,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-core-shelf-single-owner-{}-{tag}-{id}",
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

/// Test-only Trash seam: moves the payload into a sibling Trash directory (or succeeds
/// without touching it when no collection is expected).
struct TestTrash {
    root: PathBuf,
}

impl TestTrash {
    fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

impl PayloadTrash for TestTrash {
    fn trash(&self, path: &Path, friendly_name: &str) -> Result<(), TrashError> {
        fs::create_dir_all(&self.root).map_err(|err| TrashError::new("test", err.to_string()))?;
        fs::rename(path, self.root.join(friendly_name))
            .map_err(|err| TrashError::new("test", err.to_string()))
    }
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

fn mbp_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MBP-SHELF-SINGLE-OWNER-UUID".into(),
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
        hover_delay: std::time::Duration::from_millis(200),
        leave_delay: std::time::Duration::from_millis(250),
        deep_dormant_timeout: std::time::Duration::from_secs(60),
        hover_wake_in_fullscreen: true,
    }
}

fn save_count(commands: &[PlatformCommand]) -> usize {
    commands
        .iter()
        .filter(|command| matches!(command, PlatformCommand::SaveShelf(_)))
        .count()
}

#[test]
fn moved_files_drag_out_via_their_bookmark_for_every_outbound_action() {
    let tmp = TempDir::new("moved-bookmark");
    let original = tmp.path().join("Report.pdf");
    fs::write(&original, b"report contents").expect("write original");
    let moved = tmp.path().join("Moved Report.pdf");
    fs::rename(&original, &moved).expect("move original");
    assert!(!original.exists());

    let entry = ShelfEntry::from_path_with_meta(&original, 15, false, Some(b"bookmark-v1"));
    let resolver = ShelfOutboundResolver::new();
    let resolve_bookmark = |bytes: &[u8]| -> Result<PathBuf, String> {
        if bytes == b"bookmark-v1" {
            Ok(moved.clone())
        } else {
            Err(String::from("unknown bookmark"))
        }
    };

    for purpose in [
        OutboundPurpose::DragOut,
        OutboundPurpose::Copy,
        OutboundPurpose::Share,
        OutboundPurpose::Reveal,
        OutboundPurpose::Preview,
    ] {
        let resolved = resolver
            .resolve(&entry, purpose, &resolve_bookmark)
            .expect("moved file resolves through its bookmark");
        assert_eq!(
            resolved.path,
            normalize_path(&moved),
            "{purpose:?} must use the bookmark-resolved path after a move"
        );
        assert_eq!(resolved.display_name, "Moved Report.pdf");
        assert_eq!(resolved.purpose, purpose);
        assert!(resolved.used_bookmark);
    }
}

#[test]
fn airdrop_share_and_drag_out_use_the_friendly_name_for_glance_owned_copies() {
    let tmp = TempDir::new("friendly-copy");
    let storage = ShelfStorage::new(tmp.path().join("shelf.json"), tmp.path().join("Drop Cache"));
    let cache_path = storage
        .materialize_image_content_addressed(
            "Screenshot",
            &png(20, 20),
            DropCacheRetention::Retained,
        )
        .expect("materialize pasted image into the Drop Cache");
    assert!(
        cache_path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.contains("0123456789") || name.contains(' ')),
        "the cache file is content-addressed: {}",
        cache_path.display()
    );

    let mut file = ShelfFile::from_path(&cache_path);
    file.display_name_override = Some(String::from("Screenshot"));
    let entry = ShelfEntry::File(file);
    let resolver = ShelfOutboundResolver::with_exports_root(storage.exports_root());

    for purpose in [
        OutboundPurpose::Share,
        OutboundPurpose::DragOut,
        OutboundPurpose::Copy,
    ] {
        let resolved = resolver
            .resolve(&entry, purpose, &|_| Err(String::from("no bookmark")))
            .expect("Glance-owned copy resolves to a friendly export");
        assert_eq!(
            resolved.path.file_name().and_then(|name| name.to_str()),
            Some("Screenshot.png"),
            "{purpose:?} must expose the friendly file name, not the cache hash"
        );
        assert!(
            resolved.path.starts_with(storage.exports_root()),
            "the friendly name is a Glance-owned export link, not a cache hash"
        );
        assert!(resolved.path.exists(), "the export link exists on disk");
        assert!(resolved.used_friendly_export);
    }

    // A persisted export link resolves through the plain resolver too.
    let export = storage
        .create_export_link(entry.id(), entry.path().expect("cache path"), "Screenshot")
        .expect("storage creates the friendly export link");
    let mut file = entry.as_file().expect("file").clone();
    file.export_path = Some(export.clone());
    let resolved = ShelfOutboundResolver::new()
        .resolve(&ShelfEntry::File(file), OutboundPurpose::Share, &|_| {
            Err(String::from("no bookmark"))
        })
        .expect("persisted export path resolves friendly");
    assert_eq!(resolved.path, export);
    assert!(resolved.used_friendly_export);
}

#[test]
fn sixteen_file_drop_emits_exactly_one_save_through_the_stage_batch_reducer() {
    let entries: Vec<ShelfEntry> = (0..16)
        .map(|index| ShelfEntry::from_path(format!("/Users/tester/Desktop/File {index:02}.pdf")))
        .collect();
    let mut shelf = ShelfState::new();

    let reduction = shelf.apply_command(ShelfCommand::StageBatch(StageBatch::entries(entries)));
    let commands: Vec<_> = reduction.effects.into_iter().collect();

    assert_eq!(
        save_count(&commands),
        1,
        "a 16-file drop is strictly one save, not one per item"
    );
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, PlatformCommand::PrepareShelfItem { .. }))
            .count(),
        16,
        "every dropped file still gets its prepare command"
    );
    let saved = commands
        .iter()
        .find_map(|command| match command {
            PlatformCommand::SaveShelf(items) => Some(items),
            _ => None,
        })
        .expect("one SaveShelf");
    assert_eq!(saved.len(), 16);
    assert_eq!(reduction.view.items.len(), 16);
    assert_eq!(shelf.view().items.len(), 16);
    assert_eq!(
        reduction.view.highlighted_ids.len(),
        16,
        "the batch highlights the newly staged items"
    );
}

#[test]
fn sixteen_file_machine_drop_emits_one_save_at_the_product_seam() {
    let mut session = NotchSession::start(fast_config(), FakePlatform::new(vec![mbp_display()]));
    session.dispatch(PlatformEvent::ToggleNotch);
    session.platform_mut().clear_commands();

    let paths: Vec<PathBuf> = (0..16)
        .map(|index| PathBuf::from(format!("/Users/tester/Desktop/Drop {index:02}.pdf")))
        .collect();
    session.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::Shelf,
        paths,
    });

    assert_eq!(session.machine().shelf().items().len(), 16);
    assert_eq!(
        save_count(session.platform().commands()),
        1,
        "the shipping drop event still persists the staged batch once"
    );
    assert_eq!(
        session
            .platform()
            .commands()
            .iter()
            .filter(|command| matches!(command, PlatformCommand::PrepareShelfItem { .. }))
            .count(),
        16
    );
}

#[test]
fn retention_invariant_accepts_referenced_and_quarantined_payloads_and_catches_an_orphan() {
    let tmp = TempDir::new("retention");
    let storage = ShelfStorage::new(tmp.path().join("shelf.json"), tmp.path().join("Drop Cache"));
    let cache_root = storage.cache_root().to_path_buf();
    fs::create_dir_all(&cache_root).expect("create cache root");

    let kept = cache_root.join("0000-Kept.png");
    fs::write(&kept, b"kept payload").expect("write kept payload");
    storage
        .save(&[ShelfEntry::from_path(&kept)])
        .expect("persist the referenced payload");

    let clean = storage
        .verify_retention_invariant()
        .expect("verifier reads the shelf");
    assert!(clean.holds(), "a referenced cache payload holds: {clean:?}");
    assert_eq!(clean.cache_files, 1);
    assert_eq!(clean.referenced_by_persisted, 1);
    assert_eq!(clean.orphans.len(), 0);

    let orphan = cache_root.join("0001-Orphan.png");
    fs::write(&orphan, b"orphan payload").expect("write orphan payload");
    let violated = storage
        .verify_retention_invariant()
        .expect("verifier scans the cache root");
    assert!(!violated.holds(), "an orphan cache file violates retention");
    assert_eq!(violated.orphans, vec![orphan.clone()]);
    assert_eq!(violated.cache_files, 2);
    assert_eq!(violated.referenced_by_persisted, 1);

    let quarantined = storage
        .quarantine_cache_file(&orphan, "orphan")
        .expect("quarantine moves the orphan");
    assert!(!orphan.exists(), "the orphan left the active cache root");
    assert!(
        quarantined.starts_with(storage.quarantine_root()),
        "the quarantined copy lives under Quarantine/"
    );
    assert!(quarantined.exists());
    assert_eq!(storage.quarantined_items().len(), 1);
    let recovered = storage
        .verify_retention_invariant()
        .expect("verifier after quarantine");
    assert!(
        recovered.holds(),
        "a quarantined item accounts for its payload: {recovered:?}"
    );
    assert_eq!(recovered.cache_files, 1);
    assert_eq!(recovered.quarantined_dir_files, 1);
}

#[test]
fn a_corrupt_shelf_is_backed_up_and_protected_payloads_count_as_quarantined() {
    let tmp = TempDir::new("backup-protected");
    let shelf_path = tmp.path().join("shelf.json");
    let corrupt = b"{\"version\":1,\"items\":[";
    fs::write(&shelf_path, corrupt).expect("write corrupt shelf");
    let cache_root = tmp.path().join("Drop Cache");
    fs::create_dir_all(&cache_root).expect("create cache root");
    let protected = cache_root.join("0000-Previous Screenshot.png");
    fs::write(&protected, b"only copy from previous session").expect("write protected payload");

    let storage = ShelfStorage::new(&shelf_path, &cache_root);
    storage.record_preexisting_payloads([protected.clone()]);
    let loaded = storage.load();
    assert!(matches!(
        loaded.status,
        ShelfLoadStatus::RecoveredFromCorrupt { .. }
    ));
    let backups = storage.quarantined_backups();
    assert_eq!(backups.len(), 1, "the corrupt save file is backed up");
    assert_eq!(fs::read(&backups[0]).expect("read backup"), corrupt);
    assert!(!shelf_path.exists());

    let report = storage
        .verify_retention_invariant()
        .expect("verifier after corrupt recovery");
    assert!(
        report.holds(),
        "a protected pre-session payload is quarantined, not an orphan: {report:?}"
    );
    assert_eq!(report.quarantined, 1);
}

#[test]
fn the_command_reducer_keeps_each_mutation_to_one_save_and_produces_the_view() {
    let entries: Vec<ShelfEntry> = (0..3)
        .map(|index| ShelfEntry::from_path(format!("/Users/tester/Desktop/Item {index}.pdf")))
        .collect();
    let ids: Vec<String> = entries.iter().map(|entry| entry.id().to_owned()).collect();
    let mut shelf = ShelfState::new();

    let staged = shelf.apply_command(ShelfCommand::StageBatch(StageBatch {
        entries,
        selection: StageSelection::FirstNew,
        highlight_new: true,
    }));
    let staged_commands: Vec<_> = staged.effects.into_iter().collect();
    assert_eq!(save_count(&staged_commands), 1);
    assert_eq!(staged.view.selected_ids, vec![ids[0].clone()]);
    assert_eq!(staged.view.highlighted_ids.len(), 3);
    assert_eq!(staged.view.page, 0);

    let selected = shelf.apply_command(ShelfCommand::Select {
        id: ids[1].clone(),
        mode: ShelfSelectMode::Replace,
    });
    let selected_commands: Vec<_> = selected.effects.into_iter().collect();
    assert_eq!(save_count(&selected_commands), 0, "select never saves");
    assert_eq!(selected.view.selected_ids, vec![ids[1].clone()]);
    assert!(selected.view.highlighted_ids.is_empty());

    let removed = shelf.apply_command(ShelfCommand::RemoveId(ids[1].clone()));
    let removed_commands: Vec<_> = removed.effects.into_iter().collect();
    assert_eq!(save_count(&removed_commands), 1);
    assert_eq!(removed.view.items.len(), 2);

    shelf.apply_command(ShelfCommand::Select {
        id: ids[2].clone(),
        mode: ShelfSelectMode::Replace,
    });
    let removed_selection = shelf.apply_command(ShelfCommand::RemoveSelected);
    let removed_selection_commands: Vec<_> = removed_selection.effects.into_iter().collect();
    assert_eq!(save_count(&removed_selection_commands), 1);
    assert_eq!(removed_selection.view.items.len(), 1);

    let validated = shelf.apply_command(ShelfCommand::Validate {
        items: Vec::new(),
        dirty: true,
    });
    let validated_commands: Vec<_> = validated.effects.into_iter().collect();
    assert_eq!(save_count(&validated_commands), 1);
    assert!(validated.view.items.is_empty());

    shelf.apply_command(ShelfCommand::StageBatch(StageBatch::files(vec![
        PathBuf::from("/Users/tester/Desktop/Cleared.pdf"),
    ])));
    let cleared = shelf.apply_command(ShelfCommand::Clear);
    let cleared_commands: Vec<_> = cleared.effects.into_iter().collect();
    assert_eq!(save_count(&cleared_commands), 1);
    assert!(cleared.view.items.is_empty());
    assert!(cleared.view.selected_ids.is_empty());
    assert!(cleared.view.highlighted_ids.is_empty());
}

#[test]
fn one_storage_owner_serializes_concurrent_commits_and_keeps_the_save_file_valid() {
    let tmp = TempDir::new("single-writer");
    let storage = Arc::new(ShelfStorage::new(
        tmp.path().join("shelf.json"),
        tmp.path().join("Drop Cache"),
    ));
    let mut handles = Vec::new();
    for index in 0..4 {
        let storage = Arc::clone(&storage);
        let entry = ShelfEntry::from_path(format!("/Users/tester/Desktop/Writer {index}.pdf"));
        let trash = TestTrash::new(tmp.path().join(format!("Trash {index}")));
        handles.push(std::thread::spawn(move || {
            storage
                .commit(&[entry], &trash)
                .expect("concurrent commit succeeds");
        }));
    }
    for handle in handles {
        handle.join().expect("writer thread joins");
    }
    assert_eq!(storage.generation(), 4, "each commit is one durable save");
    assert_eq!(storage.commit_count(), 4);
    let loaded = storage.load();
    assert_eq!(loaded.status, ShelfLoadStatus::Loaded);
    assert_eq!(loaded.items.len(), 1);
    let raw = fs::read_to_string(storage.shelf_path()).expect("read saved shelf");
    let encoded: serde_json::Value = serde_json::from_str(&raw).expect("saved shelf is valid JSON");
    assert_eq!(encoded["items"].as_array().map(Vec::len), Some(1));
}
