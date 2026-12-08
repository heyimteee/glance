//! Content digests for stored-verdict keys. A key never contains a path or an mtime: only the
//! bytes of the things a stage reads. A bundle is hashed as its relative layout plus the content
//! of every regular file, so two checkouts with identical bundles key the same.
//!
//! Symlinks contribute their relative name and their target text. A retargeted link therefore
//! changes the key, while a relative link keeps identical bundles in two checkouts keyed the
//! same.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A digest of one byte slice, prefixed so a stored value says what it is.
pub fn bytes(data: &[u8]) -> String {
    format!("blake3:{}", blake3::hash(data).to_hex())
}

/// A digest of one regular file, streamed so a large executable is not read into memory.
pub fn file(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Some(format!("blake3:{}", hasher.finalize().to_hex()))
}

/// A digest of a file or a directory bundle. `None` means unreadable, which means no key.
pub fn path(path: &Path) -> Option<String> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if metadata.is_dir() {
        bundle(path)
    } else if metadata.is_file() {
        file(path)
    } else {
        None
    }
}

/// A digest of the whole source tree: path and content of every tracked and untracked
/// non-ignored file, so an uncommitted edit or a new file is an input and an ignored build
/// artifact is not. A deleted tracked path contributes its name as `deleted`; a submodule
/// (gitlink) contributes its path only.
///
/// This is deliberately over-inclusive and is computed once per run by the caller. It uses
/// `git ls-files`, so a checkout without git (or outside a repository) is unreadable and gets no
/// key, which means the stage runs.
pub fn source_tree(root: &Path) -> Option<String> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(root)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        // A parent `GIT_DIR`/`GIT_WORK_TREE`/`GIT_INDEX_FILE` must not point the digest at a
        // different repository. Keep only what git needs to start.
        .env_clear()
        .env("GIT_OPTIONAL_LOCKS", "0");
    for name in ["PATH", "HOME", "DEVELOPER_DIR"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let paths: BTreeSet<Vec<u8>> = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(<[u8]>::to_vec)
        .collect();
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"glance-gate.source-tree/v1\n");
    for path in paths {
        let relative = path_from_bytes(&path);
        let full = root.join(&relative);
        hasher.update(&(path.len() as u64).to_le_bytes());
        hasher.update(&path);
        match fs::symlink_metadata(&full) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let target = fs::read_link(&full).ok()?;
                hasher.update(b"\0symlink\0");
                hasher.update(target.to_string_lossy().as_bytes());
            }
            Ok(metadata) if metadata.is_file() => {
                let digest = file(&full)?;
                hasher.update(b"\0file\0");
                hasher.update(&file_mode(&metadata).to_le_bytes());
                hasher.update(digest.as_bytes());
            }
            Ok(metadata) if metadata.is_dir() => {
                hasher.update(b"\0gitlink\0");
            }
            Err(_) => {
                hasher.update(b"\0deleted\0");
            }
            Ok(_) => {
                hasher.update(b"\0other\0");
            }
        }
        hasher.update(b"\n");
    }
    Some(format!("blake3:{}", hasher.finalize().to_hex()))
}

#[cfg(unix)]
fn file_mode(metadata: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode()
}

#[cfg(not(unix))]
fn file_mode(_metadata: &fs::Metadata) -> u32 {
    0
}

#[cfg(unix)]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(OsStr::from_bytes(bytes))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

/// The versions of every compiler and SDK a script can build with. Missing tools are recorded as
/// absent, so a disappearing toolchain also changes the key. The caller computes this once per
/// run and supplies the stage's effective `PATH`.
pub fn toolchain_report(path: Option<&OsStr>) -> String {
    let mut report = String::new();
    for (program, args) in [
        ("rustc", &["-Vv"][..]),
        ("cargo", &["-V"][..]),
        ("swiftc", &["--version"][..]),
        ("xcodebuild", &["-version"][..]),
        ("xcrun", &["--sdk", "macosx", "--show-sdk-version"][..]),
        ("python3", &["--version"][..]),
    ] {
        report.push_str(program);
        report.push('\n');
        let mut command = Command::new(program);
        if let Some(path) = path {
            command.env("PATH", path);
        }
        match command.args(args).output() {
            Ok(output) => {
                let text = format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout).trim(),
                    String::from_utf8_lossy(&output.stderr).trim()
                );
                if output.status.success() && !text.is_empty() {
                    report.push_str(&text);
                } else {
                    report.push_str(&format!("status={:?} {text}", output.status.code()));
                }
            }
            Err(error) => report.push_str(&format!("absent: {error}")),
        }
        report.push('\n');
    }
    report
}

