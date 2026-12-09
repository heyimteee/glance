//! Glance-owned macOS overlay drag destination.
//!
//! Rune creates the overlay panel but installs no drag destination for overlays, so Finder
//! file drops never reached the Shelf. This module adds a transparent `NSView` above the
//! overlay content view, registers it for file URLs, file promises, and PNG/TIFF images,
//! maps the drag through the shared [`DropLayout`], and forwards zone-explicit
//! [`PlatformEvent`]s to the core.
//!
//! Promised files and pasteboard images are materialized into the bounded app-owned
//! [`DropCache`] off the UI thread, normalized to paths, and accepted by the existing Shelf
//! and AirDrop routes. Refused payloads report a short reason to the core. Idle cost is
//! zero: the view has no timers, polling, or drawables, and `hitTest:` returns `nil` unless
//! a drag session is in flight.

use glance_core::display::Rect;
use glance_core::drop::{DropLayout, DropTarget};
use glance_core::drop_payload::{DropPayloadKind, classify_payload_types};

/// Converts a point in a view's bounds (AppKit bottom-up unless the view is flipped) into the
/// top-down coordinates of the expanded overlay canvas.
///
/// The panel is centered at the top edge, so a narrower dormant panel maps its local X by the
/// half-width difference; Y already starts at the top edge once flipped.
pub fn canvas_point(
    local_x: f32,
    local_y: f32,
    view_width: f32,
    view_height: f32,
    is_flipped: bool,
    layout: &DropLayout,
) -> (f32, f32) {
    let x = local_x + (layout.canvas.width - view_width) * 0.5;
    let y = if is_flipped {
        local_y
    } else {
        view_height - local_y
    };
    (x, y)
}

/// Maps an AppKit view point to the shared drop target.
pub fn target_at_view_point(
    layout: &DropLayout,
    local_x: f32,
    local_y: f32,
    view_width: f32,
    view_height: f32,
    is_flipped: bool,
) -> DropTarget {
    let (x, y) = canvas_point(
        local_x,
        local_y,
        view_width,
        view_height,
        is_flipped,
        layout,
    );
    layout.target_at(x, y)
}

/// `true` for the pasteboard types this ticket accepts: file URLs, file promises, and raw
/// PNG/TIFF image data. Text and remote-URL-only drags are not drop destinations.
pub fn accepts_drop_payload(types: &[String]) -> bool {
    !matches!(classify_payload_types(types), DropPayloadKind::Unsupported)
}

/// Overlay drop layout in canvas points, exposed for native hit-testing.
pub fn expanded_layout() -> DropLayout {
    DropLayout::default()
}

