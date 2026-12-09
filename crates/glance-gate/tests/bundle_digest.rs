//! The whole-bundle digest used for the certified app and the shipping comparison.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use glance_gate::digest::{bundle_shipping, bundle_whole};

fn temp_bundle() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!(
        "glance-gate-bundle-{}-{nanos}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(root.join("Contents/MacOS")).expect("bundle");
    std::fs::write(root.join("Contents/MacOS/Glance"), "binary").expect("binary");
    std::fs::write(root.join("Contents/Info.plist"), "plist").expect("plist");
    std::fs::create_dir_all(root.join("Contents/_CodeSignature")).expect("signature");
    std::fs::write(root.join("Contents/_CodeSignature/CodeResources"), "sig").expect("sig");
    std::os::unix::fs::symlink("MacOS/Glance", root.join("Contents/GlanceLink")).expect("link");
    root
}

fn mode(path: &Path, mode: u32) {
    let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
    permissions.set_mode(mode);
    std::fs::set_permissions(path, permissions).expect("chmod");
}

#[test]
fn a_changed_mode_changes_the_whole_bundle_digest() {
    let root = temp_bundle();
    let before = bundle_whole(&root).expect("digest");
    mode(&root.join("Contents/MacOS/Glance"), 0o755);
    let after = bundle_whole(&root).expect("digest");
    assert_ne!(before, after, "the file mode is part of the bundle");
    drop(std::fs::remove_dir_all(root));
}

#[test]
fn a_changed_symlink_target_changes_the_whole_bundle_digest() {
    let root = temp_bundle();
    let before = bundle_whole(&root).expect("digest");
    std::fs::remove_file(root.join("Contents/GlanceLink")).expect("remove");
    std::os::unix::fs::symlink("MacOS/Other", root.join("Contents/GlanceLink")).expect("link");
    let after = bundle_whole(&root).expect("digest");
    assert_ne!(before, after, "the symlink target is part of the bundle");
    drop(std::fs::remove_dir_all(root));
}

#[test]
fn a_changed_symlink_target_changes_the_staged_bundle_digest() {
    // Finding 3: digest::path keys a staged bundle. A retargeted symlink inside it must change
    // the key, or a stored pass survives a different bundle.
    let root = temp_bundle();
    let before = glance_gate::digest::path(&root).expect("digest");
    std::fs::remove_file(root.join("Contents/GlanceLink")).expect("remove");
    std::os::unix::fs::symlink("MacOS/Other", root.join("Contents/GlanceLink")).expect("link");
    let after = glance_gate::digest::path(&root).expect("digest");
    assert_ne!(
        before, after,
        "digest::path must hash the symlink target inside a bundle"
    );
    drop(std::fs::remove_dir_all(root));
}

#[test]
fn the_shipping_digest_ignores_the_signature_but_not_the_files() {
    let root = temp_bundle();
    let before = bundle_shipping(&root).expect("digest");
    std::fs::write(
        root.join("Contents/_CodeSignature/CodeResources"),
        "new sig",
    )
    .expect("sig");
    assert_eq!(
        before,
        bundle_shipping(&root).expect("digest"),
        "the signature is not part of the shipping comparison"
    );
    std::fs::write(root.join("Contents/MacOS/Glance"), "new binary").expect("binary");
    assert_ne!(
        before,
        bundle_shipping(&root).expect("digest"),
        "the executable is part of the shipping comparison"
    );
    drop(std::fs::remove_dir_all(root));
}

#[test]
fn the_two_digests_differ_on_a_signed_bundle() {
    let root = temp_bundle();
    assert_ne!(
        bundle_whole(&root).expect("whole"),
        bundle_shipping(&root).expect("shipping")
    );
    drop(std::fs::remove_dir_all(root));
}