fn bundle(root: &Path) -> Option<String> {
    let mut hasher = blake3::Hasher::new();
    walk(root, Path::new(""), &mut hasher)?;
    Some(format!("blake3:{}", hasher.finalize().to_hex()))
}

fn walk(root: &Path, relative: &Path, hasher: &mut blake3::Hasher) -> Option<()> {
    let mut entries = fs::read_dir(root)
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).ok()?;
        let child = relative.join(entry.file_name());
        if metadata.is_dir() {
            walk(&path, &child, hasher)?;
        } else if metadata.is_file() {
            let digest = file(&path)?;
            hasher.update(child.to_string_lossy().as_bytes());
            hasher.update(b"\0file\0");
            hasher.update(digest.as_bytes());
            hasher.update(b"\n");
        } else if metadata.file_type().is_symlink() {
            // The target is part of the identity: a retargeted link serves different bytes even
            // when every regular file is unchanged. Mirrors `bundle_filtered`'s encoding.
            let target = fs::read_link(&path).ok()?;
            hasher.update(child.to_string_lossy().as_bytes());
            hasher.update(b"\0symlink\0");
            hasher.update(target.to_string_lossy().as_bytes());
            hasher.update(b"\n");
        }
    }
    Some(())
}

/// The whole-bundle digest used for the certified app. Every entry contributes its relative
/// path, its Unix mode, its content digest (or symlink target), so a changed mode or a swapped
/// symlink target invalidates the digest. The signature is part of this digest: it is what the
/// certified bundle is.
pub fn bundle_whole(root: &Path) -> Option<String> {
    bundle_filtered(root, false)
}

/// The shipping-comparison digest: the same walk with `_CodeSignature` omitted and the
/// Info.plist name/id keys left out, so the lead can compare the DMG's app with the certified
/// app. Every other file, mode and symlink target is still included.
pub fn bundle_shipping(root: &Path) -> Option<String> {
    bundle_filtered(root, true)
}

fn bundle_filtered(root: &Path, shipping: bool) -> Option<String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(if shipping {
        b"glance-gate.bundle-shipping/v1\n"
    } else {
        b"glance-gate.bundle/v1\n"
    });
    walk_whole(root, Path::new(""), &mut hasher, shipping)?;
    Some(format!("blake3:{}", hasher.finalize().to_hex()))
}

fn walk_whole(
    root: &Path,
    relative: &Path,
    hasher: &mut blake3::Hasher,
    shipping: bool,
) -> Option<()> {
    let mut entries = fs::read_dir(root)
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let child = relative.join(entry.file_name());
        if shipping
            && child
                .components()
                .any(|part| part.as_os_str() == "_CodeSignature")
        {
            continue;
        }
        let metadata = fs::symlink_metadata(&path).ok()?;
        if metadata.is_dir() {
            walk_whole(&path, &child, hasher, shipping)?;
        } else if metadata.file_type().is_symlink() {
            let target = fs::read_link(&path).ok()?;
            hasher.update(child.to_string_lossy().as_bytes());
            hasher.update(b"\0symlink\0");
            hasher.update(target.to_string_lossy().as_bytes());
            hasher.update(b"\n");
        } else if metadata.is_file() {
            let digest = if shipping && child.ends_with("Contents/Info.plist") {
                info_plist_without_name_keys(&path)
                    .unwrap_or_else(|| file(&path).unwrap_or_default())
            } else {
                file(&path)?
            };
            hasher.update(child.to_string_lossy().as_bytes());
            hasher.update(b"\0file\0");
            hasher.update(&file_mode(&metadata).to_le_bytes());
            hasher.update(digest.as_bytes());
            hasher.update(b"\n");
        }
    }
    Some(())
}

/// The Info.plist content with the bundle name/display-name/id keys removed, as canonical JSON.
/// The Mac's `plutil` does the binary-plist decoding; an unreadable plist falls back to the raw
/// file, which is still deterministic.
fn info_plist_without_name_keys(path: &Path) -> Option<String> {
    let output = Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-"])
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let mut value: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let object = value.as_object_mut()?;
    for key in [
        "CFBundleName",
        "CFBundleDisplayName",
        "CFBundleIdentifier",
        "CFBundleExecutable",
    ] {
        object.remove(key);
    }
    serde_json::to_string(&value).ok()
}
