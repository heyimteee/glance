//! Drop payload classification, image header probing, bounded cache, and rejection
//! outcomes (ticket #16).
//!
//! These tests target the public core seam only: pasteboard type classification, PNG/TIFF
//! header limits, the app-owned bounded cache, and the single machine drop state.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use glance_core::drop::{DropState, DropZone};
use glance_core::drop_payload::{
    DropCache, DropCacheLimits, DropCacheRetention, DropPayloadError, DropPayloadKind, ImageFormat,
    PayloadTrash, TrashError, classify_payload_types, looks_like_screenshot, probe_image,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "glance-drop-payload-{}-{tag}-{id}",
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
        fs::remove_dir_all(&self.0).ok();
    }
}

/// Test-only Trash: moves a payload into a fake Trash directory.
struct TestTrash(PathBuf);

impl PayloadTrash for TestTrash {
    fn trash(&self, path: &Path, friendly_name: &str) -> Result<(), TrashError> {
        fs::create_dir_all(&self.0).expect("create fake Trash");
        fs::rename(path, self.0.join(friendly_name))
            .map_err(|err| TrashError::new("test", err.to_string()))
    }
}

fn types(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_string()).collect()
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(33);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(b"IHDR");
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&[8, 6, 0, 0, 0]);
    out.extend_from_slice(&[0, 0, 0, 0]); // CRC is not required for header validation.
    out
}

fn tiff_le(width: u16, height: u16) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&8u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    for (tag, value) in [(256u16, width), (257, height)] {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&3u16.to_le_bytes()); // SHORT
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out
}

fn tiff_be(width: u16, height: u16) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"MM");
    out.extend_from_slice(&42u16.to_be_bytes());
    out.extend_from_slice(&8u32.to_be_bytes());
    out.extend_from_slice(&2u16.to_be_bytes());
    for (tag, value) in [(256u16, width), (257, height)] {
        out.extend_from_slice(&tag.to_be_bytes());
        out.extend_from_slice(&3u16.to_be_bytes()); // SHORT
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(&value.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
    }
    out.extend_from_slice(&0u32.to_be_bytes());
    out
}

