//! Seam-2 domain tests for Shelf metadata, formatting, identifiers, thumbnails and storage.
//!
//! These assert public behaviour with known-good literals from the v1.3.0 Shelf contract
//! (#57–#59): categories, compact labels, deterministic ids, bounded thumbnails and atomic
//! `shelf.json` persistence.

use std::path::{Path, PathBuf};

use glance_core::shelf::{
    ShelfEntry, ShelfError, ShelfFile, ShelfFileCategory, ShelfStore, ThumbnailCache,
    ThumbnailImage, clamped_thumbnail_dimensions, encode_base64, format_byte_size, normalize_path,
    shelf_path_for_home, stable_path_id, stable_text_id, unpremultiply_rgba_in_place,
};

fn temp_dir(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "glance-shelf-meta-{}-{tag}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create temp shelf dir");
    dir
}

#[test]
fn file_categories_classify_the_v130_extensions() {
    let cases = [
        (false, Some("PNG"), ShelfFileCategory::Image),
        (false, Some("mov"), ShelfFileCategory::Video),
        (false, Some("flac"), ShelfFileCategory::Audio),
        (false, Some("dmg"), ShelfFileCategory::Archive),
        (false, Some("rs"), ShelfFileCategory::Code),
        (false, Some("pdf"), ShelfFileCategory::Document),
        (false, Some("weird"), ShelfFileCategory::Other),
        (false, None, ShelfFileCategory::Other),
        (true, Some("png"), ShelfFileCategory::Folder),
    ];
    for (is_dir, ext, expected) in cases {
        assert_eq!(
            ShelfFileCategory::classify(is_dir, ext.map(str::to_ascii_lowercase).as_deref()),
            expected,
            "classify({is_dir}, {ext:?})"
        );
    }
}

#[test]
fn compact_size_labels_match_the_shelf_card_contract() {
    assert_eq!(format_byte_size(0), "0 B");
    assert_eq!(format_byte_size(999), "999 B");
    assert_eq!(format_byte_size(1_500), "1.5 KB");
    assert_eq!(format_byte_size(15_000), "15 KB");
    assert_eq!(format_byte_size(2_500_000), "2.5 MB");
    assert_eq!(format_byte_size(25_000_000), "25 MB");
    assert_eq!(format_byte_size(3_200_000_000), "3.2 GB");
}

#[test]
fn file_metadata_drives_the_visible_name_and_subtitle() {
    let dir = temp_dir("file-meta");
    let file_path = dir.join("Quarterly Report.PDF");
    std::fs::write(&file_path, b"report").expect("write temp file");
    let folder_path = dir.join("Invoices");
    std::fs::create_dir_all(&folder_path).expect("create temp folder");

    let file = ShelfFile::from_path_with_meta(&file_path, 2_500_000, false, Some(b"bookmark"));
    assert_eq!(file.display_name, "Quarterly Report.PDF");
    assert_eq!(file.category, ShelfFileCategory::Document);
    assert_eq!(file.extension.as_deref(), Some("pdf"));
    assert_eq!(file.subtitle_label(), "2.5 MB");
    assert_eq!(file.bookmark_b64.as_deref(), Some("Ym9va21hcms="));
    assert_eq!(
        file.bookmark_bytes().as_deref(),
        Some(b"bookmark".as_slice())
    );
    assert_eq!(file.path, normalize_path(&file_path));

    let folder = ShelfFile::from_path_with_meta(&folder_path, 9_999, true, None);
    assert_eq!(folder.category, ShelfFileCategory::Folder);
    assert_eq!(folder.file_size, 0, "folders never carry a byte size");
    assert_eq!(folder.extension, None);
    assert_eq!(folder.subtitle_label(), "Folder");

    let zero = ShelfFile::from_path_with_meta(dir.join("README.bin"), 0, false, None);
    assert_eq!(zero.subtitle_label(), "BIN");
    let no_ext = ShelfFile::from_path_with_meta(dir.join(".hidden"), 0, false, None);
    assert_eq!(no_ext.subtitle_label(), "File");

    std::fs::remove_dir_all(dir).expect("clean temp shelf dir");
}

#[test]
fn resolved_metadata_refreshes_path_size_kind_and_bookmark_without_changing_identity() {
    let dir = temp_dir("resolved");
    let original = dir.join("old-name.png");
    let resolved = dir.join("new-name.png");
    std::fs::create_dir_all(&dir).expect("temp dir");
    let mut file = ShelfFile::from_path(&original);
    let id = file.id.clone();

    file.apply_resolved_metadata(resolved.clone(), Some(b"token".to_vec()), 4_096, false);
    assert_eq!(file.id, id);
    assert_eq!(file.path, normalize_path(&resolved));
    assert_eq!(file.display_name, "new-name.png");
    assert_eq!(file.file_size, 4_096);
    assert_eq!(file.category, ShelfFileCategory::Image);
    assert_eq!(file.bookmark_bytes().as_deref(), Some(b"token".as_slice()));
    assert_eq!(file.visible_name(), "new-name.png");
    assert_eq!(file.outgoing_path(), normalize_path(&resolved).as_path());

    std::fs::remove_dir_all(dir).expect("clean temp shelf dir");
}

