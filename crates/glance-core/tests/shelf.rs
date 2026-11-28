use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use glance_core::shelf::{
    BookmarkValidation, ShelfEntry, ShelfFileCategory, ShelfLoadStatus, ShelfStore,
    THUMBNAIL_MAX_DIMENSION, THUMBNAIL_MAX_ENTRIES, THUMBNAIL_MAX_ENTRY_BYTES,
    THUMBNAIL_MAX_TOTAL_BYTES, ThumbnailCache, ThumbnailImage, shelf_path_for_home,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-core-shelf-{}-{tag}-{id}",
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
fn shelf_path_targets_macos_application_support_shelf_json() {
    let path = shelf_path_for_home(Path::new("/Users/tester"));
    assert_eq!(
        path,
        PathBuf::from("/Users/tester/Library/Application Support/Glance/shelf.json")
    );
}

#[test]
fn shelf_store_atomically_persists_items_with_base64_bookmarks_and_recovers_missing_or_corrupt() {
    let tmp = TempDir::new("persist");
    let store_path = tmp.path().join("nested").join("shelf.json");
    let store = ShelfStore::new(&store_path);

    // Missing file returns empty list with Missing status.
    let loaded_missing = store.load_or_empty();
    assert_eq!(loaded_missing.status, ShelfLoadStatus::Missing);
    assert!(loaded_missing.items.is_empty());

    let sample_file = tmp.path().join("Architecture Notes.pdf");
    fs::write(&sample_file, b"hello glance shelf").expect("write sample file");

    let mut item = ShelfEntry::from_path(&sample_file);
    let bookmark_bytes: Vec<u8> = (0u8..=255).collect();
    item.set_bookmark_bytes(Some(&bookmark_bytes));
    item.as_file_mut().expect("file entry").file_size = 18;

    assert_eq!(item.display_name(), "Architecture Notes.pdf");
    let file = item.as_file().expect("file entry");
    assert_eq!(file.extension.as_deref(), Some("pdf"));
    assert_eq!(file.category, ShelfFileCategory::Document);
    assert_eq!(
        item.bookmark_bytes().as_deref(),
        Some(bookmark_bytes.as_slice())
    );

    store.save(&[item.clone()]).expect("atomic save shelf.json");
    assert!(store_path.exists());

    // Confirm zero leftover sibling .tmp files after atomic rename.
    let parent_entries: Vec<_> = fs::read_dir(store_path.parent().expect("parent"))
        .expect("read parent")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(parent_entries, vec!["shelf.json".to_string()]);

    let loaded = store.load_or_empty();
    assert_eq!(loaded.status, ShelfLoadStatus::Loaded);
    assert_eq!(loaded.items, vec![item]);

    // Corrupt JSON recovers gracefully to empty list without crashing.
    fs::write(&store_path, "{ not valid json").expect("write corrupt json");
    let recovered = store.load_or_empty();
    assert!(matches!(
        recovered.status,
        ShelfLoadStatus::RecoveredFromCorrupt { .. }
    ));
    assert!(recovered.items.is_empty());
}

#[test]
fn shelf_store_startup_validation_prunes_deleted_refreshes_stale_and_deduplicates_paths() {
    let tmp = TempDir::new("prune");
    let store_path = tmp.path().join("shelf.json");
    let store = ShelfStore::new(&store_path);

    let alive_a = tmp.path().join("photo.png");
    let alive_b = tmp.path().join("moved.txt");
    let deleted = tmp.path().join("gone.md");
    fs::write(&alive_a, b"png-bytes").expect("write a");
    fs::write(&alive_b, b"moved-bytes").expect("write b");

    let mut item_a = ShelfEntry::from_path(&alive_a);
    item_a.set_bookmark_bytes(Some(b"bm-a"));

    let mut item_dup = ShelfEntry::from_path(&alive_a);
    item_dup.set_bookmark_bytes(Some(b"bm-a-dup"));

    let mut item_stale = ShelfEntry::from_path(tmp.path().join("old-name.txt"));
    item_stale.set_bookmark_bytes(Some(b"bm-old"));

    let mut item_deleted = ShelfEntry::from_path(&deleted);
    item_deleted.set_bookmark_bytes(Some(b"bm-deleted"));

    store
        .save(&[item_a, item_dup, item_stale, item_deleted])
        .expect("save initial shelf");

    let alive_b_clone = alive_b.clone();
    let validated = store.load_and_validate(|item| {
        if item.bookmark_bytes().as_deref() == Some(b"bm-deleted") {
            BookmarkValidation::Invalid
        } else if item.bookmark_bytes().as_deref() == Some(b"bm-old") {
            BookmarkValidation::Refreshed {
                resolved_path: alive_b_clone.clone(),
                bookmark_bytes: b"bm-fresh".to_vec(),
                file_size: 11,
                is_dir: false,
            }
        } else {
            BookmarkValidation::Valid {
                resolved_path: item.path.clone(),
                file_size: 9,
                is_dir: false,
            }
        }
    });

    assert_eq!(
        validated.pruned_count, 2,
        "deleted + duplicate must be pruned"
    );
    assert_eq!(validated.refreshed_count, 1);
    assert!(validated.dirty);
    assert_eq!(validated.items.len(), 2);
    assert_eq!(validated.items[0].display_name(), "photo.png");
    assert_eq!(validated.items[0].as_file().expect("file").file_size, 9);
    assert_eq!(validated.items[1].display_name(), "moved.txt");
    assert_eq!(validated.items[1].path(), Some(alive_b.as_path()));
    assert_eq!(
        validated.items[1].bookmark_bytes().as_deref(),
        Some(b"bm-fresh".as_slice())
    );
    assert_eq!(validated.items[1].as_file().expect("file").file_size, 11);

    // Persisting cleaned result removes pruned entries on disk.
    store.save(&validated.items).expect("resave validated");
    let reloaded = store.load_or_empty();
    assert_eq!(reloaded.items.len(), 2);
}

#[test]
fn thumbnail_cache_enforces_16_entry_lru_order_576_kib_budget_and_complete_clear() {
    assert_eq!(THUMBNAIL_MAX_ENTRIES, 16);
    assert_eq!(THUMBNAIL_MAX_DIMENSION, 96);
    assert_eq!(THUMBNAIL_MAX_ENTRY_BYTES, 96 * 96 * 4);
    assert_eq!(THUMBNAIL_MAX_TOTAL_BYTES, 576 * 1024);

    let mut cache = ThumbnailCache::new();
    assert!(cache.is_empty());
    assert_eq!(cache.total_bytes(), 0);

    let make_thumb = |seed: u8| {
        ThumbnailImage::try_new(96, 96, vec![seed; 96 * 96 * 4]).expect("valid 96x96 RGBA")
    };

    // Fill all 16 slots -> exact 576 KiB ceiling.
    for i in 0..16u8 {
        let evicted = cache.insert(format!("id-{i}"), make_thumb(i));
        assert_eq!(evicted, None);
    }
    assert_eq!(cache.len(), 16);
    assert_eq!(cache.total_bytes(), THUMBNAIL_MAX_TOTAL_BYTES);

    // Touch id-0 so id-1 becomes the least recently used entry.
    assert!(cache.get("id-0").is_some());

    // Inserting id-16 must evict id-1 (NOT id-0!) and preserve the 16-entry / 576 KiB cap.
    let evicted = cache.insert("id-16".into(), make_thumb(16));
    assert_eq!(evicted.as_deref(), Some("id-1"));
    assert_eq!(cache.len(), 16);
    assert_eq!(cache.total_bytes(), THUMBNAIL_MAX_TOTAL_BYTES);
    assert!(cache.peek("id-0").is_some());
    assert!(cache.peek("id-1").is_none());
    assert!(cache.peek("id-16").is_some());

    // Updating an existing key in place updates byte count accurately without exceeding cap.
    let small = ThumbnailImage::try_new(32, 32, vec![7; 32 * 32 * 4]).expect("valid 32x32");
    assert_eq!(cache.insert("id-16".into(), small), None);
    assert_eq!(cache.len(), 16);
    assert_eq!(
        cache.total_bytes(),
        15 * THUMBNAIL_MAX_ENTRY_BYTES + 32 * 32 * 4
    );

    // Oversized source images clamp cleanly down to <= 96x96 preserving aspect ratio.
    let oversized = ThumbnailImage::from_rgba_clamped(200, 100, vec![0xAB; 200 * 100 * 4])
        .expect("clamped thumbnail");
    assert!(oversized.width <= 96 && oversized.height <= 96);
    assert_eq!((oversized.width, oversized.height), (96, 48));
    assert_eq!(oversized.byte_len(), 96 * 48 * 4);

    // Invalid buffer lengths or zero dimensions are rejected cleanly.
    assert!(ThumbnailImage::try_new(0, 96, Vec::new()).is_none());
    assert!(ThumbnailImage::try_new(97, 96, vec![0; 97 * 96 * 4]).is_none());
    assert!(ThumbnailImage::try_new(16, 16, vec![0; 10]).is_none());

    // DeepDormant flush clears 100% of cached entries and returns total_bytes to 0.
    let cleared = cache.clear();
    assert_eq!(cleared, 16);
    assert!(cache.is_empty());
    assert_eq!(cache.total_bytes(), 0);
}
