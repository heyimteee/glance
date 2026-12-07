//! Content digests for stored-verdict keys. A key never contains a path or an mtime: only the
//! bytes of the things a stage reads. A bundle is hashed as its relative layout plus the content
//! of every regular file, so two checkouts with identical bundles key the same.
//!
//! Symlinks contribute their relative name but not a second copy of their target; the target is
//! hashed where it appears as a regular file. Absolute link targets would make the key
//! checkout-dependent, which is exactly what this module avoids.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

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
            hasher.update(child.to_string_lossy().as_bytes());
            hasher.update(b"\0symlink\n");
        }
    }
    Some(())
}