#[test]
fn pasted_image_titles_and_export_paths_take_precedence_for_outbound_actions() {
    let dir = temp_dir("export");
    let cache = dir.join("0123456789abcdef.png");
    let export = dir.join("Screenshot.png");
    std::fs::write(&cache, b"png").expect("write cache file");
    std::fs::write(&export, b"png").expect("write export file");
    let mut file = ShelfFile::from_path(&cache);
    file.display_name_override = Some("Screenshot".into());
    file.export_path = Some(export.clone());
    assert_eq!(file.visible_name(), "Screenshot");
    assert_eq!(file.outgoing_path(), export.as_path());

    let entry = ShelfEntry::File(file.clone());
    assert_eq!(entry.display_name(), "Screenshot");
    assert_eq!(entry.category(), ShelfFileCategory::Image);
    assert!(entry.is_file());
    assert!(!entry.is_text());
    assert!(entry.as_text().is_none());
    assert_eq!(entry.text_contents(), None);
    assert_eq!(entry.text_bytes(), 0);
    assert_eq!(entry.outgoing_path(), Some(export.as_path()));
    assert_eq!(entry.export_path(), Some(export.as_path()));

    let mut other = file.clone();
    other.added_epoch_secs = 99;
    assert!(
        entry.same_content(&ShelfEntry::File(other.clone())),
        "timestamp is not content"
    );
    other.path = dir.join("other.png");
    assert!(!entry.same_content(&ShelfEntry::File(other)));
    std::fs::remove_dir_all(dir).expect("clean temp shelf dir");
}

#[test]
fn text_entries_bound_their_title_to_the_first_line_and_character_count() {
    let single = ShelfEntry::text("hello").expect("valid text");
    assert_eq!(single.display_name(), "hello");
    assert_eq!(single.subtitle_label(), "5 characters");
    assert_eq!(single.text_bytes(), 5);
    assert_eq!(single.text_contents(), Some("hello"));

    let one = ShelfEntry::text("x").expect("valid text");
    assert_eq!(one.subtitle_label(), "1 character");

    let multiline = ShelfEntry::text("  first line  \nsecond").expect("valid text");
    assert_eq!(multiline.display_name(), "first line");

    let blank = ShelfEntry::text("   ").expect("valid text");
    assert_eq!(blank.display_name(), "Text");

    let long = format!("{}\nsecond", "a".repeat(200));
    let long = ShelfEntry::text(long).expect("valid text");
    assert_eq!(long.display_name().chars().count(), 48);
    assert!(long.display_name().ends_with('…'));
    assert_eq!(long.display_name().chars().next(), Some('a'));

    let empty = ShelfEntry::text("");
    assert!(empty.is_none());
    assert_eq!(
        ShelfEntry::text("   ").expect("valid").id(),
        stable_text_id("   ")
    );
}

#[test]
fn identifiers_are_deterministic_and_path_normalization_is_lexical() {
    assert_eq!(
        stable_path_id(Path::new("/tmp/a.png")),
        stable_path_id(Path::new("/tmp/a.png"))
    );
    assert_ne!(
        stable_path_id(Path::new("/tmp/a.png")),
        stable_path_id(Path::new("/tmp/b.png"))
    );
    assert_eq!(stable_path_id(Path::new("/tmp/a.png")).len(), 16);
    assert_eq!(stable_text_id("hello"), stable_text_id("hello"));
    assert_ne!(stable_text_id("hello"), stable_text_id("hello "));

    assert_eq!(
        normalize_path(Path::new("/tmp/./folder/../a.png")),
        PathBuf::from("/tmp/a.png")
    );
    assert_eq!(
        encode_base64(b"hello"),
        "aGVsbG8=",
        "RFC 4648 standard base64"
    );
    assert_eq!(encode_base64(b"a"), "YQ==");
    assert_eq!(encode_base64(b"ab"), "YWI=");
    assert_eq!(
        shelf_path_for_home(Path::new("/Users/me")),
        PathBuf::from("/Users/me/Library/Application Support/Glance/shelf.json")
    );
}

