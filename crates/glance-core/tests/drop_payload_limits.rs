//! Seam-2 domain tests for non-file drop payloads: classification, bounded image probing and
//! the app-owned drop cache (#58, #60).

use std::path::{Path, PathBuf};

use glance_core::drop_payload::{
    DropCache, DropCacheLimits, DropCacheRetention, DropPayloadError, DropPayloadKind,
    DropPayloadLimits, ImageFormat, PayloadTrash, TrashError, classify_payload_types,
    looks_like_screenshot, probe_image, probe_image_with_limits, sanitize_file_name,
};

fn temp_dir(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "glance-drop-{}-{tag}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create temp drop dir");
    dir
}

/// Test-only Trash: moves a payload into a fake Trash directory.
struct TestTrash(PathBuf);

impl PayloadTrash for TestTrash {
    fn trash(&self, path: &Path, friendly_name: &str) -> Result<(), TrashError> {
        std::fs::create_dir_all(&self.0).expect("create fake Trash");
        std::fs::rename(path, self.0.join(friendly_name))
            .map_err(|err| TrashError::new("test", err.to_string()))
    }
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
    bytes
}

fn tiff(width: u16, height: u16) -> Vec<u8> {
    let mut bytes = b"II".to_vec();
    bytes.extend_from_slice(&42u16.to_le_bytes());
    bytes.extend_from_slice(&8u32.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    for (tag, value) in [(256u16, width), (257u16, height)] {
        bytes.extend_from_slice(&tag.to_le_bytes());
        bytes.extend_from_slice(&3u16.to_le_bytes()); // SHORT
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&value.to_le_bytes());
        bytes.extend_from_slice(&[0, 0]);
    }
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes
}