/// Overlay drop view bounds helper used by native tests and installers.
pub fn shell_rect(layout: &DropLayout) -> Rect {
    layout.shell
}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::Cell;
    use std::collections::HashSet;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

    use glance_core::diag::{self, Level};
    use glance_core::drop::{DropTarget, DropZone};
    use glance_core::drop_payload::{
        DropCache, DropCacheLimits, DropCacheRetention, DropPayloadError, DropPayloadKind,
        ImageFormat, MAX_DROP_PAYLOAD_BYTES, MAX_DROP_PAYLOAD_ITEMS, MAX_DROP_PAYLOAD_TOTAL_BYTES,
        classify_payload_types, default_drop_cache_path, sanitize_file_name,
    };
    use glance_core::platform::PlatformEvent;
    use glance_core::worker::{WorkerConfig, WorkerHandle};
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, NSObjectProtocol, ProtocolObject};
    use objc2::{
        ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    };
    use objc2_app_kit::{
        NSApplication, NSAutoresizingMaskOptions, NSDragOperation, NSDraggingDestination,
        NSDraggingInfo, NSFilePromiseReceiver, NSPasteboard, NSPasteboardTypeFileURL,
        NSPasteboardTypePNG, NSPasteboardTypeTIFF, NSPasteboardTypeURL, NSView,
    };
    use objc2_foundation::{
        NSArray, NSDictionary, NSError, NSOperationQueue, NSPoint, NSRect, NSString, NSURL,
    };

    use super::{accepts_drop_payload, expanded_layout, target_at_view_point};
    use crate::objc_guard::{guarded, guarded_void};

    type EventSink = Arc<dyn Fn(PlatformEvent) + Send + Sync>;

    static DROP_CACHE: OnceLock<Mutex<DropCache>> = OnceLock::new();
    static PENDING_SEQ: AtomicU64 = AtomicU64::new(0);

    fn cache_root() -> PathBuf {
        default_drop_cache_path().unwrap_or_else(|| std::env::temp_dir().join("glance-drop-cache"))
    }

    fn cache() -> MutexGuard<'static, DropCache> {
        DROP_CACHE
            .get_or_init(|| Mutex::new(DropCache::new(cache_root(), DropCacheLimits::default())))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn retention_for(zone: DropZone) -> DropCacheRetention {
        match zone {
            DropZone::Shelf => DropCacheRetention::Retained,
            DropZone::AirDrop => DropCacheRetention::Transient,
        }
    }

    /// Path of the app-owned materialization cache (used by live QA and diagnostics).
    pub fn drop_cache_root() -> PathBuf {
        cache_root()
    }

    /// Number of interrupted promise staging directories currently on disk.
    pub fn pending_payload_dir_count() -> usize {
        fs::read_dir(cache_root())
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.file_name().to_string_lossy().starts_with(".pending-"))
                    .count()
            })
            .unwrap_or(0)
    }

    /// Marks share-only materialized files so they can be removed when the share ends.
    /// Retained Shelf files are never affected.
    pub fn mark_share_pending(paths: &[PathBuf]) {
        cache().mark_share_pending(paths);
    }

    /// Removes share-only files after completion, cancellation, or failure.
    pub fn release_share_pending() {
        cache().release_share_pending();
    }

    /// Sends retained cache payloads that the persisted Shelf no longer references to the macOS
    /// Trash, except the paths that predate this session. Returns how many left the cache.
    pub fn retain_cached_paths(paths: &[PathBuf], protected: &[PathBuf]) -> usize {
        cache().retain_only_except(paths, protected, &crate::trash::MacPayloadTrash)
    }

    /// Adopts the payload files a previous session left in the Drop Cache, moving over-bound
    /// payloads the persisted Shelf does not reference to the macOS Trash. `protected` is every
    /// pre-session payload when the session did not load a valid `shelf.json`, so a held session
    /// evicts nothing. Returns how many payloads left the cache.
    pub fn adopt_preexisting_payloads(keep: &[PathBuf], protected: &[PathBuf]) -> usize {
        cache()
            .adopt_preexisting_payloads(keep, protected, &crate::trash::MacPayloadTrash)
            .unwrap_or(0)
    }

    /// Top-level cache payload files that already exist before this session starts.
    ///
    /// `Exports/`, promise staging directories and atomic temp files are not payloads and are
    /// excluded. An unreadable cache root returns `None`, which the caller treats as "unknown,
    /// protect everything" rather than "empty".
    pub fn cache_payload_files() -> Option<Vec<PathBuf>> {
        let root = cache_root();
        let entries = match fs::read_dir(&root) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
            Err(_) => return None,
        };
        let mut files = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            if entry.file_type().is_ok_and(|kind| kind.is_file()) {
                files.push(entry.path());
            }
        }
        Some(files)
    }

    /// Creates (or reuses) a stable, symlink-free hard link with a human file name for a
    /// Shelf entry's outbound drag/copy.
    ///
    /// The link lives under `<Drop Cache>/Exports/<entry id>/` and shares the cached image's
    /// inode, so it adds no bytes. Returns `None` when the source is not a file or the file
    /// system cannot link it; the entry then keeps its content-addressed name.
    pub fn export_shelf_file(id: &str, path: &Path, display_name: &str) -> Option<PathBuf> {
        export_shelf_file_in(&cache_root(), id, path, display_name)
    }

    /// [`export_shelf_file`] with an explicit cache root (used by live QA).
    pub fn export_shelf_file_in(
        cache_root: &Path,
        id: &str,
        path: &Path,
        display_name: &str,
    ) -> Option<PathBuf> {
        if !path.is_file() {
            return None;
        }
        let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
        let file_name = sanitize_file_name(display_name, extension);
        let dir = cache_root.join("Exports").join(id);
        fs::create_dir_all(&dir).ok()?;
        let export = dir.join(file_name);
        if export.is_file() {
            return Some(export);
        }
        fs::hard_link(path, &export).ok()?;
        Some(export)
    }

    /// Removes app-owned export links that no longer back a persisted Shelf entry.
    ///
    /// Paths outside `<Drop Cache>/Exports/` are ignored. The links are hard links, so an
    /// orphan costs a directory entry, never another copy of the image.
    pub fn retain_exported_paths(paths: &[PathBuf]) {
        retain_exported_paths_in(&cache_root(), paths);
    }

    /// [`retain_exported_paths`] with an explicit cache root (used by live QA).
    pub fn retain_exported_paths_in(cache_root: &Path, paths: &[PathBuf]) {
        let root = cache_root.join("Exports");
        let Ok(entries) = fs::read_dir(&root) else {
            return;
        };
        let keep: HashSet<PathBuf> = paths
            .iter()
            .filter(|path| path.starts_with(&root))
            .filter_map(|path| path.parent())
            .map(|parent| fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf()))
            .collect();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let key = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !keep.contains(&key)
                && let Err(err) = fs::remove_dir_all(&path)
            {
                // Keep the orphan for a later retry instead of hiding the failure; the path is
                // personal content, so the log carries its hash only.
                diag::event(Level::Warn, "shelf.export_cleanup_failed")
                    .error(&err)
                    .private("path", path.display().to_string())
                    .emit();
            }
        }
    }

    /// Materializes clipboard image bytes for the Shelf off the main thread.
    ///
    /// Mirrors the drop path: the app-owned cache validates the header, enforces the byte,
    /// dimension and pixel bounds, and writes a content-addressed file so pasting the same
    /// image twice stages one copy. TIFF-only clipboards are converted to PNG on this worker
    /// thread first, so every pasted image is stored, thumbnailed and dragged out as `.png`.
    /// `display_name` is the human title the Shelf shows instead of the cache hash; it is also
    /// the name the Trash shows if the copy is later removed. `sink` receives
    /// [`PlatformEvent::ShelfImagePasted`] or [`PlatformEvent::DropPayloadRejected`] on the
    /// worker thread, exactly like the drop destination's sink. No thread is created until the
    /// user pastes an image.
    pub fn materialize_pasted_image(
        data: Vec<u8>,
        display_name: String,
        sink: Arc<dyn Fn(PlatformEvent) + Send + Sync>,
    ) {
        let fallback_sink = Arc::clone(&sink);
        // One-shot managed worker (#116) with no owner to stop it: forget the handle
        // so dropping it cannot cancel the work; the thread exits after delivering.
        match WorkerHandle::spawn(WorkerConfig::new("glance-paste-image"), move |_token| {
            let result = crate::pasteboard::image_bytes_as_png(data).and_then(|png| {
                cache().materialize_image_content_addressed(
                    &display_name,
                    &png,
                    DropCacheRetention::Retained,
                )
            });
            match result {
                Ok(path) => sink(PlatformEvent::ShelfImagePasted { path, display_name }),
                Err(error) => sink(rejected(DropZone::Shelf, error)),
            }
        }) {
            Ok(handle) => std::mem::forget(handle),
            Err(_) => {
                fallback_sink(rejected(DropZone::Shelf, DropPayloadError::Unsupported));
            }
        }
    }

    /// Terminal share events release the transient drop payloads for that share.
    pub fn on_share_event(event: &PlatformEvent) {
        if matches!(
            event,
            PlatformEvent::ShareCompleted { .. }
                | PlatformEvent::ShareCancelled { .. }
                | PlatformEvent::ShareFailed { .. }
        ) {
            release_share_pending();
        }
    }

    /// Cleans share-only files on quit while keeping Shelf-revealable promises/images.
    pub fn shutdown_drop_cache() {
        let mut cache = cache();
        cache.release_transient();
        cache.release_share_pending();
    }

    struct DropViewIvars {
        sink: EventSink,
        drag_active: Cell<bool>,
        last_active: Cell<bool>,
        last_zone: Cell<Option<DropZone>>,
    }

    define_class!(
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[name = "GlanceOverlayDropView"]
        #[ivars = DropViewIvars]
        struct GlanceOverlayDropView;

        unsafe impl NSObjectProtocol for GlanceOverlayDropView {}

        unsafe impl NSDraggingDestination for GlanceOverlayDropView {
            #[unsafe(method(draggingEntered:))]
            unsafe fn dragging_entered(
                &self,
                sender: &ProtocolObject<dyn NSDraggingInfo>,
            ) -> NSDragOperation {
                guarded("drop.draggingEntered", NSDragOperation::None, || {
                    self.update_drag(sender)
                })
            }

            #[unsafe(method(draggingUpdated:))]
            unsafe fn dragging_updated(
                &self,
                sender: &ProtocolObject<dyn NSDraggingInfo>,
            ) -> NSDragOperation {
                guarded("drop.draggingEntered", NSDragOperation::None, || {
                    self.update_drag(sender)
                })
            }

            #[unsafe(method(draggingExited:))]
            unsafe fn dragging_exited(
                &self,
                _sender: Option<&ProtocolObject<dyn NSDraggingInfo>>,
            ) {
                guarded_void("drop.draggingExited", || self.end_drag());
            }

            #[unsafe(method(prepareForDragOperation:))]
            unsafe fn prepare_for_drag_operation(
                &self,
                sender: &ProtocolObject<dyn NSDraggingInfo>,
            ) -> Bool {
                // Only explicit zones accept a drop; the neutral shell rim is a hint, not a
                // catch-all target.
                guarded("drop.prepareForDragOperation", Bool::NO, || {
                    Bool::new(self.zone_at(sender).is_some())
                })
            }

            #[unsafe(method(performDragOperation:))]
            unsafe fn perform_drag_operation(
                &self,
                sender: &ProtocolObject<dyn NSDraggingInfo>,
            ) -> Bool {
                guarded("drop.performDragOperation", Bool::NO, || {
                let Some(zone) = self.zone_at(sender) else {
                    self.end_drag();
                    return Bool::NO;
                };
                let pasteboard = sender.draggingPasteboard();
                let kind = classify_payload_types(&pasteboard_types(&pasteboard));
                self.ivars().drag_active.set(false);
                self.publish(DropTarget::default());

                let sink = Arc::clone(&self.ivars().sink);
                match kind {
                    DropPayloadKind::FileUrls => {
                        let paths = file_paths(&pasteboard);
                        if paths.is_empty() {
                            sink(rejected(
                                zone,
                                DropPayloadError::Inaccessible,
                            ));
                            return Bool::NO;
                        }
                        sink(PlatformEvent::DropFilesDropped { zone, paths });
                        Bool::YES
                    }
                    DropPayloadKind::FilePromises => {
                        match start_promise_receive(&pasteboard, zone, &sink) {
                            Ok(()) => Bool::YES,
                            Err(error) => {
                                sink(rejected(zone, error));
                                Bool::NO
                            }
                        }
                    }
                    DropPayloadKind::Image(format) => {
                        let data_type = NSString::from_str(match format {
                            ImageFormat::Png => "public.png",
                            ImageFormat::Tiff => "public.tiff",
                        });
                        let Some(data) = pasteboard.dataForType(&data_type) else {
                            sink(rejected(zone, DropPayloadError::Inaccessible));
                            return Bool::NO;
                        };
                        if data.len() > MAX_DROP_PAYLOAD_BYTES {
                            sink(rejected(
                                zone,
                                DropPayloadError::TooLarge {
                                    limit_bytes: MAX_DROP_PAYLOAD_BYTES,
                                },
                            ));
                            return Bool::NO;
                        }
                        start_image_materialization(zone, data.to_vec(), sink);
                        Bool::YES
                    }
                    DropPayloadKind::Unsupported => {
                        sink(rejected(zone, DropPayloadError::Unsupported));
                        Bool::NO
                    }
                }
                })
            }

            #[unsafe(method(draggingEnded:))]
            unsafe fn dragging_ended(
                &self,
                _sender: &ProtocolObject<dyn NSDraggingInfo>,
            ) {
                guarded_void("drop.draggingExited", || self.end_drag());
            }

            #[unsafe(method(wantsPeriodicDraggingUpdates))]
            fn wants_periodic_dragging_updates(&self) -> Bool {
                guarded("drop.wants_periodic_dragging_updates", Bool::NO, || Bool::NO)
            }
        }

        impl GlanceOverlayDropView {
            /// Pointer events pass through while no drag is in flight.
            #[unsafe(method(isFlipped))]
            fn is_flipped(&self) -> bool {
                guarded("drop.is_flipped", true, || true)
            }

            #[unsafe(method(hitTest:))]
            fn hit_test(&self, point: NSPoint) -> *mut NSView {
                guarded("drop.hitTest", std::ptr::null_mut(), || {
                    if !self.ivars().drag_active.get() {
                        return std::ptr::null_mut();
                    }
                    // SAFETY: `super` is this live `NSView` subclass on the main thread; AppKit
                    // treats the returned view as autoreleased, and the hierarchy owns `self`.
                    unsafe { msg_send![super(self), hitTest: point] }
                })
            }
        }
    );

    impl GlanceOverlayDropView {
        fn new(mtm: MainThreadMarker, frame: NSRect, sink: EventSink) -> Retained<Self> {
            let this = mtm.alloc().set_ivars(DropViewIvars {
                sink,
                drag_active: Cell::new(false),
                last_active: Cell::new(false),
                last_zone: Cell::new(None),
            });
            // SAFETY: `NSView`'s designated initializer runs on a freshly allocated subclass
            // whose ivars were initialized through `set_ivars`.
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }

        fn update_drag(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            let pasteboard = sender.draggingPasteboard();
            let types = pasteboard_types(&pasteboard);
            if !accepts_drop_payload(&types) {
                self.end_drag();
                return NSDragOperation::None;
            }

            let target = self.target_at(sender);
            self.ivars().drag_active.set(target.active);
            self.publish(target);
            if target.active {
                NSDragOperation::Copy
            } else {
                NSDragOperation::None
            }
        }

        fn target_at(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> DropTarget {
            let point = sender.draggingLocation();
            let local = self.convertPoint_fromView(point, None);
            let bounds = self.bounds();
            target_at_view_point(
                &expanded_layout(),
                local.x as f32,
                local.y as f32,
                bounds.size.width as f32,
                bounds.size.height as f32,
                true,
            )
        }

        fn zone_at(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> Option<DropZone> {
            let pasteboard = sender.draggingPasteboard();
            if !accepts_drop_payload(&pasteboard_types(&pasteboard)) {
                return None;
            }
            self.target_at(sender).zone
        }

        fn publish(&self, target: DropTarget) {
            let ivars = self.ivars();
            if ivars.last_active.get() == target.active && ivars.last_zone.get() == target.zone {
                return;
            }
            ivars.last_active.set(target.active);
            ivars.last_zone.set(target.zone);
            let sink = Arc::clone(&ivars.sink);
            sink(PlatformEvent::DropSessionChanged {
                active: target.active,
                zone: target.zone,
            });
        }

        fn end_drag(&self) {
            self.ivars().drag_active.set(false);
            self.publish(DropTarget::default());
        }
    }

    fn pasteboard_types(pasteboard: &NSPasteboard) -> Vec<String> {
        pasteboard
            .types()
            .map(|types| types.to_vec().iter().map(|t| t.to_string()).collect())
            .unwrap_or_default()
    }

    fn file_paths(pasteboard: &NSPasteboard) -> Vec<PathBuf> {
        // SAFETY: file-URL reading runs on the main thread against a live drag pasteboard.
        let objects = unsafe {
            pasteboard.readObjectsForClasses_options(&NSArray::from_slice(&[NSURL::class()]), None)
        };
        let Some(objects) = objects else {
            return Vec::new();
        };
        objects
            .to_vec()
            .into_iter()
            .filter_map(|obj| {
                let url = obj.downcast::<NSURL>().ok()?;
                if !url.isFileURL() {
                    return None;
                }
                // SAFETY: the URL is a live file URL retained for this call.
                url.path().map(|path| PathBuf::from(path.to_string()))
            })
            .collect()
    }

    fn promise_receivers(pasteboard: &NSPasteboard) -> Vec<Retained<NSFilePromiseReceiver>> {
        // SAFETY: promise receivers are read on the main thread from the live drag pasteboard.
        let objects = unsafe {
            pasteboard.readObjectsForClasses_options(
                &NSArray::from_slice(&[NSFilePromiseReceiver::class()]),
                None,
            )
        };
        let Some(objects) = objects else {
            return Vec::new();
        };
        objects
            .to_vec()
            .into_iter()
            .filter_map(|obj| obj.downcast::<NSFilePromiseReceiver>().ok())
            .collect()
    }

    struct PromiseBatch {
        zone: DropZone,
        retention: DropCacheRetention,
        pending_dir: PathBuf,
        remaining: usize,
        bytes: usize,
        paths: Vec<PathBuf>,
        failure: Option<String>,
        finished: bool,
    }

    fn start_promise_receive(
        pasteboard: &NSPasteboard,
        zone: DropZone,
        sink: &EventSink,
    ) -> Result<(), DropPayloadError> {
        let receivers = promise_receivers(pasteboard);
        if receivers.is_empty() {
            return Err(DropPayloadError::Unsupported);
        }
        let expected: usize = receivers.iter().map(|r| r.fileNames().len()).sum();
        if expected == 0 {
            return Err(DropPayloadError::Inaccessible);
        }
        if expected > MAX_DROP_PAYLOAD_ITEMS {
            return Err(DropPayloadError::TooManyItems {
                limit: MAX_DROP_PAYLOAD_ITEMS,
            });
        }

        let pending_dir = cache_root().join(format!(
            ".pending-{}-{}",
            std::process::id(),
            PENDING_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&pending_dir)
            .map_err(|err| DropPayloadError::Io(format!("create pending dir: {err}")))?;

        let batch = Arc::new(Mutex::new(PromiseBatch {
            zone,
            retention: retention_for(zone),
            pending_dir: pending_dir.clone(),
            remaining: expected,
            bytes: 0,
            paths: Vec::new(),
            failure: None,
            finished: false,
        }));
        let queue = NSOperationQueue::new();
        let destination =
            NSURL::fileURLWithPath(&NSString::from_str(&pending_dir.to_string_lossy()));
        let options = NSDictionary::new();
        let block = crate::objc_guard::guarded_block2("drop.promise_file_ready", {
            let batch = Arc::clone(&batch);
            let sink = Arc::clone(sink);
            move |url: std::ptr::NonNull<NSURL>, error: *mut NSError| {
                promise_file_ready(&batch, &sink, url, error);
            }
        });

        for receiver in receivers {
            // SAFETY: the receiver, destination, options, queue, and block are live; AppKit
            // retains the reader block and invokes it on `queue` for each promised file.
            unsafe {
                receiver.receivePromisedFilesAtDestination_options_operationQueue_reader(
                    &destination,
                    &options,
                    &queue,
                    &block,
                );
            }
        }
        Ok(())
    }

    fn promise_file_ready(
        batch: &Arc<Mutex<PromiseBatch>>,
        sink: &EventSink,
        url: std::ptr::NonNull<NSURL>,
        error: *mut NSError,
    ) {
        let mut guard = batch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.finished {
            return;
        }
        guard.remaining = guard.remaining.saturating_sub(1);

        if error.is_null() {
            // SAFETY: AppKit passes a valid file URL for the duration of the reader block.
            let path = unsafe { url.as_ref() }
                .path()
                .map(|path| PathBuf::from(path.to_string()));
            match path {
                Some(path) => {
                    let size = fs::metadata(&path)
                        .map(|meta| usize::try_from(meta.len()).unwrap_or(usize::MAX))
                        .unwrap_or(0);
                    if guard.bytes.saturating_add(size) > MAX_DROP_PAYLOAD_TOTAL_BYTES {
                        if guard.failure.is_none() {
                            guard.failure = Some(
                                DropPayloadError::TooLarge {
                                    limit_bytes: MAX_DROP_PAYLOAD_TOTAL_BYTES,
                                }
                                .message(),
                            );
                        }
                        fs::remove_file(&path).ok();
                    } else {
                        match cache().materialize_file(&path, guard.retention) {
                            Ok(materialized) => {
                                guard.bytes = guard.bytes.saturating_add(size);
                                guard.paths.push(materialized);
                            }
                            Err(err) => {
                                if guard.failure.is_none() {
                                    guard.failure = Some(err.message());
                                }
                                fs::remove_file(&path).ok();
                            }
                        }
                    }
                }
                None => {
                    if guard.failure.is_none() {
                        guard.failure = Some(DropPayloadError::Inaccessible.message());
                    }
                }
            }
        } else if guard.failure.is_none() {
            // SAFETY: the error pointer is non-null for the duration of the callback.
            let reason = unsafe { error.as_ref() }
                .map(|err| err.localizedDescription().to_string())
                .filter(|reason| !reason.is_empty())
                .unwrap_or_else(|| DropPayloadError::Inaccessible.message());
            guard.failure = Some(reason);
        }

        if guard.remaining > 0 {
            return;
        }
        guard.finished = true;
        let zone = guard.zone;
        let pending_dir = guard.pending_dir.clone();
        let paths = std::mem::take(&mut guard.paths);
        let failure = guard.failure.take();
        drop(guard);

        fs::remove_dir_all(&pending_dir).ok();
        if failure.is_none() && !paths.is_empty() {
            sink(PlatformEvent::DropFilesDropped { zone, paths });
        } else {
            let mut cache = cache();
            for path in &paths {
                cache.remove(path);
            }
            drop(cache);
            let message = failure.unwrap_or_else(|| DropPayloadError::Inaccessible.message());
            sink(PlatformEvent::DropPayloadRejected { zone, message });
        }
    }

    fn start_image_materialization(zone: DropZone, data: Vec<u8>, sink: EventSink) {
        let fallback_sink = Arc::clone(&sink);
        // One-shot managed worker (#116) with no owner to stop it: forget the handle
        // so dropping it cannot cancel the work; the thread exits after delivering.
        match WorkerHandle::spawn(WorkerConfig::new("glance-drop-image"), move |_token| {
            let result = cache().materialize_image_content_addressed(
                "Pasted Image",
                &data,
                retention_for(zone),
            );
            match result {
                Ok(path) => sink(PlatformEvent::DropFilesDropped {
                    zone,
                    paths: vec![path],
                }),
                Err(error) => sink(rejected(zone, error)),
            }
        }) {
            Ok(handle) => std::mem::forget(handle),
            Err(_) => {
                fallback_sink(rejected(zone, DropPayloadError::Unsupported));
            }
        }
    }

    fn rejected(zone: DropZone, error: DropPayloadError) -> PlatformEvent {
        PlatformEvent::DropPayloadRejected {
            zone,
            message: error.message(),
        }
    }

    /// Installs (or replaces) Glance's transparent drop view on the overlay panel's content
    /// view. Returns `false` when the panel cannot be resolved on this thread.
    pub fn install_overlay_drop_view(window_number: Option<u32>, sink: EventSink) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let app = NSApplication::sharedApplication(mtm);
        let Some(window) = window_number.and_then(|num| app.windowWithWindowNumber(num as isize))
        else {
            return false;
        };
        let Some(content) = window.contentView() else {
            return false;
        };

        // Replacing avoids duplicate destinations when on_created fires again for a panel.
        for view in content.subviews().to_vec() {
            if let Ok(old) = view.clone().downcast::<GlanceOverlayDropView>() {
                old.removeFromSuperview();
            }
        }

        let view = GlanceOverlayDropView::new(mtm, content.bounds(), sink);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let promise_content = NSString::from_str("com.apple.pasteboard.promised-file-content-type");
        let promise_legacy = NSString::from_str("Apple files promise pasteboard type");
        // SAFETY: `NSPasteboardType*` are AppKit string constants valid for the process; the
        // promise strings are live for the registration call and retained by the array.
        let registered = unsafe {
            NSArray::from_slice(&[
                NSPasteboardTypeFileURL,
                NSPasteboardTypeURL,
                NSPasteboardTypePNG,
                NSPasteboardTypeTIFF,
                &promise_content,
                &promise_legacy,
            ])
        };
        view.registerForDraggedTypes(&registered);
        content.addSubview(&view);
        true
    }
}

#[cfg(target_os = "macos")]
pub use imp::install_overlay_drop_view;
#[cfg(target_os = "macos")]
pub use imp::{
    adopt_preexisting_payloads, cache_payload_files, drop_cache_root, export_shelf_file,
    export_shelf_file_in, mark_share_pending, materialize_pasted_image, on_share_event,
    pending_payload_dir_count, release_share_pending, retain_cached_paths, retain_exported_paths,
    retain_exported_paths_in, shutdown_drop_cache,
};

#[cfg(not(target_os = "macos"))]
pub fn materialize_pasted_image(
    _data: Vec<u8>,
    _display_name: String,
    sink: std::sync::Arc<dyn Fn(glance_core::platform::PlatformEvent) + Send + Sync>,
) {
    sink(glance_core::platform::PlatformEvent::DropPayloadRejected {
        zone: glance_core::drop::DropZone::Shelf,
        message: glance_core::drop_payload::DropPayloadError::Unsupported.message(),
    });
}

#[cfg(not(target_os = "macos"))]
pub fn install_overlay_drop_view(
    _window_number: Option<u32>,
    _sink: std::sync::Arc<dyn Fn(glance_core::platform::PlatformEvent) + Send + Sync>,
) -> bool {
    false
}