#[test]
fn thumbnails_are_bounded_and_downscaled_without_distorting_aspect() {
    assert_eq!(clamped_thumbnail_dimensions(0, 0, 96), (1, 1));
    assert_eq!(clamped_thumbnail_dimensions(48, 32, 96), (48, 32));
    assert_eq!(clamped_thumbnail_dimensions(192, 96, 96), (96, 48));
    assert_eq!(clamped_thumbnail_dimensions(96, 192, 96), (48, 96));

    assert!(ThumbnailImage::try_new(0, 10, vec![]).is_none());
    assert!(ThumbnailImage::try_new(10, 10, vec![0; 399]).is_none());
    assert!(ThumbnailImage::try_new(97, 1, vec![0; 97 * 4]).is_none());
    let image = ThumbnailImage::try_new(2, 2, vec![255; 16]).expect("valid thumbnail");
    assert_eq!(image.byte_len(), 16);

    let wide = ThumbnailImage::from_rgba_clamped(400, 200, vec![128; 400 * 200 * 4])
        .expect("clamped thumbnail");
    assert_eq!((wide.width, wide.height), (96, 48));
    assert_eq!(wide.rgba.len(), 96 * 48 * 4);

    let mut premultiplied = [128, 64, 32, 128, 10, 20, 30, 0];
    unpremultiply_rgba_in_place(&mut premultiplied);
    assert_eq!(premultiplied[0], 255);
    assert_eq!(premultiplied[1], 128);
    assert_eq!(premultiplied[2], 64);
    assert_eq!(&premultiplied[4..8], &[0, 0, 0, 0]);
}

#[test]
fn thumbnail_cache_promotes_on_get_and_evicts_the_least_recently_used() {
    let mut cache = ThumbnailCache::with_capacity(2);
    assert_eq!(cache.capacity(), 2);
    let px = ThumbnailImage::try_new(1, 1, vec![1, 2, 3, 255]).expect("1x1");
    assert!(cache.insert("a".into(), px.clone()).is_none());
    assert!(cache.insert("b".into(), px.clone()).is_none());
    assert!(cache.peek("a").is_some());
    assert!(cache.contains("b"));
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.total_bytes(), 8);
    assert_eq!(cache.max_bytes(), 2 * 96 * 96 * 4);

    assert!(cache.get("a").is_some(), "a becomes most recently used");
    assert_eq!(cache.insert("c".into(), px.clone()).as_deref(), Some("b"));
    assert!(cache.contains("a"));
    assert!(cache.contains("c"));
    assert!(!cache.contains("b"));

    assert!(
        cache.insert("a".into(), px.clone()).is_none(),
        "replace in place"
    );
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.remove("a").map(|image| image.width), Some(1));
    assert_eq!(cache.total_bytes(), 4);
    assert_eq!(cache.clear(), 1);
    assert!(cache.is_empty());
    assert_eq!(cache.total_bytes(), 0);
}

#[test]
fn shelf_store_round_trips_entries_and_reports_missing_or_corrupt_documents() {
    let dir = temp_dir("store");
    let path = dir.join("shelf.json");
    let store = ShelfStore::new(&path);
    assert_eq!(store.path(), path.as_path());
    assert!(matches!(
        store.load_or_empty().status,
        glance_core::shelf::ShelfLoadStatus::Missing
    ));
    assert!(matches!(store.load(), Err(ShelfError::Io { .. })));

    let items = vec![
        ShelfEntry::text("hello").expect("text"),
        ShelfEntry::from_path("/tmp/example.png"),
    ];
    store.save(&items).expect("save shelf");
    let loaded = store.load().expect("strict load");
    assert_eq!(loaded, items);
    let loaded = store.load_or_empty();
    assert!(matches!(
        loaded.status,
        glance_core::shelf::ShelfLoadStatus::Loaded
    ));
    assert_eq!(loaded.items.len(), 2);

    std::fs::write(&path, b"{not json").expect("write corrupt shelf");
    assert!(matches!(store.load(), Err(ShelfError::Json(_))));
    let recovered = store.load_or_empty();
    assert!(matches!(
        recovered.status,
        glance_core::shelf::ShelfLoadStatus::RecoveredFromCorrupt { .. }
    ));
    assert!(recovered.items.is_empty());
    assert!(
        recovered.quarantined.is_some(),
        "the corrupt file is kept as a timestamped backup"
    );

    std::fs::remove_dir_all(dir).expect("clean temp shelf dir");
}

#[test]
fn missing_home_reports_a_human_error_and_no_source() {
    let error = ShelfError::MissingHomeDir;
    assert!(
        error
            .to_string()
            .contains("HOME environment variable is unset")
    );
    assert!(std::error::Error::source(&error).is_none());
    let io = ShelfError::Io {
        path: PathBuf::from("/tmp/x"),
        source: std::io::Error::other("boom"),
    };
    assert!(io.to_string().contains("/tmp/x"));
    assert!(std::error::Error::source(&io).is_some());
}