#[test]
fn pasteboard_types_classify_to_one_payload_family_in_priority_order() {
    assert_eq!(
        classify_payload_types(&types(&["public.file-url"])),
        DropPayloadKind::FileUrls
    );
    assert_eq!(
        classify_payload_types(&types(&["NSFilenamesPboardType"])),
        DropPayloadKind::FileUrls
    );
    assert_eq!(
        classify_payload_types(&types(&["com.apple.pasteboard.promised-file-content-type"])),
        DropPayloadKind::FilePromises
    );
    assert_eq!(
        classify_payload_types(&types(&["Apple files promise pasteboard type"])),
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

    // The cheapest lossless source wins when a drag advertises several payloads.
    assert_eq!(
        classify_payload_types(&types(&["public.png", "public.file-url"])),
        DropPayloadKind::FileUrls
    );
    assert_eq!(
        classify_payload_types(&types(&[
            "public.tiff",
            "com.apple.pasteboard.promised-file-content-type",
        ])),
        DropPayloadKind::FilePromises
    );
    assert_eq!(
        classify_payload_types(&types(&["public.tiff", "public.png"])),
        DropPayloadKind::Image(ImageFormat::Png)
    );

    assert_eq!(
        classify_payload_types(&types(&["public.utf8-plain-text"])),
        DropPayloadKind::Unsupported
    );
    assert_eq!(classify_payload_types(&[]), DropPayloadKind::Unsupported);
}

#[test]
fn png_and_tiff_headers_provide_dimensions_without_decoding_pixels() {
    let png = probe_image(&png(320, 200)).expect("valid PNG header");
    assert_eq!(png.format, ImageFormat::Png);
    assert_eq!((png.width, png.height), (320, 200));

    let le = probe_image(&tiff_le(640, 480)).expect("valid little-endian TIFF header");
    assert_eq!(le.format, ImageFormat::Tiff);
    assert_eq!((le.width, le.height), (640, 480));

    let be = probe_image(&tiff_be(1024, 768)).expect("valid big-endian TIFF header");
    assert_eq!(be.format, ImageFormat::Tiff);
    assert_eq!((be.width, be.height), (1024, 768));
}

#[test]
fn malformed_or_oversized_images_are_rejected_before_any_file_is_written() {
    let truncated_png = {
        let mut data = png(10, 10);
        data.truncate(12);
        data
    };
    assert!(matches!(
        probe_image(&truncated_png),
        Err(DropPayloadError::MalformedImage(_))
    ));

    let truncated_tiff = tiff_le(10, 10)[..14].to_vec();
    assert!(matches!(
        probe_image(&truncated_tiff),
        Err(DropPayloadError::MalformedImage(_))
    ));

    assert!(matches!(
        probe_image(&png(9000, 100)),
        Err(DropPayloadError::ImageTooLarge { .. })
    ));
    assert!(matches!(
        probe_image(&png(8000, 6000)),
        Err(DropPayloadError::ImageTooLarge { .. })
    ));

    let tmp = TempDir::new("malformed-image");
    let mut cache = DropCache::new(tmp.path(), DropCacheLimits::default());
    assert!(
        cache
            .materialize_image("Broken", &truncated_png, DropCacheRetention::Retained)
            .is_err()
    );
    assert_eq!(cache.len(), 0);
    assert_eq!(cache.total_bytes(), 0);
    assert_eq!(
        fs::read_dir(tmp.path()).expect("read cache root").count(),
        0,
        "a rejected image must not leave a file behind"
    );
}

#[test]
fn bounded_cache_materializes_retained_and_transient_payloads_once() {
    let tmp = TempDir::new("materialize");
    let limits = DropCacheLimits {
        max_entries: 4,
        max_bytes: 1024,
        max_item_bytes: 512,
    };
    let mut cache = DropCache::new(tmp.path(), limits);

    let retained = cache
        .materialize_image("Browser Image", &png(20, 20), DropCacheRetention::Retained)
        .expect("retained image");
    assert!(retained.starts_with(tmp.path()));
    assert_eq!(retained.extension().and_then(|e| e.to_str()), Some("png"));
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.total_bytes(), png(20, 20).len());

    let transient = cache
        .materialize_image(
            "Pasted Shot",
            &tiff_le(30, 10),
            DropCacheRetention::Transient,
        )
        .expect("transient image");
    assert_eq!(transient.extension().and_then(|e| e.to_str()), Some("tiff"));
    assert_eq!(cache.len(), 2);
    assert_ne!(retained, transient, "each payload gets its own cache file");
    assert!(retained.is_file());
    assert!(transient.is_file());
}

#[test]
fn cache_bounds_reject_new_payloads_without_evicting_shelf_owned_files() {
    let tmp = TempDir::new("bounds");
    let limits = DropCacheLimits {
        max_entries: 1,
        max_bytes: 4096,
        max_item_bytes: 2048,
    };
    let mut cache = DropCache::new(tmp.path(), limits);

    let retained = cache
        .materialize_image("One", &png(10, 10), DropCacheRetention::Retained)
        .expect("first retained image");
    let err = cache
        .materialize_image("Two", &png(11, 11), DropCacheRetention::Retained)
        .expect_err("second retained image exceeds the entry bound");
    assert!(matches!(err, DropPayloadError::CacheFull { .. }));
    assert!(retained.is_file(), "a staged promise must stay revealable");
    assert_eq!(cache.len(), 1);

    let oversized = vec![0u8; 2049];
    let err = cache
        .materialize_bytes("Big", "bin", &oversized, DropCacheRetention::Retained)
        .expect_err("oversized item");
    assert!(matches!(err, DropPayloadError::TooLarge { .. }));
    assert_eq!(cache.len(), 1);
}

