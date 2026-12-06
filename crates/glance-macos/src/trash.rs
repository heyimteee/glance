//! macOS Trash disposition for Glance-owned Drop Cache payloads (spec #88 decision 9).
//!
//! Removing a pasted image, a received file promise, or the oldest Shelf item evicted by the cap
//! hands the payload here instead of unlinking it. The core never calls this module directly:
//! [`glance_core::drop_payload::PayloadTrash`] is the seam, and core tests use a recording fake.
//! No test ever touches the user's real Trash.

#[cfg(target_os = "macos")]
mod imp {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use glance_core::diag::{self, Level};
    use glance_core::drop_payload::{PayloadTrash, TrashError};
    use objc2::rc::Retained;
    use objc2_foundation::{NSFileManager, NSString, NSURL};

    static STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

    /// Sends a payload to the user's macOS Trash under its friendly name.
    ///
    /// `NSFileManager` always trashes an item under its current file name, so the payload is
    /// first moved (same volume, no copy) into a per-call staging directory beside it.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct MacPayloadTrash;

    impl PayloadTrash for MacPayloadTrash {
        fn trash(&self, path: &Path, friendly_name: &str) -> Result<(), TrashError> {
            let Some(parent) = path.parent() else {
                return Err(TrashError::new("io", "payload has no parent directory"));
            };
            let name = friendly_file_name(friendly_name, path);
            let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
            let stage = parent.join(format!(".trash-{}-{seq}", std::process::id()));
            fs::create_dir(&stage).map_err(|err| {
                TrashError::new("io", format!("create {}: {err}", stage.display()))
            })?;

            let staged: PathBuf = stage.join(&name);
            if let Err(err) = fs::rename(path, &staged) {
                fs::remove_dir(&stage).ok();
                return Err(TrashError::new(
                    "io",
                    format!("stage {}: {err}", path.display()),
                ));
            }

            let url = NSURL::fileURLWithPath(&NSString::from_str(&staged.to_string_lossy()));
            let manager = NSFileManager::defaultManager();
            let mut resulting: Option<Retained<NSURL>> = None;
            match manager.trashItemAtURL_resultingItemURL_error(&url, Some(&mut resulting)) {
                Ok(()) => {
                    fs::remove_dir(&stage).ok();
                    Ok(())
                }
                Err(error) => {
                    // Put the payload back at the path the cache index knows, so the next
                    // collection retries instead of dropping an entry whose file moved.
                    let restored = fs::rename(&staged, path).is_ok();
                    if restored {
                        fs::remove_dir(&stage).ok();
                    } else {
                        // The bytes are still on disk under the staging name; log where, hashed,
                        // so a field report can recover them without writing the path in clear.
                        diag::event(Level::Error, "shelf.trash_stage_stranded")
                            .private("path", staged.display().to_string())
                            .emit();
                    }
                    let code = error.code() as i64;
                    Err(TrashError::with_code(
                        "appkit",
                        code,
                        error.localizedDescription().to_string(),
                    ))
                }
            }
        }
    }

    /// The file name the Trash shows: the caller's friendly name when it is safe, otherwise the
    /// payload's own name. Never a path or a hidden staging name.
    fn friendly_file_name(friendly_name: &str, payload: &Path) -> String {
        Path::new(friendly_name)
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty() && !name.starts_with('.'))
            .map(str::to_owned)
            .or_else(|| {
                payload
                    .file_name()
                    .and_then(|name| name.to_str())
                    .filter(|name| !name.is_empty() && !name.starts_with('.'))
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| String::from("Glance Payload"))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_trash_name_is_one_safe_file_name() {
            assert_eq!(
                friendly_file_name("Screenshot.png", Path::new("/cache/0000-Pasted Image.png")),
                "Screenshot.png"
            );
            assert_eq!(
                friendly_file_name("../escape.txt", Path::new("/cache/0000-Report.pdf")),
                "escape.txt"
            );
            assert_eq!(
                friendly_file_name(".hidden", Path::new("/cache/0000-Report.pdf")),
                "0000-Report.pdf"
            );
            assert_eq!(
                friendly_file_name("", Path::new("/cache/0000-Report.pdf")),
                "0000-Report.pdf"
            );
            assert_eq!(friendly_file_name("", Path::new("/")), "Glance Payload");
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::MacPayloadTrash;
