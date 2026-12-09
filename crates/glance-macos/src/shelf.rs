//! Native macOS File Shelf adapter: security-scoped `NSURL` bookmarks, async
//! `QLThumbnailGenerator` (`<= 96×96` straight-alpha RGBA8), and Finder reveal.
//!
//! Safety & memory invariants:
//! - Every `startAccessingSecurityScopedResource()` is paired with an RAII
//!   [`SecurityScopedAccess`] guard moved into async QuickLook completion blocks
//!   so kernel security-scoped slots never leak on error or panic.
//! - Every QuickLook thumbnail is drawn at `<= 96×96 px` and un-premultiplied to
//!   straight-alpha sRGB RGBA8 (`<= 36 KiB`) before crossing into `ThumbnailCache`.
//! - [`ShelfAdapter`] starts completely dormant (zero background threads at launch)
//!   and its worker stops with a bounded grace on teardown/drop (#116): a stuck
//!   save detaches instead of blocking the caller, never corrupting the atomic store.

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use glance_core::worker::{WorkerConfig, WorkerHandle};

    use glance_core::platform::PlatformEvent;
    use glance_core::shelf::{
        BookmarkValidation, ShelfEntry, ShelfFile, ShelfPathAvailability, ShelfStore,
        THUMBNAIL_MAX_DIMENSION, ThumbnailImage, clamped_thumbnail_dimensions, classify_shelf_path,
        decode_base64, encode_base64, normalize_path, unpremultiply_rgba_in_place,
    };
    use objc2::rc::Retained;
    use objc2::runtime::Bool;
    use objc2::{AnyThread, Message};
    use objc2_app_kit::NSWorkspace;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
        kCGColorSpaceSRGB,
    };
    use objc2_foundation::{
        NSArray, NSData, NSError, NSString, NSURL, NSURLBookmarkCreationOptions,
        NSURLBookmarkResolutionOptions,
    };
    use objc2_quick_look_thumbnailing::{
        QLThumbnailGenerationRequest, QLThumbnailGenerationRequestRepresentationTypes,
        QLThumbnailGenerator, QLThumbnailRepresentation,
    };

    type EventSink = Arc<dyn Fn(PlatformEvent) + Send + Sync>;

    /// RAII guard pairing `startAccessingSecurityScopedResource` with an unconditional
    /// `stopAccessingSecurityScopedResource` on drop.
    pub struct SecurityScopedAccess {
        url: Retained<NSURL>,
        active: bool,
    }

    // SAFETY: `NSURL` is immutable and thread-safe for reading and calling
    // `stopAccessingSecurityScopedResource` from QuickLook XPC completion queues.
    unsafe impl Send for SecurityScopedAccess {}

    impl SecurityScopedAccess {
        /// Begins security-scoped resource access for `url`.
        pub fn start(url: Retained<NSURL>) -> Self {
            // SAFETY: `url` is a valid retained `NSURL`; paired with `stop` in `Drop`.
            let active = unsafe { url.startAccessingSecurityScopedResource() };
            Self { url, active }
        }

        pub fn url(&self) -> &NSURL {
            &self.url
        }

        pub const fn is_active(&self) -> bool {
            self.active
        }
    }

    impl Drop for SecurityScopedAccess {
        fn drop(&mut self) {
            if self.active {
                // SAFETY: `self.active` guarantees `startAccessingSecurityScopedResource`
                // returned `true` on `self.url` and has not yet been balanced.
                unsafe {
                    self.url.stopAccessingSecurityScopedResource();
                }
                self.active = false;
            }
        }
    }

    /// Successfully resolved macOS security-scoped bookmark paired with its live RAII scope guard.
    pub struct ResolvedBookmark {
        pub path: PathBuf,
        pub is_stale: bool,
        pub access: SecurityScopedAccess,
    }

    /// Creates a macOS security-scoped `NSURL` bookmark for `path`.
    pub fn create_security_scoped_bookmark(path: &Path) -> Result<Vec<u8>, String> {
        let canonical = fs::canonicalize(path).unwrap_or_else(|_| normalize_path(path));
        let path_str = canonical.to_string_lossy();
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path_str));

        let scoped = url
            .bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
                NSURLBookmarkCreationOptions::WithSecurityScope,
                None,
                None,
            );
        let data = match scoped {
            Ok(data) => data,
            Err(scoped_err) => {
                // Fallback for environments where app-scoped entitlements reject WithSecurityScope
                // on specific paths: standard Foundation bookmark still tracks inode/moves.
                url.bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
                    NSURLBookmarkCreationOptions::empty(),
                    None,
                    None,
                )
                .map_err(|fallback_err| {
                    format!(
                        "bookmark creation failed (scoped: {}; fallback: {})",
                        scoped_err.localizedDescription(),
                        fallback_err.localizedDescription()
                    )
                })?
            }
        };

        Ok(data.to_vec())
    }

    /// Resolves persisted macOS security-scoped bookmark bytes into a live file path and RAII guard.
    pub fn resolve_security_scoped_bookmark(bytes: &[u8]) -> Result<ResolvedBookmark, String> {
        if bytes.is_empty() {
            return Err(String::from("empty bookmark data"));
        }
        let data = NSData::with_bytes(bytes);
        let mut is_stale = Bool::NO;

        // SAFETY: `data` and `&mut is_stale` are valid for the duration of the Foundation call.
        let resolved = unsafe {
            NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
                &data,
                NSURLBookmarkResolutionOptions::WithSecurityScope,
                None,
                &mut is_stale,
            )
        };
        let url = match resolved {
            Ok(url) => url,
            Err(scoped_err) => {
                is_stale = Bool::NO;
                // SAFETY: Retry with standard options for bookmarks created without app-scope.
                unsafe {
                    NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
                        &data,
                        NSURLBookmarkResolutionOptions::empty(),
                        None,
                        &mut is_stale,
                    )
                }
                .map_err(|fallback_err| {
                    format!(
                        "bookmark resolution failed (scoped: {}; fallback: {})",
                        scoped_err.localizedDescription(),
                        fallback_err.localizedDescription()
                    )
                })?
            }
        };

        let access = SecurityScopedAccess::start(url);
        let raw_path = access
            .url()
            .path()
            .map(|s| PathBuf::from(s.to_string()))
            .ok_or_else(|| String::from("resolved bookmark URL has no filesystem path"))?;
        let path = fs::canonicalize(&raw_path).unwrap_or_else(|_| normalize_path(&raw_path));

        Ok(ResolvedBookmark {
            path,
            is_stale: is_stale.as_bool(),
            access,
        })
    }

    /// Validates one persisted [`ShelfFile`] on startup using macOS security-scoped bookmark
    /// resolution, refreshing stale bookmarks, pruning deleted files, and keeping an entry whose
    /// volume is merely unmounted or unreadable as `Offline`.
    pub fn validate_shelf_item(item: &ShelfFile) -> BookmarkValidation {
        if let Some(bytes) = item.bookmark_bytes()
            && let Ok(resolved) = resolve_security_scoped_bookmark(&bytes)
        {
            let meta = match fs::metadata(&resolved.path) {
                Ok(meta) => meta,
                Err(err) => return unavailable_validation(&resolved.path, &err),
            };
            let is_dir = meta.is_dir();
            let file_size = if is_dir { 0 } else { meta.len() };
            if resolved.is_stale
                && let Ok(fresh) = create_security_scoped_bookmark(&resolved.path)
            {
                return BookmarkValidation::Refreshed {
                    resolved_path: resolved.path,
                    bookmark_bytes: fresh,
                    file_size,
                    is_dir,
                };
            }
            return BookmarkValidation::Valid {
                resolved_path: resolved.path,
                file_size,
                is_dir,
            };
        }

        // No bookmark or bookmark failed to resolve: check the direct path as fallback.
        let meta = match fs::metadata(&item.path) {
            Ok(meta) => meta,
            Err(err) => return unavailable_validation(&item.path, &err),
        };
        live_or_refreshed(&item.path, &meta)
    }

    /// Classifies a failed `stat` without turning an absent volume into a deletion.
    fn unavailable_validation(path: &Path, err: &io::Error) -> BookmarkValidation {
        match classify_shelf_path(path, err) {
            ShelfPathAvailability::Missing => BookmarkValidation::Invalid,
            ShelfPathAvailability::Live | ShelfPathAvailability::Offline => {
                BookmarkValidation::Offline
            }
        }
    }

    /// Builds `Valid`/`Refreshed` for a reachable direct path, matching the fallback policy.
    fn live_or_refreshed(path: &Path, meta: &fs::Metadata) -> BookmarkValidation {
        let resolved_path = fs::canonicalize(path).unwrap_or_else(|_| normalize_path(path));
        let is_dir = meta.is_dir();
        let file_size = if is_dir { 0 } else { meta.len() };
        if let Ok(fresh) = create_security_scoped_bookmark(&resolved_path) {
            BookmarkValidation::Refreshed {
                resolved_path,
                bookmark_bytes: fresh,
                file_size,
                is_dir,
            }
        } else {
            BookmarkValidation::Valid {
                resolved_path,
                file_size,
                is_dir,
            }
        }
    }

    /// Reveals `path` (preferring resolved security-scoped `bookmark_bytes`) in macOS Finder.
    pub fn reveal_in_finder(path: &Path, bookmark_bytes: Option<&[u8]>) -> bool {
        let resolved = bookmark_bytes.and_then(|b| resolve_security_scoped_bookmark(b).ok());
        let fallback_url = if resolved.is_none() {
            let s = path.to_string_lossy();
            Some(NSURL::fileURLWithPath(&NSString::from_str(&s)))
        } else {
            None
        };

        let url_ref: &NSURL = match (&resolved, &fallback_url) {
            (Some(r), _) => r.access.url(),
            (None, Some(u)) => u,
            (None, None) => return false,
        };

        let urls = NSArray::from_slice(&[url_ref]);
        let workspace = NSWorkspace::sharedWorkspace();
        workspace.activateFileViewerSelectingURLs(&urls);
        true
    }

    /// Extracts a `CGImage` into a strictly bounded `<= 96×96` straight-alpha sRGB RGBA8
    /// [`ThumbnailImage`] (`<= 36 KiB`) using CoreGraphics `CGBitmapContext`.
    pub fn cg_image_to_thumbnail(cg_img: &CGImage) -> Option<ThumbnailImage> {
        let src_w = u32::try_from(CGImage::width(Some(cg_img))).ok()?;
        let src_h = u32::try_from(CGImage::height(Some(cg_img))).ok()?;
        if src_w == 0 || src_h == 0 {
            return None;
        }

        let (dst_w, dst_h) = clamped_thumbnail_dimensions(src_w, src_h, THUMBNAIL_MAX_DIMENSION);
        let bytes_per_row = (dst_w as usize).checked_mul(4)?;
        let total_bytes = bytes_per_row.checked_mul(dst_h as usize)?;
        let mut rgba = vec![0u8; total_bytes];

        // SAFETY: `kCGColorSpaceSRGB` is a static CoreGraphics CFString symbol.
        let color_space = unsafe { CGColorSpace::with_name(Some(kCGColorSpaceSRGB)) }
            .or_else(CGColorSpace::new_device_rgb)?;

        // SAFETY: `rgba` has exact capacity `bytes_per_row * dst_h`, stays alive strictly longer
        // than `ctx`, and `PremultipliedLast` is supported by CoreGraphics RGBA8 bitmap contexts.
        let ctx = unsafe {
            CGBitmapContextCreate(
                rgba.as_mut_ptr().cast::<c_void>(),
                dst_w as usize,
                dst_h as usize,
                8,
                bytes_per_row,
                Some(&color_space),
                CGImageAlphaInfo::PremultipliedLast.0,
            )
        }?;

        let rect = CGRect::new(
            CGPoint::ZERO,
            CGSize::new(f64::from(dst_w), f64::from(dst_h)),
        );
        CGContext::draw_image(Some(&ctx), rect, Some(cg_img));
        drop(ctx);

        unpremultiply_rgba_in_place(&mut rgba);
        ThumbnailImage::try_new(dst_w, dst_h, rgba)
    }

    /// Generates an asynchronous `<= 96×96` RGBA8 QuickLook thumbnail via `QLThumbnailGenerator`.
    ///
    /// Keeps any [`SecurityScopedAccess`] guard alive inside the Objective-C completion block
    /// until `QuickLookSatellite` finishes and drops it immediately upon completion.
    pub fn generate_thumbnail_async(
        path: PathBuf,
        bookmark_bytes: Option<Vec<u8>>,
        on_done: impl FnOnce(Option<ThumbnailImage>) + Send + 'static,
    ) {
        let resolved = bookmark_bytes
            .as_deref()
            .and_then(|b| resolve_security_scoped_bookmark(b).ok());

        let (url_for_request, guard): (Retained<NSURL>, Option<SecurityScopedAccess>) =
            match resolved {
                Some(r) => {
                    let url = r.access.url().retain();
                    (url, Some(r.access))
                }
                None => {
                    let path_str = path.to_string_lossy();
                    (NSURL::fileURLWithPath(&NSString::from_str(&path_str)), None)
                }
            };

        // Request 48x48 pt at 2x scale = 96x96 physical pixels (strict <= 36 KiB cap).
        let req_size = CGSize::new(
            f64::from(THUMBNAIL_MAX_DIMENSION) / 2.0,
            f64::from(THUMBNAIL_MAX_DIMENSION) / 2.0,
        );

        // SAFETY: `url_for_request` is a valid retained file `NSURL`, and `QLThumbnailGenerationRequest`
        // is initialized with valid size, scale, and representation types.
        let request = unsafe {
            let req =
                QLThumbnailGenerationRequest::initWithFileAtURL_size_scale_representationTypes(
                    QLThumbnailGenerationRequest::alloc(),
                    &url_for_request,
                    req_size,
                    2.0,
                    QLThumbnailGenerationRequestRepresentationTypes::All,
                );
            req.setIconMode(true);
            req
        };

        // Hold both callback and RAII security-scoped guard until XPC completion fires.
        let completion_state = Mutex::new(Some((on_done, guard)));
        let block = crate::objc_guard::guarded_block2(
            "shelf.thumbnail_completion",
            move |rep: *mut QLThumbnailRepresentation, _err: *mut NSError| {
                // SAFETY: QuickLook invokes the completion handler with either null or a valid
                // `QLThumbnailRepresentation` pointer for the duration of the callback.
                let thumb = unsafe { rep.as_ref() }.and_then(|r| {
                    // SAFETY: `CGImage` getter returns a retained `CGImage` on live rep.
                    let cg = unsafe { r.CGImage() };
                    cg_image_to_thumbnail(&cg)
                });

                let taken = completion_state.lock().ok().and_then(|mut g| g.take());
                if let Some((callback, scoped_guard)) = taken {
                    // Release security-scoped access strictly before invoking user callback.
                    drop(scoped_guard);
                    callback(thumb);
                }
            },
        );

        // SAFETY: `sharedGenerator()` returns the process singleton; `request` and `block`
        // are valid ObjC objects (`generateBestRepresentationForRequest` copies `block`).
        unsafe {
            let generator = QLThumbnailGenerator::sharedGenerator();
            generator.generateBestRepresentationForRequest_completionHandler(&request, &block);
        }
    }

    enum WorkerMsg {
        PrepareItem {
            id: String,
            path: PathBuf,
            epoch: u64,
            export_name: Option<String>,
        },
        RequestThumbnail {
            id: String,
            path: PathBuf,
            bookmark_b64: Option<String>,
            epoch: u64,
        },
        /// Re-probe staged entries that are currently offline.
        RevalidateItems(Vec<ShelfEntry>),
        SaveShelf(Vec<ShelfEntry>),
        Shutdown,
    }

    /// Bounded grace for shelf worker teardown (#116): a save blocked on a busy
    /// volume detaches after this window rather than blocking quit/teardown.
    const SHELF_WORKER_SHUTDOWN_GRACE: Duration = Duration::from_millis(50);

    struct ShelfWorkerHandle {
        tx: mpsc::Sender<WorkerMsg>,
        handle: WorkerHandle,
    }

    /// Strictly lazy native macOS File Shelf worker handling bookmark creation,
    /// atomic `shelf.json` persistence, and async QuickLook thumbnail requests off
    /// the UI main thread.
    ///
    /// Spawns zero threads at launch while dormant and stops with a bounded grace
    /// on shutdown/drop (#116).
    pub struct ShelfAdapter {
        store: Option<Arc<ShelfStore>>,
        sink: EventSink,
        worker: Option<ShelfWorkerHandle>,
    }

    impl ShelfAdapter {
        pub fn new(store: Option<Arc<ShelfStore>>, sink: EventSink) -> Self {
            Self {
                store,
                sink,
                worker: None,
            }
        }

        pub fn is_worker_started(&self) -> bool {
            self.worker.is_some()
        }

        pub fn prepare_item(
            &mut self,
            id: String,
            path: PathBuf,
            epoch: u64,
            export_name: Option<String>,
        ) {
            self.ensure_worker_started();
            self.send(WorkerMsg::PrepareItem {
                id,
                path,
                epoch,
                export_name,
            });
        }

        pub fn request_thumbnail(
            &mut self,
            id: String,
            path: PathBuf,
            bookmark_b64: Option<String>,
            epoch: u64,
        ) {
            self.ensure_worker_started();
            self.send(WorkerMsg::RequestThumbnail {
                id,
                path,
                bookmark_b64,
                epoch,
            });
        }

        /// Re-checks offline entries on the worker. A reachable file answers with
        /// `ShelfItemPrepared` (clearing its badge); a deleted one with `ShelfItemInvalidated`.
        pub fn revalidate_items(&mut self, items: Vec<ShelfEntry>) {
            if items.is_empty() {
                return;
            }
            self.ensure_worker_started();
            self.send(WorkerMsg::RevalidateItems(items));
        }

        pub fn save_items(&mut self, items: Vec<ShelfEntry>) {
            if self.store.is_none() {
                return;
            }
            self.ensure_worker_started();
            self.send(WorkerMsg::SaveShelf(items));
        }

        pub fn shutdown(&mut self) {
            if let Some(mut worker) = self.worker.take() {
                // `Shutdown` queues behind any pending save, preserving the old
                // drain ordering; the bounded stop (#116) then joins within the
                // grace or detaches a worker stuck in a save.
                worker.tx.send(WorkerMsg::Shutdown).ok();
                let _ = worker.handle.stop(SHELF_WORKER_SHUTDOWN_GRACE);
            }
        }

        fn send(&self, msg: WorkerMsg) {
            if let Some(worker) = &self.worker {
                worker.tx.send(msg).ok();
            }
        }

        fn ensure_worker_started(&mut self) {
            if self.worker.is_some() {
                return;
            }
            let (tx, rx) = mpsc::channel::<WorkerMsg>();
            let store = self.store.clone();
            let sink = Arc::clone(&self.sink);

            if let Ok(handle) = WorkerHandle::spawn(
                WorkerConfig::new("glance-shelf").with_shutdown_grace(SHELF_WORKER_SHUTDOWN_GRACE),
                move |_token| run_shelf_worker(rx, store, sink),
            ) {
                self.worker = Some(ShelfWorkerHandle { tx, handle });
            }
        }
    }

    impl Drop for ShelfAdapter {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    fn run_shelf_worker(
        rx: mpsc::Receiver<WorkerMsg>,
        store: Option<Arc<ShelfStore>>,
        sink: EventSink,
    ) {
        while let Ok(msg) = rx.recv() {
            match msg {
                WorkerMsg::PrepareItem {
                    id,
                    path,
                    epoch,
                    export_name,
                } => {
                    let Ok(meta) = fs::metadata(&path) else {
                        sink(PlatformEvent::ShelfItemInvalidated { id });
                        continue;
                    };
                    let canonical_path =
                        fs::canonicalize(&path).unwrap_or_else(|_| normalize_path(&path));
                    let is_dir = meta.is_dir();
                    let file_size = if is_dir { 0 } else { meta.len() };
                    let bookmark_bytes = create_security_scoped_bookmark(&canonical_path).ok();
                    let bookmark_b64 = bookmark_bytes
                        .as_deref()
                        .filter(|b| !b.is_empty())
                        .map(encode_base64);
                    let export_path = export_name.as_deref().and_then(|display_name| {
                        crate::drop::export_shelf_file(&id, &canonical_path, display_name)
                    });

                    sink(PlatformEvent::ShelfItemPrepared {
                        id: id.clone(),
                        canonical_path: canonical_path.clone(),
                        bookmark_b64,
                        file_size,
                        is_dir,
                        export_path,
                    });

                    let thumb_sink = Arc::clone(&sink);
                    generate_thumbnail_async(canonical_path, bookmark_bytes, move |thumb| {
                        if let Some(thumbnail) = thumb {
                            thumb_sink(PlatformEvent::ShelfThumbnailReady {
                                id,
                                epoch,
                                thumbnail,
                            });
                        }
                    });
                }
                WorkerMsg::RequestThumbnail {
                    id,
                    path,
                    bookmark_b64,
                    epoch,
                } => {
                    let bookmark_bytes = bookmark_b64.as_deref().and_then(decode_base64);
                    let thumb_sink = Arc::clone(&sink);
                    generate_thumbnail_async(path, bookmark_bytes, move |thumb| {
                        if let Some(thumbnail) = thumb {
                            thumb_sink(PlatformEvent::ShelfThumbnailReady {
                                id,
                                epoch,
                                thumbnail,
                            });
                        }
                    });
                }
                WorkerMsg::RevalidateItems(items) => {
                    for item in items {
                        let ShelfEntry::File(file) = item else {
                            continue;
                        };
                        match validate_shelf_item(&file) {
                            BookmarkValidation::Valid {
                                resolved_path,
                                file_size,
                                is_dir,
                            } => sink(PlatformEvent::ShelfItemPrepared {
                                id: file.id.clone(),
                                canonical_path: resolved_path,
                                bookmark_b64: file.bookmark_b64.clone(),
                                file_size,
                                is_dir,
                                export_path: None,
                            }),
                            BookmarkValidation::Refreshed {
                                resolved_path,
                                bookmark_bytes,
                                file_size,
                                is_dir,
                            } => sink(PlatformEvent::ShelfItemPrepared {
                                id: file.id.clone(),
                                canonical_path: resolved_path,
                                bookmark_b64: Some(encode_base64(&bookmark_bytes)),
                                file_size,
                                is_dir,
                                export_path: None,
                            }),
                            // Still unreachable: keep the entry and its badge; retry next open.
                            BookmarkValidation::Offline => {}
                            BookmarkValidation::Invalid => {
                                sink(PlatformEvent::ShelfItemInvalidated { id: file.id });
                            }
                        }
                    }
                }
                WorkerMsg::SaveShelf(items) => {
                    // One writer owns both the save and the cache collection. Collection is
                    // inside `save_then_collect`, so it only runs after this exact item set is
                    // durable, and it is held after a corrupt recovery or before the startup
                    // snapshot has merged.
                    if let Some(store) = &store {
                        // A failure is already logged as `shelf.save_failed` by the store; the
                        // in-memory Shelf stays live and the next mutation retries.
                        let _commit = store.save_then_collect(&items, |plan| {
                            let retained_paths: Vec<PathBuf> = plan
                                .items
                                .iter()
                                .filter_map(|item| item.path().map(Path::to_path_buf))
                                .collect();
                            let exported_paths: Vec<PathBuf> = plan
                                .items
                                .iter()
                                .filter_map(|item| item.export_path().map(Path::to_path_buf))
                                .collect();
                            let removed =
                                crate::drop::retain_cached_paths(&retained_paths, plan.protected);
                            if plan.collect_exports {
                                crate::drop::retain_exported_paths(&exported_paths);
                            }
                            removed
                        });
                    }
                }
                WorkerMsg::Shutdown => break,
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::{
    ResolvedBookmark, SecurityScopedAccess, ShelfAdapter, cg_image_to_thumbnail,
    create_security_scoped_bookmark, generate_thumbnail_async, resolve_security_scoped_bookmark,
    reveal_in_finder, validate_shelf_item,
};