#[test]
fn transient_cache_entries_are_released_while_retained_entries_follow_the_shelf() {
    let tmp = TempDir::new("cleanup");
    let mut cache = DropCache::new(tmp.path(), DropCacheLimits::default());

    let staged = cache
        .materialize_image("Staged", &png(12, 12), DropCacheRetention::Retained)
        .expect("staged image");
    let shared = cache
        .materialize_image("Shared", &png(13, 13), DropCacheRetention::Transient)
        .expect("transient image");
    let other = cache
        .materialize_image("Other", &png(14, 14), DropCacheRetention::Retained)
        .expect("second staged image");

    assert_eq!(cache.release_transient(), 1);
    assert!(!shared.exists());
    assert!(staged.exists() && other.exists());

    cache.retain_only_except(
        std::slice::from_ref(&staged),
        &[],
        &TestTrash(tmp.path().join("Trash")),
    );
    assert!(staged.exists(), "a referenced shelf path must be kept");
    assert!(
        !other.exists(),
        "an orphaned staged payload must be removed"
    );
    assert_eq!(cache.len(), 1);
}

#[test]
fn adopted_promise_files_are_bounded_and_moved_into_the_cache() {
    let tmp = TempDir::new("promise");
    let source_dir = tmp.path().join(".pending");
    fs::create_dir_all(&source_dir).expect("pending dir");
    let source = source_dir.join("Promised Report.pdf");
    fs::write(&source, b"promise contents").expect("source file");

    let cache_root = tmp.path().join("cache");
    let mut cache = DropCache::new(
        &cache_root,
        DropCacheLimits {
            max_entries: 4,
            max_bytes: 1024,
            max_item_bytes: 64,
        },
    );

    let adopted = cache
        .materialize_file(&source, DropCacheRetention::Retained)
        .expect("adopt promised file");
    assert!(
        !source.exists(),
        "the pending copy is moved, not duplicated"
    );
    assert!(adopted.starts_with(&cache_root));
    assert_eq!(
        fs::read(&adopted).expect("read adopted"),
        b"promise contents"
    );
    assert!(adopted.to_string_lossy().contains("Promised Report.pdf"));

    let too_big = source_dir.join("Too Big.bin");
    fs::write(&too_big, vec![0u8; 65]).expect("big source file");
    let err = cache
        .materialize_file(&too_big, DropCacheRetention::Retained)
        .expect_err("oversized promise");
    assert!(matches!(err, DropPayloadError::TooLarge { .. }));
    assert_eq!(cache.len(), 1);
}

#[test]
fn drop_state_surfaces_a_bounded_rejection_then_clears_it_on_the_next_drag() {
    let mut drop = DropState::default();
    assert!(drop.rejection().is_none());

    assert!(drop.reject(DropZone::AirDrop, "That image can’t be dropped"));
    let rejection = drop.rejection().expect("stored rejection");
    assert_eq!(rejection.zone(), DropZone::AirDrop);
    assert_eq!(rejection.message(), "That image can’t be dropped");
    let revision = drop.revision();

    // Retreading the same rejection must not invalidate UI memos.
    assert!(!drop.reject(DropZone::AirDrop, "That image can’t be dropped"));
    assert_eq!(drop.revision(), revision);

    // The next drag entering the notch dismisses the old outcome.
    assert!(drop.apply(glance_core::drop::DropTarget {
        active: true,
        zone: None,
    }));
    assert!(drop.rejection().is_none());
    assert!(drop.revision() > revision);

    let long = "x".repeat(400);
    assert!(drop.reject(DropZone::Shelf, &long));
    let message = drop.rejection().expect("stored long rejection").message();
    assert!(
        message.chars().count() <= 96,
        "rejection messages must stay bounded: {} chars",
        message.chars().count()
    );
}