// REG-042: see docs/regressions.md
#[test]
fn pasteboard_types_classify_in_priority_order_and_detect_screenshots() {
    let types = |items: &[&str]| {
        items
            .iter()
            .map(|item| (*item).to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        classify_payload_types(&types(&["public.file-url"])),
        DropPayloadKind::FileUrls
    );
    assert_eq!(
        classify_payload_types(&types(&["NSFilenamesPboardType"])),
        DropPayloadKind::FileUrls
    );
    assert_eq!(
        classify_payload_types(&types(&[
            "public.file-url",
            "com.apple.pasteboard.promised-file-content-type"
        ])),
        DropPayloadKind::FileUrls,
        "file URLs beat promises"
    );
    assert_eq!(
        classify_payload_types(&types(&["com.apple.pasteboard.promised-file-content-type"])),
        DropPayloadKind::FilePromises
    );
    assert_eq!(
        classify_payload_types(&types(&["public.png"])),
        DropPayloadKind::Image(ImageFormat::Png)
    );
    assert_eq!(
        classify_payload_types(&types(&["public.tiff"])),
        DropPayloadKind::Image(ImageFormat::Tiff)
    );
    assert_eq!(
        classify_payload_types(&types(&["public.utf8-plain-text", "public.url"])),
        DropPayloadKind::Unsupported
    );
    assert_eq!(ImageFormat::Png.extension(), "png");
    assert_eq!(ImageFormat::Tiff.extension(), "tiff");

    assert!(looks_like_screenshot(&types(&[
        "public.png",
        "com.apple.screencapture"
    ])));
    assert!(!looks_like_screenshot(&types(&[
        "com.apple.screencaptureui"
    ])));
    assert!(!looks_like_screenshot(&types(&[
        "public.png",
        "Apple PNG pasteboard type"
    ])));
}

#[test]
fn image_probing_accepts_png_and_tiff_headers_and_rejects_bad_ones() {
    let png_probe = probe_image(&png(2_048, 1_024)).expect("valid PNG header");
    assert_eq!(png_probe.format, ImageFormat::Png);
    assert_eq!((png_probe.width, png_probe.height), (2_048, 1_024));
    assert_eq!(png_probe.pixels(), 2_097_152);

    let tiff_probe = probe_image(&tiff(300, 200)).expect("valid TIFF header");
    assert_eq!(tiff_probe.format, ImageFormat::Tiff);
    assert_eq!((tiff_probe.width, tiff_probe.height), (300, 200));

    assert_eq!(
        probe_image(b"not an image").expect_err("unknown").message(),
        "That image can’t be dropped (unknown image format)"
    );
    assert!(matches!(
        probe_image(b"\x89PNG\r\n\x1a\n"),
        Err(DropPayloadError::MalformedImage("truncated PNG header"))
    ));
    assert!(matches!(
        probe_image(&[
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0
        ]),
        Err(DropPayloadError::MalformedImage("missing PNG IHDR"))
    ));
    assert!(matches!(
        probe_image(&tiff(0, 10)),
        Err(DropPayloadError::MalformedImage("zero image dimension"))
    ));
    assert!(matches!(
        probe_image(b"II*\0"),
        Err(DropPayloadError::MalformedImage("truncated TIFF header"))
    ));
    let mut bad_magic = tiff(10, 10);
    bad_magic[2] = 43;
    assert!(matches!(
        probe_image(&bad_magic),
        Err(DropPayloadError::MalformedImage("unsupported TIFF variant"))
    ));

    let limits = DropPayloadLimits {
        max_item_bytes: 4,
        max_image_dimension: 64,
        max_image_pixels: 1_000,
        ..DropPayloadLimits::default()
    };
    assert!(matches!(
        probe_image_with_limits(&png(10, 10), &limits),
        Err(DropPayloadError::TooLarge { limit_bytes: 4 })
    ));
    let limits = DropPayloadLimits {
        max_item_bytes: 1_024,
        max_image_dimension: 64,
        max_image_pixels: 1_000,
        ..DropPayloadLimits::default()
    };
    assert!(matches!(
        probe_image_with_limits(&png(100, 10), &limits),
        Err(DropPayloadError::ImageTooLarge {
            width: 100,
            height: 10
        })
    ));
    let limits = DropPayloadLimits {
        max_item_bytes: 1_024,
        max_image_dimension: 1_000,
        max_image_pixels: 100,
        ..DropPayloadLimits::default()
    };
    assert!(matches!(
        probe_image_with_limits(&png(20, 20), &limits),
        Err(DropPayloadError::ImageTooLarge { .. })
    ));
}

#[test]
fn payload_errors_have_short_bounded_messages() {
    assert_eq!(
        DropPayloadError::TooManyItems { limit: 16 }.message(),
        "Too many items (max 16)"
    );
    assert_eq!(
        DropPayloadError::TooLarge {
            limit_bytes: 64 * 1024 * 1024
        }
        .message(),
        "Payload too large (max 67 MB)"
    );
    assert_eq!(
        DropPayloadError::ImageTooLarge {
            width: 9_000,
            height: 8_000
        }
        .message(),
        "Image too large (9000×8000)"
    );
    assert!(
        DropPayloadError::CacheFull {
            max_entries: 32,
            max_bytes: 256 * 1024 * 1024
        }
        .message()
        .contains("32 files")
    );
    assert_eq!(
        DropPayloadError::Inaccessible.message(),
        "That file can’t be read"
    );
    assert_eq!(
        DropPayloadError::NotAFile.message(),
        "Only files can be dropped"
    );
    assert_eq!(
        DropPayloadError::Unsupported.message(),
        "That drag isn’t supported"
    );
    assert_eq!(
        DropPayloadError::Io("disk".into()).message(),
        "Couldn’t save the dropped file"
    );
    assert_eq!(
        DropPayloadError::Io("disk".into()).to_string(),
        "Couldn’t save the dropped file"
    );
}

#[test]
fn sanitized_names_keep_one_safe_extension() {
    assert_eq!(
        sanitize_file_name("Screen Shot 2026-11-28", "png"),
        "Screen Shot 2026-11-28.png"
    );
    assert_eq!(sanitize_file_name("a b:c", "txt"), "a b_c.txt");
    assert_eq!(sanitize_file_name("", "png"), "Dropped File.png");
    assert_eq!(sanitize_file_name("file.PNG", "png"), "file.PNG");
}

#[test]
fn drop_cache_bounds_entries_bytes_and_reuses_content_addressed_images() {
    let dir = temp_dir("cache");
    let mut cache = DropCache::new(
        &dir,
        DropCacheLimits {
            max_entries: 2,
            max_bytes: 128,
            max_item_bytes: 64,
        },
    );
    assert_eq!(cache.root(), dir.as_path());
    assert_eq!(cache.limits().max_entries, 2);
    assert!(cache.is_empty());
    assert_eq!(cache.len(), 0);
    assert_eq!(cache.total_bytes(), 0);

    let first = cache
        .materialize_bytes("note", "txt", b"hello", DropCacheRetention::Retained)
        .expect("materialize bytes");
    assert_eq!(std::fs::read(&first).expect("read cache file"), b"hello");
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.total_bytes(), 5);

    let image = png(2, 2);
    let cached = cache
        .materialize_image_content_addressed("Screenshot", &image, DropCacheRetention::Transient)
        .expect("materialize image");
    assert_eq!(std::fs::read(&cached).expect("read image"), image);
    let cached_again = cache
        .materialize_image_content_addressed("Screenshot", &image, DropCacheRetention::Retained)
        .expect("promote image");
    assert_eq!(cached_again, cached, "content addressed");
    assert_eq!(cache.len(), 2);

    let marked = cache.mark_share_pending(&[cached.clone(), first.clone()]);
    assert!(
        marked.is_empty(),
        "promoted image is retained, not transient"
    );
    assert_eq!(cache.release_share_pending(), 0);
    assert_eq!(
        cache.retain_only_except(
            std::slice::from_ref(&first),
            &[],
            &TestTrash(dir.join("Trash")),
        ),
        1
    );
    assert!(!cached.exists(), "an unkept retained file is removed");
    assert!(first.exists());
    assert_eq!(cache.len(), 1);
    assert!(cache.remove(&first));
    assert!(!cache.remove(&first));
    assert_eq!(cache.clear(), 0);

    let too_big = cache.materialize_bytes("big", "txt", &[0u8; 65], DropCacheRetention::Retained);
    assert!(matches!(too_big, Err(DropPayloadError::TooLarge { .. })));
    let bad_image = cache.materialize_image("bad", b"nope", DropCacheRetention::Retained);
    assert!(matches!(
        bad_image,
        Err(DropPayloadError::MalformedImage(_))
    ));

    let missing =
        cache.materialize_file(Path::new("/does/not/exist"), DropCacheRetention::Retained);
    assert!(matches!(missing, Err(DropPayloadError::Inaccessible)));
    let folder = cache.materialize_file(&dir, DropCacheRetention::Retained);
    assert!(matches!(folder, Err(DropPayloadError::NotAFile)));

    std::fs::remove_dir_all(dir).expect("clean temp drop dir");
}

#[test]
fn drop_cache_materializes_promised_files_and_releases_transient_ones() {
    let dir = temp_dir("files");
    let source = dir.join("Dropped File.txt");
    std::fs::write(&source, b"promised contents").expect("write source file");
    let mut cache = DropCache::new(
        dir.join("cache"),
        DropCacheLimits {
            max_entries: 4,
            max_bytes: 64,
            max_item_bytes: 32,
        },
    );
    let cached = cache
        .materialize_file(&source, DropCacheRetention::Transient)
        .expect("materialize promised file");
    assert!(!source.exists(), "the promise is moved, not copied");
    assert_eq!(
        std::fs::read(&cached).expect("read cached"),
        b"promised contents"
    );
    let marked = cache.mark_share_pending(std::slice::from_ref(&cached));
    assert_eq!(marked, vec![cached.clone()]);
    assert_eq!(cache.release_share_pending(), 1);
    assert!(!cached.exists());
    assert!(cache.is_empty());

    std::fs::remove_dir_all(dir).expect("clean temp drop dir");
}
