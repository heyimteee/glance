//! Seam-4 logic tests for the app-owned drop cache's Shelf export links and share cleanup.
//! These call the explicit-root helpers so no user Application Support files are touched.

#![cfg(target_os = "macos")]

use std::path::PathBuf;
use std::time::Duration;

use glance_core::diag;
use glance_macos::drop::{
    accepts_drop_payload, drop_cache_root, expanded_layout, export_shelf_file_in,
    pending_payload_dir_count, retain_exported_paths_in, shell_rect,
};

fn temp_root(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "glance-drop-export-{}-{tag}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&root).expect("create temp root");
    root
}

#[test]
fn layout_helpers_are_the_shared_expanded_geometry() {
    let layout = expanded_layout();
    assert_eq!(layout.canvas.width, 680.0);
    assert_eq!(layout.canvas.height, 220.0);
    assert_eq!(shell_rect(&layout), layout.shell);
    assert!(accepts_drop_payload(&["public.file-url".into()]));
    assert!(!accepts_drop_payload(&["public.utf8-plain-text".into()]));
    assert!(!drop_cache_root().as_os_str().is_empty());
    let _ = pending_payload_dir_count();
}

#[test]
fn shelf_exports_are_stable_hard_links_and_orphans_are_pruned() {
    let root = temp_root("exports");
    let source = root.join("cache-image.png");
    std::fs::write(&source, b"png bytes").expect("write source");

    let export = export_shelf_file_in(&root, "entry-a", &source, "Screenshot.png")
        .expect("create export link");
    assert_eq!(export, root.join("Exports/entry-a/Screenshot.png"));
    assert_eq!(std::fs::read(&export).expect("read export"), b"png bytes");
    use std::os::unix::fs::MetadataExt;
    assert_eq!(
        std::fs::metadata(&export).expect("export meta").ino(),
        std::fs::metadata(&source).expect("source meta").ino(),
        "an export is a hard link, never a second copy"
    );
    assert_eq!(
        export_shelf_file_in(&root, "entry-a", &source, "Screenshot.png"),
        Some(export.clone())
    );
    assert!(
        export_shelf_file_in(&root, "entry-a", &root.join("missing.png"), "Missing.png").is_none()
    );

    let orphan =
        export_shelf_file_in(&root, "entry-b", &source, "Pasted Image.png").expect("second export");
    retain_exported_paths_in(&root, std::slice::from_ref(&export));
    assert!(export.is_file());
    assert!(!orphan.exists(), "an unkept export directory is removed");
    retain_exported_paths_in(&root, &[PathBuf::from("/somewhere/else.png")]);
    assert!(
        !export.exists(),
        "a keep list outside the cache keeps nothing (documented semantics)"
    );

    std::fs::remove_dir_all(root).expect("clean temp root");
}

#[test]
fn a_missing_exports_directory_is_a_no_op() {
    let root = temp_root("missing");
    retain_exported_paths_in(&root, &[]);
    assert!(!root.join("Exports").exists());
    std::fs::remove_dir_all(root).expect("clean temp root");
}

// REG-T145-1: see docs/regressions.md
#[test]
fn a_failed_export_cleanup_is_logged_instead_of_silently_swallowed() {
    let root = temp_root("cleanup-log");
    let log_path = root.join("Glance.log");
    assert!(
        diag::start(diag::Config::new(&log_path)),
        "test owns the process log"
    );

    let exports = root.join("Exports");
    let orphan = exports.join("entry-a");
    std::fs::create_dir_all(&orphan).expect("create orphan export directory");

    // A read-only Exports directory makes the orphan's removal fail. Emptying it first would
    // partially consume the orphan and make the assertion about the failure ambiguous.
    let mut permissions = std::fs::metadata(&exports)
        .expect("exports metadata")
        .permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o555);
    }
    #[cfg(not(unix))]
    permissions.set_readonly(true);
    std::fs::set_permissions(&exports, permissions).expect("make Exports read-only");

    retain_exported_paths_in(&root, &[]);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&exports)
            .expect("exports metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&exports, permissions).expect("restore Exports permissions");
    }

    assert!(
        orphan.is_dir(),
        "a failed cleanup keeps the orphan for a later retry"
    );
    assert!(diag::flush(Duration::from_secs(2)), "log flushes");
    let log = std::fs::read_to_string(&log_path).expect("read product log");
    assert!(
        log.contains("code=shelf.export_cleanup_failed "),
        "the failed export cleanup needs an event code:\n{log}"
    );
    assert!(
        !log.contains(&orphan.display().to_string()),
        "an export path is personal content and must be hashed:\n{log}"
    );

    std::fs::remove_dir_all(root).expect("clean temp root");
}