mod machine {
    use std::time::Duration;

    use glance_core::display::{DisplayGeometry, Rect};
    use glance_core::drop::DropZone;
    use glance_core::machine::{NotchConfig, NotchPhase, NotchSession, NotchTab};
    use glance_core::platform::{FakePlatform, PlatformEvent};

    fn display() -> DisplayGeometry {
        DisplayGeometry {
            uuid: "PAYLOAD-MBP-UUID".into(),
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

    fn config() -> NotchConfig {
        NotchConfig {
            hover_delay: Duration::from_millis(200),
            leave_delay: Duration::from_millis(250),
            deep_dormant_timeout: Duration::from_secs(60),

            hover_wake_in_fullscreen: true,
        }
    }

    #[test]
    fn rejected_payload_opens_the_shelf_with_a_clear_outcome_until_the_next_drag() {
        let mut session = NotchSession::start(config(), FakePlatform::new(vec![display()]));
        assert_eq!(session.machine().phase(), NotchPhase::WarmDormant);

        session.dispatch(PlatformEvent::DropPayloadRejected {
            zone: DropZone::AirDrop,
            message: String::from("Payload too large (max 64.0 MB)"),
        });

        assert_eq!(session.machine().phase(), NotchPhase::ExpandedNotch);
        assert_eq!(session.machine().active_tab(), NotchTab::Shelf);
        let rejection = session
            .machine()
            .drop()
            .rejection()
            .expect("payload rejection is visible");
        assert_eq!(rejection.zone(), DropZone::AirDrop);
        assert_eq!(rejection.message(), "Payload too large (max 64.0 MB)");

        // The next drag is a fresh interaction and dismisses the stale message.
        session.dispatch(PlatformEvent::DropSessionChanged {
            active: true,
            zone: Some(DropZone::Shelf),
        });
        assert!(session.machine().drop().rejection().is_none());
        assert!(session.machine().drop().is_shelf_highlighted());
    }

    #[test]
    fn successful_drop_clears_a_previous_rejection() {
        let mut session = NotchSession::start(config(), FakePlatform::new(vec![display()]));
        session.dispatch(PlatformEvent::DropPayloadRejected {
            zone: DropZone::Shelf,
            message: String::from("That image can’t be dropped"),
        });
        assert!(session.machine().drop().rejection().is_some());

        session.dispatch(PlatformEvent::DropSessionChanged {
            active: true,
            zone: Some(DropZone::Shelf),
        });
        session.dispatch(PlatformEvent::DropFilesDropped {
            zone: DropZone::Shelf,
            paths: vec![std::path::PathBuf::from("/tmp/Recovered Image.png")],
        });

        assert!(session.machine().drop().rejection().is_none());
        assert_eq!(session.machine().shelf().items().len(), 1);
    }

    #[test]
    fn a_rejection_does_not_replace_an_active_zone_highlight() {
        let mut session = NotchSession::start(config(), FakePlatform::new(vec![display()]));
        session.dispatch(PlatformEvent::DropSessionChanged {
            active: true,
            zone: Some(DropZone::AirDrop),
        });
        session.dispatch(PlatformEvent::DropPayloadRejected {
            zone: DropZone::AirDrop,
            message: String::from("That image can’t be dropped"),
        });

        assert_eq!(
            session.machine().drop().zone(),
            Some(DropZone::AirDrop),
            "a rejection while the drag is still over a zone must not clear the highlight"
        );
        session.dispatch(PlatformEvent::DropSessionChanged {
            active: false,
            zone: None,
        });
        assert_eq!(session.machine().drop().zone(), None);
    }
}

#[test]
fn cache_sweep_removes_interrupted_pending_dirs_and_keeps_unmanaged_old_files() {
    let tmp = TempDir::new("sweep");
    let root = tmp.path();
    fs::create_dir_all(root.join(".pending-123-0")).expect("pending dir");
    fs::write(root.join(".pending-123-0").join("partial.bin"), b"partial").expect("partial");
    for index in 0..3 {
        fs::write(root.join(format!("00{index}-old.bin")), b"old").expect("old file");
    }

    let mut cache = DropCache::new(
        root,
        DropCacheLimits {
            max_entries: 1,
            max_bytes: 1024,
            max_item_bytes: 64,
        },
    );
    let error = cache
        .materialize_bytes("Fresh", "bin", b"fresh", DropCacheRetention::Retained)
        .expect_err("a full retained cache refuses a new payload instead of evicting Shelf files");
    assert!(matches!(error, DropPayloadError::CacheFull { .. }));

    assert!(
        !root.join(".pending-123-0").exists(),
        "an interrupted promise directory must be removed on first use"
    );
    assert_eq!(
        cache.len(),
        3,
        "the lazy scan adopts old files without deleting them",
    );
    assert_eq!(
        fs::read_dir(root).expect("root").count(),
        3,
        "no pre-session payload is unlinked by the sweep"
    );
}

#[test]
fn cache_file_names_are_sanitized_and_never_escape_the_cache_root() {
    let tmp = TempDir::new("names");
    let root = tmp.path();
    let mut cache = DropCache::new(root, DropCacheLimits::default());

    let path = cache
        .materialize_bytes(
            "../../evil name?.bin",
            "../png/../x",
            b"payload",
            DropCacheRetention::Retained,
        )
        .expect("sanitized payload");
    assert_eq!(path.parent(), Some(root));
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    assert!(name.ends_with(".pngx"), "unexpected sanitized name: {name}");
    assert!(!name.contains('/') && !name.contains('?'));
    assert!(path.exists());
}

// REG-041, REG-042: see docs/regressions.md
#[test]
fn screenshot_clipboards_are_told_apart_from_ordinary_image_copies() {
    let types = |values: &[&str]| {
        values
            .iter()
            .map(|value| (*value).to_string())
            .collect::<Vec<_>>()
    };

    // AppKit adds the legacy `NSImage` flavors to *any* image it writes (a browser copy, a
    // Preview export, a screenshot). They are not a screenshot-specific signal, so they must
    // keep the generic title.
    assert!(!looks_like_screenshot(&types(&[
        "public.png",
        "public.tiff",
        "NeXT TIFF v4.0 pasteboard type",
    ])));
    assert!(!looks_like_screenshot(&types(&[
        "public.png",
        "Apple PNG pasteboard type",
    ])));
    // The screenshot UI's own pasteboard marker, when present, is the only decisive signal.
    assert!(looks_like_screenshot(&types(&[
        "com.apple.screencapture",
        "public.png",
    ])));

    // Chromium/web copies carry the same image data but also HTML/text (or a source marker),
    // so they keep the generic title.
    assert!(!looks_like_screenshot(&types(&[
        "public.png",
        "public.tiff",
        "public.html",
        "public.utf8-plain-text",
    ])));
    assert!(!looks_like_screenshot(&types(&[
        "public.png",
        "public.tiff",
        "org.nspasteboard.source",
    ])));
    // UTI image data alone has no reliable screenshot signal; the reader falls back to
    // "Pasted Image" rather than guessing.
    assert!(!looks_like_screenshot(&types(&[
        "public.png",
        "public.tiff",
    ])));
    assert!(!looks_like_screenshot(&types(&["public.png"])));
    assert!(!looks_like_screenshot(&[]));
}

#[test]
fn content_addressed_images_materialize_once_across_pastes_and_restarts() {
    let tmp = TempDir::new("content-addressed");
    let cache_root = tmp.path().join("cache");
    let mut cache = DropCache::new(&cache_root, DropCacheLimits::default());
    let image = png(48, 32);

    let first = cache
        .materialize_image_content_addressed("Pasted Image", &image, DropCacheRetention::Retained)
        .expect("first paste");
    let second = cache
        .materialize_image_content_addressed("Pasted Image", &image, DropCacheRetention::Retained)
        .expect("repeat paste");
    assert_eq!(
        first, second,
        "identical bytes must resolve to the same cache file"
    );
    assert_eq!(
        cache.len(),
        1,
        "a repeat paste must not stage a second copy"
    );
    assert_eq!(fs::read(&first).expect("read cached image"), image);
    assert_eq!(
        first.extension().and_then(|extension| extension.to_str()),
        Some("png")
    );

    // A fresh cache over the same root (an app relaunch) finds the existing content-addressed
    // file instead of writing a sequence-numbered duplicate.
    let mut restarted = DropCache::new(&cache_root, DropCacheLimits::default());
    let after_restart = restarted
        .materialize_image_content_addressed("Pasted Image", &image, DropCacheRetention::Retained)
        .expect("paste after restart");
    assert_eq!(
        after_restart, first,
        "content addressing must survive a relaunch"
    );
    assert_eq!(restarted.len(), 1);
    assert_eq!(
        fs::read_dir(&cache_root)
            .expect("read cache root")
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_file())
            .count(),
        1,
        "only one cache file exists for one image"
    );

    let distinct = cache
        .materialize_image_content_addressed(
            "Pasted Image",
            &png(48, 33),
            DropCacheRetention::Retained,
        )
        .expect("distinct image");
    assert_ne!(distinct, first, "different bytes stay separate");
    assert_eq!(cache.len(), 2);
}

#[test]
fn a_pasted_image_promotes_an_airdrop_copy_and_cleanup_leaves_user_files_alone() {
    let tmp = TempDir::new("paste-promote");
    let cache_root = tmp.path().join("cache");
    let user_file = tmp.path().join("User Original.png");
    fs::write(&user_file, b"user-owned bytes").expect("write user file");
    let image = png(24, 18);

    let mut cache = DropCache::new(&cache_root, DropCacheLimits::default());
    let shared = cache
        .materialize_image_content_addressed("Pasted Image", &image, DropCacheRetention::Transient)
        .expect("airdrop copy");
    cache.mark_share_pending(std::slice::from_ref(&shared));

    let pasted = cache
        .materialize_image_content_addressed("Pasted Image", &image, DropCacheRetention::Retained)
        .expect("paste of the same image");
    assert_eq!(
        shared, pasted,
        "the Shelf reuses the already materialized bytes"
    );
    assert_eq!(
        cache.release_share_pending(),
        0,
        "an image now owned by the Shelf must survive the share ending"
    );
    assert!(pasted.exists());

    // Removing the Shelf entry cleans up Glance's cached copy only.
    cache.retain_only_except(&[], &[], &TestTrash(tmp.path().join("Trash")));
    assert!(
        !pasted.exists(),
        "the unreferenced cache copy must be removed"
    );
    assert!(
        user_file.exists(),
        "cleanup must never touch a user-owned file"
    );
    assert_eq!(
        fs::read(&user_file).expect("read user file"),
        b"user-owned bytes"
    );
}

#[test]
fn share_only_entries_are_evicted_before_a_new_payload_is_refused() {
    let tmp = TempDir::new("evict");
    let mut cache = DropCache::new(
        tmp.path(),
        DropCacheLimits {
            max_entries: 1,
            max_bytes: 4096,
            max_item_bytes: 2048,
        },
    );
    let transient = cache
        .materialize_image("Share", &png(10, 10), DropCacheRetention::Transient)
        .expect("transient image");
    let retained = cache
        .materialize_image("Stage", &png(11, 11), DropCacheRetention::Retained)
        .expect("retained image replaces the share-only entry");
    assert!(!transient.exists(), "share-only entries are evictable");
    assert!(retained.exists());
    assert_eq!(cache.len(), 1);
}
