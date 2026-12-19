//! Single macOS observer owner for display geometry, focused display and full-screen state.
//!
//! One [`DisplayWorldMonitor`] subscribes to the three AppKit/Workspace notifications that can
//! change any part of the display world, queries the existing native helpers once per event,
//! diffs through the pure [`glance_core::display::DisplayWorld`], and publishes revisioned
//! snapshots. Snapshots produced before a sink is attached are buffered so startup never drops
//! the current world. Every revision change emits one `display.world` diagnostic event.

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;
    use std::ptr::NonNull;
    use std::rc::Rc;

    use glance_core::diag::{self, Level};
    use glance_core::display::{DisplaySnapshot, DisplayWorld};
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{
        NSApplicationDidChangeScreenParametersNotification, NSWorkspace,
        NSWorkspaceActiveSpaceDidChangeNotification, NSWorkspaceDidActivateApplicationNotification,
    };
    use objc2_foundation::{
        NSNotification, NSNotificationCenter, NSObjectProtocol, NSOperationQueue,
    };

    use crate::display::{active_display_uuid, connected_displays};
    use crate::fullscreen::query_fullscreen_states;

    type SnapshotSink = Rc<dyn Fn(DisplaySnapshot)>;

    struct MonitorState {
        world: DisplayWorld,
        sink: Option<SnapshotSink>,
        pending: Option<DisplaySnapshot>,
    }

    fn emit_revision(snapshot: &DisplaySnapshot) {
        let fullscreen_count = snapshot
            .fullscreen_states
            .iter()
            .filter(|state| state.is_fullscreen)
            .count();
        diag::event(Level::Info, "display.world")
            .field("revision", snapshot.revision)
            .field("displays", snapshot.displays.len())
            .field("fullscreen", fullscreen_count)
            .field(
                "focused",
                snapshot.focused_display_uuid.as_deref().unwrap_or("none"),
            )
            .emit();
    }

    fn refresh(
        shared: &Rc<RefCell<MonitorState>>,
        mtm: MainThreadMarker,
    ) -> Option<(DisplaySnapshot, SnapshotSink)> {
        let mut st = shared.try_borrow_mut().ok()?;
        let displays = connected_displays(mtm);
        let focused = active_display_uuid(mtm);
        let fullscreen = query_fullscreen_states(mtm);
        if !st.world.apply_observation(displays, focused, fullscreen) {
            return None;
        }
        let snapshot = st.world.snapshot();
        emit_revision(&snapshot);
        if let Some(sink) = st.sink.clone() {
            Some((snapshot, sink))
        } else {
            st.pending = Some(snapshot);
            None
        }
    }

    /// Main-thread RAII observer owner for the whole display world.
    pub struct DisplayWorldMonitor {
        state: Rc<RefCell<MonitorState>>,
        space_token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
        app_token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
        screen_token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    }

    impl DisplayWorldMonitor {
        /// Installs the three observers and starts buffering the initial snapshot until a
        /// sink is attached.
        pub fn new(mtm: MainThreadMarker) -> Self {
            let mut world = DisplayWorld::new();
            let changed = world.apply_observation(
                connected_displays(mtm),
                active_display_uuid(mtm),
                query_fullscreen_states(mtm),
            );
            let initial = world.snapshot();
            if changed {
                emit_revision(&initial);
            }
            let state = Rc::new(RefCell::new(MonitorState {
                world,
                sink: None,
                pending: Some(initial),
            }));

            let queue = NSOperationQueue::mainQueue();
            let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();
            let default_center = NSNotificationCenter::defaultCenter();

            let make_block = |shared: Rc<RefCell<MonitorState>>| {
                crate::objc_guard::guarded_notification_block(
                    "display.world.notification",
                    move |_notification: NonNull<NSNotification>| {
                        if let Some(mtm) = MainThreadMarker::new()
                            && let Some((snapshot, sink)) = refresh(&shared, mtm)
                        {
                            sink(snapshot);
                        }
                    },
                )
            };

            let space_block = make_block(Rc::clone(&state));
            let app_block = make_block(Rc::clone(&state));
            let screen_block = make_block(Rc::clone(&state));

            // SAFETY: All three notification names are static AppKit constants; each
            // `addObserverForName_object_queue_usingBlock` call copies its block and returns an
            // opaque observer token removed from its matching center in `Drop`.
            let (space_token, app_token, screen_token) = unsafe {
                let space_tok = workspace_center.addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceActiveSpaceDidChangeNotification),
                    None,
                    Some(&queue),
                    &space_block,
                );
                let app_tok = workspace_center.addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceDidActivateApplicationNotification),
                    None,
                    Some(&queue),
                    &app_block,
                );
                let screen_tok = default_center.addObserverForName_object_queue_usingBlock(
                    Some(NSApplicationDidChangeScreenParametersNotification),
                    None,
                    Some(&queue),
                    &screen_block,
                );
                (space_tok, app_tok, screen_tok)
            };

            Self {
                state,
                space_token,
                app_token,
                screen_token,
            }
        }

        /// Convenience main-thread installer with an attached sink.
        pub fn install(on_snapshot: impl Fn(DisplaySnapshot) + 'static) -> Option<Self> {
            MainThreadMarker::new().map(|mtm| {
                let monitor = Self::new(mtm);
                monitor.attach_sink(on_snapshot);
                monitor
            })
        }

        /// Attaches the snapshot sink and immediately flushes the latest buffered snapshot,
        /// if any.
        pub fn attach_sink(&self, sink: impl Fn(DisplaySnapshot) + 'static) {
            let sink: SnapshotSink = Rc::new(sink);
            let pending = {
                let mut st = self.state.borrow_mut();
                st.sink = Some(Rc::clone(&sink));
                st.pending.take()
            };
            if let Some(snapshot) = pending {
                sink(snapshot);
            }
        }

        /// Latest snapshot of the single display world.
        pub fn snapshot(&self) -> DisplaySnapshot {
            self.state.borrow().world.snapshot()
        }
    }

    impl Drop for DisplayWorldMonitor {
        fn drop(&mut self) {
            let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();
            let default_center = NSNotificationCenter::defaultCenter();
            // SAFETY: Each token was returned by `addObserverForName_object_queue_usingBlock`
            // on the corresponding notification center and has not been removed yet.
            unsafe {
                workspace_center.removeObserver(self.space_token.as_ref());
                workspace_center.removeObserver(self.app_token.as_ref());
                default_center.removeObserver(self.screen_token.as_ref());
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::DisplayWorldMonitor;
