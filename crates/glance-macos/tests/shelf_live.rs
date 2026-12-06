//! Live macOS File Shelf integration test (main thread, `harness = false`).
//!
//! Verifies:
//! 1. Real `NSURL` security-scoped bookmark creation, resolution, moved-file tracking,
//!    deleted-file pruning, and RAII `startAccessing`/`stopAccessing` teardown.
//! 2. Real async `QLThumbnailGenerator` producing a non-empty `<= 96×96` straight-alpha
//!    RGBA8 thumbnail (`<= 36 KiB`) on a live file with clean resource teardown.
//! 3. Lazy `ShelfAdapter` lifecycle (zero threads until first command, async preparation
//!    emitting `ShelfItemPrepared` + `ShelfThumbnailReady`, clean join on drop).

#[cfg(target_os = "macos")]
fn main() {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use glance_core::platform::PlatformEvent;
    use glance_core::shelf::{
        BookmarkValidation, ShelfEntry, ShelfFile, ShelfStore, THUMBNAIL_MAX_DIMENSION,
        THUMBNAIL_MAX_ENTRY_BYTES, ThumbnailImage,
    };
    use glance_macos::shelf::{
        ShelfAdapter, create_security_scoped_bookmark, generate_thumbnail_async,
        resolve_security_scoped_bookmark, validate_shelf_item,
    };

    let tmp_dir = std::env::temp_dir().join(format!("glance-shelf-live-{}", std::process::id()));
    drop(fs::remove_dir_all(&tmp_dir));
    fs::create_dir_all(&tmp_dir).expect("create temp test dir");

    // Create a valid sample text file (QuickLook natively renders rich text/document thumbnails).
    let file_path = tmp_dir.join("GlanceLiveNote.txt");
    fs::write(
        &file_path,
        b"Glance File Shelf Live Test\nSecurity-Scoped Bookmark + QuickLook Thumbnail\n",
    )
    .expect("write sample text file");
    let canonical_orig = fs::canonicalize(&file_path).expect("canonicalize sample file");

    // 1. Security-scoped NSURL bookmark creation & resolution round-trip.
    let bm_bytes =
        create_security_scoped_bookmark(&file_path).expect("create security-scoped bookmark");
    assert!(
        !bm_bytes.is_empty(),
        "security-scoped bookmark payload must be non-empty"
    );

    let resolved = resolve_security_scoped_bookmark(&bm_bytes)
        .expect("resolve freshly created security-scoped bookmark");
    assert_eq!(resolved.path, canonical_orig);
    assert!(resolved.path.exists());
    // Dropping `resolved` exercises RAII SecurityScopedAccess::drop cleanly.
    drop(resolved);

    // 2. Real async QLThumbnailGenerator producing a non-empty <= 96x96 RGBA8 thumbnail.
    let thumb_slot: Arc<(Mutex<Option<Option<ThumbnailImage>>>, Condvar)> =
        Arc::new((Mutex::new(None), Condvar::new()));
    let cb_slot = Arc::clone(&thumb_slot);
    generate_thumbnail_async(file_path.clone(), Some(bm_bytes.clone()), move |result| {
        if let Ok(mut guard) = cb_slot.0.lock() {
            *guard = Some(result);
            cb_slot.1.notify_one();
        }
    });

    let thumb_opt = {
        let mut guard = thumb_slot.0.lock().expect("thumb mutex");
        while guard.is_none() {
            let (next, timeout) = thumb_slot
                .1
                .wait_timeout(guard, Duration::from_secs(10))
                .expect("wait for QLThumbnailGenerator");
            guard = next;
            if timeout.timed_out() {
                panic!("QLThumbnailGenerator timed out after 10s");
            }
        }
        guard.take().flatten()
    };

    let thumb = thumb_opt.expect("QLThumbnailGenerator must produce a thumbnail for live file");
    assert!(
        thumb.width >= 1 && thumb.width <= THUMBNAIL_MAX_DIMENSION,
        "thumbnail width out of bounds: {}",
        thumb.width
    );
    assert!(
        thumb.height >= 1 && thumb.height <= THUMBNAIL_MAX_DIMENSION,
        "thumbnail height out of bounds: {}",
        thumb.height
    );
    assert_eq!(thumb.byte_len(), (thumb.width * thumb.height * 4) as usize);
    assert!(thumb.byte_len() <= THUMBNAIL_MAX_ENTRY_BYTES);
    assert!(
        thumb.rgba.iter().any(|&b| b != 0),
        "thumbnail RGBA payload must contain non-zero rendered pixels"
    );

    // 3. Startup validation tracks renamed/moved files via bookmark and prunes deleted files.
    let renamed_path = tmp_dir.join("GlanceLiveNoteRenamed.txt");
    fs::rename(&file_path, &renamed_path).expect("rename sample file");
    let canonical_renamed = fs::canonicalize(&renamed_path).expect("canonicalize renamed file");

    let mut staged = ShelfFile::from_path(&file_path);
    staged.set_bookmark_bytes(Some(&bm_bytes));
    match validate_shelf_item(&staged) {
        BookmarkValidation::Valid { resolved_path, .. }
        | BookmarkValidation::Refreshed { resolved_path, .. } => {
            assert_eq!(
                resolved_path, canonical_renamed,
                "macOS bookmark must track renamed file cleanly"
            );
        }
        BookmarkValidation::Invalid => {
            panic!("bookmark failed to resolve renamed live file");
        }
        BookmarkValidation::Offline => {
            panic!("a reachable renamed file must never be offline");
        }
    }

    // Delete file -> validate_shelf_item must return Invalid so startup prunes it cleanly.
    fs::remove_file(&renamed_path).expect("delete renamed file");
    assert_eq!(
        validate_shelf_item(&staged),
        BookmarkValidation::Invalid,
        "deleted file bookmark must be pruned on startup"
    );

    // A path whose volume/mount parent disappears is Offline, never pruned: plugging the
    // directory back in makes the same entry live again.
    let volume_dir = tmp_dir.join("Volume");
    fs::create_dir_all(&volume_dir).expect("create volume dir");
    let volume_file = volume_dir.join("OnVolume.txt");
    fs::write(&volume_file, b"external drive payload").expect("write volume file");
    let staged_volume = ShelfFile::from_path(&volume_file);
    fs::rename(&volume_dir, tmp_dir.join("Volume-away")).expect("eject volume dir");
    assert_eq!(
        validate_shelf_item(&staged_volume),
        BookmarkValidation::Offline,
        "an ejected volume keeps its staged reference"
    );
    fs::rename(tmp_dir.join("Volume-away"), &volume_dir).expect("reconnect volume dir");
    match validate_shelf_item(&staged_volume) {
        BookmarkValidation::Valid { .. } | BookmarkValidation::Refreshed { .. } => {}
        BookmarkValidation::Offline | BookmarkValidation::Invalid => {
            panic!("a returned volume must validate its staged file live again");
        }
    }

    // 4. Lazy ShelfAdapter starts with zero worker threads, prepares a live file end-to-end,
    //    and tears down cleanly on drop.
    let live_file_2 = tmp_dir.join("SecondFile.md");
    fs::write(&live_file_2, b"# Glance\nUltra-low memory shelf\n").expect("write second file");

    let events: Arc<(Mutex<Vec<PlatformEvent>>, Condvar)> =
        Arc::new((Mutex::new(Vec::new()), Condvar::new()));
    let ev_cb = Arc::clone(&events);
    let store = Arc::new(ShelfStore::new(tmp_dir.join("shelf.json")));
    let mut adapter = ShelfAdapter::new(
        Some(store),
        Arc::new(move |ev| {
            if let Ok(mut guard) = ev_cb.0.lock() {
                guard.push(ev);
                ev_cb.1.notify_all();
            }
        }),
    );
    assert!(
        !adapter.is_worker_started(),
        "ShelfAdapter must stay dormant (zero threads) until first shelf command"
    );

    let item_2 = ShelfFile::from_path(&live_file_2);
    adapter.prepare_item(
        item_2.id.clone(),
        PathBuf::from(&live_file_2),
        1,
        Some(String::from("Screenshot")),
    );
    assert!(adapter.is_worker_started());

    let (saw_prepared, saw_thumb) = {
        let mut guard = events.0.lock().expect("events mutex");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let prepared = guard.iter().any(|e| {
                matches!(
                    e,
                    PlatformEvent::ShelfItemPrepared {
                        id,
                        bookmark_b64: Some(_),
                        file_size,
                        ..
                    } if id == &item_2.id && *file_size > 0
                )
            });
            let ready = guard.iter().any(|e| {
                matches!(
                    e,
                    PlatformEvent::ShelfThumbnailReady {
                        id,
                        epoch: 1,
                        thumbnail,
                    } if id == &item_2.id && thumbnail.width <= 96 && thumbnail.height <= 96
                )
            });
            if prepared && ready {
                break (true, true);
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break (prepared, ready);
            }
            let (next, _) = events
                .1
                .wait_timeout(guard, remaining)
                .expect("wait for adapter events");
            guard = next;
        }
    };
    assert!(saw_prepared, "ShelfAdapter must emit ShelfItemPrepared");
    assert!(saw_thumb, "ShelfAdapter must emit ShelfThumbnailReady");

    // REG-T95-1: see docs/regressions.md
    // An offline entry re-checked by the worker comes back through the same prepared event,
    // which is what clears the badge in the running app.
    let returning_file = tmp_dir.join("Returning.md");
    fs::write(&returning_file, b"# back again\n").expect("write returning file");
    let mut returning = ShelfFile::from_path(&returning_file);
    returning.mark_offline();
    let returning_id = returning.id.clone();
    adapter.revalidate_items(vec![ShelfEntry::File(returning)]);
    {
        let mut guard = events.0.lock().expect("events mutex");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let prepared = guard.iter().any(|e| {
                matches!(
                    e,
                    PlatformEvent::ShelfItemPrepared { id, file_size, .. }
                        if id == &returning_id && *file_size > 0
                )
            });
            if prepared {
                break;
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "a reachable file must answer a revalidation with ShelfItemPrepared"
            );
            let (next, _) = events
                .1
                .wait_timeout(guard, remaining)
                .expect("wait for revalidation event");
            guard = next;
        }
    }

    // 4. Pasted images get a stable, symlink-free hard link with a human name. Dragging the
    //    link out writes "Screenshot.png" while the content-addressed cache file stays the
    //    dedupe identity; cleanup removes only unreferenced links.
    let cache_root = tmp_dir.join("Drop Cache");
    let export = glance_macos::drop::export_shelf_file_in(
        &cache_root,
        &item_2.id,
        &live_file_2,
        "Screenshot",
    )
    .expect("export hard link");
    assert_eq!(
        export.file_name().and_then(|name| name.to_str()),
        Some("Screenshot.md"),
        "the outbound link must carry the human name and the image extension"
    );
    assert_eq!(
        fs::read(&export).expect("read export link"),
        fs::read(&live_file_2).expect("read cache source"),
        "the export link must expose the same bytes"
    );
    use std::os::unix::fs::MetadataExt;
    assert_eq!(
        fs::metadata(&export).expect("export metadata").ino(),
        fs::metadata(&live_file_2).expect("source metadata").ino(),
        "a hard link shares the inode; it must not copy the image"
    );
    let repeat = glance_macos::drop::export_shelf_file_in(
        &cache_root,
        &item_2.id,
        &live_file_2,
        "Screenshot",
    )
    .expect("repeat export link");
    assert_eq!(repeat, export, "a repeat prepare reuses the same link");
    glance_macos::drop::retain_exported_paths_in(&cache_root, std::slice::from_ref(&export));
    assert!(export.exists(), "a referenced export link must survive");
    glance_macos::drop::retain_exported_paths_in(&cache_root, &[]);
    assert!(!export.exists(), "an orphan export link must be removed");
    assert!(
        live_file_2.exists(),
        "export cleanup must never delete the cache source"
    );

    adapter.shutdown();
    assert!(!adapter.is_worker_started());
    drop(adapter);

    if let Err(err) = fs::remove_dir_all(&tmp_dir) {
        eprintln!("shelf_live temp cleanup {}: {err}", tmp_dir.display());
    }
    eprintln!(
        "shelf_live OK: bookmark={}B, ql_thumb={}x{} ({}B RGBA8), export_hard_link, export_cleanup",
        bm_bytes.len(),
        thumb.width,
        thumb.height,
        thumb.byte_len()
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
