//! Zero-subprocess native macOS media provider for Apple Music and Spotify,
//! plus the lazy Browser & System Media adapter for browser/system Now Playing.
//!
//! Safety & memory invariants:
//! - Subscribes natively to `NSDistributedNotificationCenter` (`com.apple.Music.playerInfo`
//!   and `com.spotify.client.PlaybackStateChanged`) with zero persistent child processes
//!   and zero polling timers.
//! - Guards EVERY `NSAppleScript` query and transport command with
//!   `NSRunningApplication::runningApplicationsWithBundleIdentifier` so Music and Spotify
//!   are NEVER auto-launched.
//! - Spawns at most ONE lazily-started background worker (`glance-media`) so all
//!   `NSAppleScript` IPC, Spotify cover HTTP fetches, and bounded `<= 180×180` artwork
//!   decoding execute off the UI thread inside `autoreleasepool` scopes, dropping raw
//!   encoded bytes immediately before delivering compact `<= 126 KB` `DecodedArtwork`.
//! - `MediaRemote.framework` transport is loaded when Browser & System Media is enabled
//!   (`AppConfig.universal_media_remote`, on by default), while the adapter helper process
//!   only starts after CoreAudio detects sustained non-system audio output.

use glance_core::media::{DecodedArtwork, MediaIdentity, MediaProvider, MediaTrack, PlaybackState};
use glance_core::media_adapter::MediaHelperInfo;

/// macOS bundle identifier for Apple Music.
pub const APPLE_MUSIC_BUNDLE_ID: &str = "com.apple.Music";
/// macOS bundle identifier for Spotify.
pub const SPOTIFY_BUNDLE_ID: &str = "com.spotify.client";
/// Distributed notification emitted by Apple Music on playback/metadata changes.
pub const APPLE_MUSIC_NOTIFICATION: &str = "com.apple.Music.playerInfo";
/// Distributed notification emitted by Spotify on playback/metadata changes.
pub const SPOTIFY_NOTIFICATION: &str = "com.spotify.client.PlaybackStateChanged";

/// Pure decision for an `NSWorkspaceDidTerminateApplicationNotification`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminatedAppAction {
    ClearProvider(MediaProvider),
    ProbeMediaRemote,
    Ignore,
}

/// Decides what a terminated application means for the current media source.
pub fn terminated_media_action(
    terminated_bundle_id: &str,
    active_provider: Option<MediaProvider>,
    active_source_bundle_id: Option<&str>,
) -> TerminatedAppAction {
    let terminated = terminated_bundle_id.trim();
    if terminated.is_empty() {
        return TerminatedAppAction::Ignore;
    }
    if terminated.eq_ignore_ascii_case(APPLE_MUSIC_BUNDLE_ID) {
        return TerminatedAppAction::ClearProvider(MediaProvider::AppleMusic);
    }
    if terminated.eq_ignore_ascii_case(SPOTIFY_BUNDLE_ID) {
        return TerminatedAppAction::ClearProvider(MediaProvider::Spotify);
    }
    if active_provider != Some(MediaProvider::MediaRemote) {
        return TerminatedAppAction::Ignore;
    }
    match active_source_bundle_id
        .map(str::trim)
        .filter(|bundle| !bundle.is_empty())
    {
        Some(active_bundle) if terminated.eq_ignore_ascii_case(active_bundle) => {
            TerminatedAppAction::ClearProvider(MediaProvider::MediaRemote)
        }
        Some(_) => TerminatedAppAction::Ignore,
        None => TerminatedAppAction::ProbeMediaRemote,
    }
}

/// Updates delivered from the native macOS media adapter across the bridge boundary.
#[derive(Clone, Debug)]
pub enum MediaUpdate {
    /// Fresh track metadata and playback state.
    ///
    /// `measured_age_secs` is the provider measurement age at receipt (MediaRemote's
    /// measurement instant), when one is available. `receipt_latency_secs` is the local
    /// capture-to-receipt latency. The UI thread passes them to the clock separately so the
    /// playing-time and authority rules can be applied; the position is not pre-advanced by
    /// the measured age.
    Playback {
        track: MediaTrack,
        measured_age_secs: Option<f64>,
        receipt_latency_secs: f64,
    },
    /// Active player stopped completely or quit.
    Cleared { provider: MediaProvider },
    /// Off-thread bounded (`<= 180×180`, `<= 126 KB`) RGBA artwork + `16×16` OKLCH accent,
    /// tagged with the identity of the track it was decoded for.
    Artwork {
        owner: MediaIdentity,
        artwork: DecodedArtwork,
    },
    /// Lazy Browser & System Media helper lifecycle/status update for Settings.
    HelperStatus(MediaHelperInfo),
}

/// Extracted raw fields from an `NSDistributedNotificationCenter` `userInfo` dictionary.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RawNotificationFields {
    pub player_state: Option<String>,
    pub name: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub track_id: Option<String>,
    pub duration_raw: Option<f64>,
    pub duration_is_ms: bool,
    pub position_secs: Option<f64>,
}

/// Pure parser turning extracted distributed-notification fields into a [`MediaTrack`].
///
/// Handles Spotify's millisecond `"Duration"` and Apple Music's millisecond `"Total Time"`
/// accurately, returning `None` if neither player state nor track metadata is present.
pub fn parse_notification_fields(
    provider: MediaProvider,
    fields: &RawNotificationFields,
) -> Option<MediaTrack> {
    let playback_state = match fields.player_state.as_deref() {
        Some(s) if s.eq_ignore_ascii_case("playing") => PlaybackState::Playing,
        Some(s) if s.eq_ignore_ascii_case("paused") => PlaybackState::Paused,
        Some(s) if s.eq_ignore_ascii_case("stopped") => PlaybackState::Stopped,
        _ => return None,
    };

    let title = fields.name.clone().unwrap_or_default();
    let artist = fields.artist.clone().unwrap_or_default();
    let album = fields.album.clone().unwrap_or_default();

    if playback_state == PlaybackState::Stopped && title.is_empty() && artist.is_empty() {
        return None;
    }

    let duration_secs = match fields.duration_raw {
        Some(raw) if raw.is_finite() && raw > 0.0 => {
            if fields.duration_is_ms {
                raw / 1000.0
            } else {
                raw
            }
        }
        _ => 0.0,
    };

    let position_known = fields
        .position_secs
        .is_some_and(|position| position.is_finite() && position >= 0.0);
    let position_secs = if position_known {
        let position = fields.position_secs.unwrap_or(0.0).max(0.0);
        if duration_secs > 0.0 {
            position.min(duration_secs)
        } else {
            position
        }
    } else {
        0.0
    };

    let track_id = fields
        .track_id
        .clone()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| format!("{title}|{artist}|{album}"));

    Some(MediaTrack {
        provider,
        source_bundle_id: provider.bundle_id().map(str::to_string),
        source_label: provider.display_name().to_string(),
        track_id: track_id.clone(),
        title,
        artist,
        album,
        duration_secs,
        position_secs,
        position_timestamp_secs: 0.0,
        position_known,
        playback_state,
        playback_rate: if playback_state == PlaybackState::Playing {
            1.0
        } else {
            0.0
        },
        // Distributed notifications carry no shuffle/repeat fields; stay unknown (spec #88
        // US25) until the AppleScript refresh reports the player's real state.
        shuffle: None,
        repeat: None,
        artwork_key: Some(track_id),
    })
}

#[cfg(test)]
mod shuffle_repeat_tests {
    use super::{RawNotificationFields, parse_notification_fields};
    use glance_core::media::MediaProvider;

    // REG-T181-1
    #[test]
    fn notification_tracks_do_not_fabricate_shuffle_or_repeat() {
        let track = parse_notification_fields(
            MediaProvider::Spotify,
            &RawNotificationFields {
                player_state: Some("playing".to_string()),
                name: Some("Song".to_string()),
                ..Default::default()
            },
        )
        .expect("playing notification parses to a track");
        assert_eq!(track.shuffle, None);
        assert_eq!(track.repeat, None);
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::ptr::{self, NonNull};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use glance_core::media::{
        ARTWORK_MAX_ENCODED_BYTES, ArtworkDeliveryDedupe, DecodedArtwork,
        MEDIA_REMOTE_ADVANCE_REPEAT_COMMAND, MEDIA_REMOTE_ADVANCE_SHUFFLE_COMMAND, MediaCommand,
        MediaIdentity, MediaProvider, MediaTrack, PlaybackState, RepeatMode,
        decode_and_bound_artwork, post_command_refresh_required,
    };
    use glance_core::worker::{
        ShutdownToken, WorkerConfig, WorkerHandle, WorkerReceiver, WorkerSender,
    };
    use objc2::AnyThread;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2_app_kit::{
        NSRunningApplication, NSWorkspace, NSWorkspaceApplicationKey,
        NSWorkspaceDidTerminateApplicationNotification,
    };
    use objc2_foundation::{
        NSAppleEventDescriptor, NSAppleScript, NSDictionary, NSDistributedNotificationCenter,
        NSNotification, NSNumber, NSObjectProtocol, NSOperationQueue, NSString,
    };

    use glance_core::media_adapter::artwork_url_is_fetchable;

    use super::{
        APPLE_MUSIC_BUNDLE_ID, APPLE_MUSIC_NOTIFICATION, MediaUpdate, RawNotificationFields,
        SPOTIFY_BUNDLE_ID, SPOTIFY_NOTIFICATION, TerminatedAppAction, parse_notification_fields,
        terminated_media_action,
    };
    use crate::media_adapter::fetch_artwork_url_async;
    use crate::media_adapter::{AdapterPaths, HelperTimings, SystemMediaSupervisor};

    type UpdateSink = Arc<dyn Fn(MediaUpdate) + Send + Sync>;

    /// Delay after mutating transport AppleScript so player state settles before lightweight re-query.
    const POST_COMMAND_SETTLE_DELAY: Duration = Duration::from_millis(80);
    /// Short non-blocking refresh delay after a successful MediaRemote transport command.
    const MEDIA_REMOTE_POST_COMMAND_REFRESH: Duration = Duration::from_millis(350);
    /// Retry an unresolved artwork URL after this long without adding a timer.
    const ARTWORK_URL_RETRY: Duration = Duration::from_secs(30);
    /// Maximum time `MediaMonitor::shutdown` / `Drop` waits for an in-flight AppleScript
    /// refresh or transport call before detaching the `glance-media` worker so quit never hangs.
    const MEDIA_WORKER_SHUTDOWN_GRACE: Duration = Duration::from_millis(25);
    /// Upper bound for each AppleScript Apple Event reply so a hung Music/Spotify app cannot
    /// pin the worker (or a detached worker after shutdown) for macOS's multi-minute default timeout.
    const APPLESCRIPT_TIMEOUT_SECS: u64 = 2;

    const RTLD_LAZY: c_int = 0x1;

    unsafe extern "C" {
        fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
    }

    /// Returns `true` iff at least one running macOS application matches `bundle_id`.
    ///
    /// Used as a strict precondition before any `NSAppleScript` call so Apple Music and
    /// Spotify are NEVER auto-launched by Glance.
    pub fn is_app_running(bundle_id: &str) -> bool {
        autoreleasepool(|_| {
            let ns_id = NSString::from_str(bundle_id);
            !NSRunningApplication::runningApplicationsWithBundleIdentifier(&ns_id).is_empty()
        })
    }

    struct DistributedObserver {
        token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    }

    impl Drop for DistributedObserver {
        fn drop(&mut self) {
            let center = NSDistributedNotificationCenter::defaultCenter();
            // SAFETY: `self.token` was returned by `addObserverForName_object_queue_usingBlock`
            // on `NSDistributedNotificationCenter::defaultCenter()` and has not been removed yet.
            unsafe {
                center.removeObserver(self.token.as_ref());
            }
        }
    }

    #[derive(Default)]
    struct ActiveMediaSource {
        provider: Option<MediaProvider>,
        bundle_id: Option<String>,
    }

    #[derive(Default)]
    struct NativeCoveringState {
        apple_music_playing: bool,
        spotify_playing: bool,
    }

    impl NativeCoveringState {
        fn set_playing(&mut self, provider: MediaProvider, playing: bool) -> bool {
            match provider {
                MediaProvider::AppleMusic => self.apple_music_playing = playing,
                MediaProvider::Spotify => self.spotify_playing = playing,
                MediaProvider::MediaRemote => {}
            }
            self.apple_music_playing || self.spotify_playing
        }
    }

    fn update_native_covering(
        native_covering: &Arc<Mutex<NativeCoveringState>>,
        system: &Arc<SystemMediaSupervisor>,
        provider: MediaProvider,
        playing: bool,
    ) {
        let Ok(mut state) = native_covering.lock() else {
            return;
        };
        let covering = state.set_playing(provider, playing);
        system.set_native_covering(covering);
    }

    /// Keeps the active source in sync on every playback and clear before forwarding.
    fn wrap_media_sink(
        downstream: UpdateSink,
        active_source: Arc<Mutex<ActiveMediaSource>>,
    ) -> UpdateSink {
        Arc::new(move |update: MediaUpdate| {
            if let Ok(mut source) = active_source.lock() {
                match &update {
                    MediaUpdate::Playback { track, .. } => {
                        source.provider = Some(track.provider);
                        source.bundle_id = track
                            .resolved_bundle_id()
                            .map(str::trim)
                            .filter(|bundle| !bundle.is_empty())
                            .map(str::to_string);
                    }
                    MediaUpdate::Cleared { provider } => {
                        if source.provider == Some(*provider) {
                            source.provider = None;
                            source.bundle_id = None;
                        }
                    }
                    MediaUpdate::Artwork { .. } | MediaUpdate::HelperStatus(_) => {}
                }
            }
            downstream(update);
        })
    }

    struct WorkspaceObserver {
        token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    }

    impl Drop for WorkspaceObserver {
        fn drop(&mut self) {
            let center = NSWorkspace::sharedWorkspace().notificationCenter();
            // SAFETY: `self.token` was returned by `addObserverForName_object_queue_usingBlock`
            // on `NSWorkspace::sharedWorkspace().notificationCenter()` and has not been removed
            // yet.
            unsafe {
                center.removeObserver(self.token.as_ref());
            }
        }
    }

    fn register_workspace_observer(
        active_source: Arc<Mutex<ActiveMediaSource>>,
        sink: UpdateSink,
        system: Arc<SystemMediaSupervisor>,
        native_covering: Arc<Mutex<NativeCoveringState>>,
    ) -> WorkspaceObserver {
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let queue = NSOperationQueue::mainQueue();
        let active = Arc::clone(&active_source);
        let block = crate::objc_guard::guarded_notification_block(
            "media.workspace_terminate",
            move |notification: NonNull<NSNotification>| {
                // SAFETY: `NSWorkspace` delivers a valid `NSNotification` pointer for the
                // duration of the observer block invocation.
                let notif = unsafe { notification.as_ref() };
                let Some(dict) = notif.userInfo() else {
                    return;
                };
                // SAFETY: `NSWorkspaceApplicationKey` is a static AppKit `NSString`; the cast
                // only re-types the key for the untyped notification dictionary lookup.
                let key: &AnyObject =
                    unsafe { &*(NSWorkspaceApplicationKey as *const NSString as *const AnyObject) };
                let Some(object) = dict.objectForKey(key) else {
                    return;
                };
                let Ok(app) = object.downcast::<NSRunningApplication>() else {
                    return;
                };
                let Some(bundle) = app.bundleIdentifier() else {
                    return;
                };
                let terminated = bundle.to_string();
                let (active_provider, active_bundle) = active
                    .lock()
                    .ok()
                    .map(|source| (source.provider, source.bundle_id.clone()))
                    .unwrap_or((None, None));
                match terminated_media_action(
                    &terminated,
                    active_provider,
                    active_bundle.as_deref(),
                ) {
                    TerminatedAppAction::ClearProvider(provider) => {
                        if matches!(provider, MediaProvider::AppleMusic | MediaProvider::Spotify) {
                            update_native_covering(&native_covering, &system, provider, false);
                        }
                        if let Ok(mut source) = active.lock()
                            && source.provider == Some(provider)
                        {
                            source.provider = None;
                            source.bundle_id = None;
                        }
                        sink(MediaUpdate::Cleared { provider });
                        if provider == MediaProvider::MediaRemote {
                            system.on_source_app_terminated();
                        }
                    }
                    TerminatedAppAction::ProbeMediaRemote => {
                        system.force_probe_now_playing();
                    }
                    TerminatedAppAction::Ignore => {}
                }
            },
        );
        // SAFETY: `NSWorkspaceDidTerminateApplicationNotification` is a static AppKit
        // notification name constant; `addObserverForName_object_queue_usingBlock` copies the
        // block and returns an opaque observer token removed in `Drop`.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidTerminateApplicationNotification),
                None,
                Some(&queue),
                &block,
            )
        };
        WorkspaceObserver { token }
    }

    struct MediaRemoteHandle {
        lib: *mut c_void,
        send_command: Option<unsafe extern "C" fn(c_int, *const c_void) -> bool>,
        set_elapsed: Option<unsafe extern "C" fn(f64)>,
    }

    // SAFETY: The `MediaRemote.framework` dynamic library handle and resolved C function
    // pointers are process-global immutable addresses once opened via `dlopen`.
    unsafe impl Send for MediaRemoteHandle {}

    impl MediaRemoteHandle {
        fn open() -> Option<Self> {
            const PATH: &CStr =
                c"/System/Library/PrivateFrameworks/MediaRemote.framework/MediaRemote";
            // SAFETY: `PATH` is a valid NUL-terminated C string; `dlopen` returns NULL on error.
            let lib = unsafe { dlopen(PATH.as_ptr(), RTLD_LAZY) };
            if lib.is_null() {
                return None;
            }
            // SAFETY: `lib` is non-null from `dlopen`; each `dlsym` name is a valid C string and
            // transmuted only when non-null to the verified MediaRemote C ABI signature.
            unsafe {
                let send_command = resolve_sym(lib, c"MRMediaRemoteSendCommand").map(|p| {
                    std::mem::transmute::<
                        *mut c_void,
                        unsafe extern "C" fn(c_int, *const c_void) -> bool,
                    >(p)
                });
                let set_elapsed = resolve_sym(lib, c"MRMediaRemoteSetElapsedTime")
                    .map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(f64)>(p));
                Some(Self {
                    lib,
                    send_command,
                    set_elapsed,
                })
            }
        }

        fn execute(&self, command: MediaCommand) -> bool {
            match command {
                MediaCommand::Play => self.call_cmd(0),
                MediaCommand::Pause => self.call_cmd(1),
                MediaCommand::PlayPause => self.call_cmd(2),
                MediaCommand::NextTrack => self.call_cmd(4),
                MediaCommand::PreviousTrack => self.call_cmd(5),
                MediaCommand::Seek { position_secs } => match self.set_elapsed {
                    Some(f) => {
                        // SAFETY: Resolved `MRMediaRemoteSetElapsedTime(double)` symbol.
                        unsafe { f(position_secs.max(0.0)) };
                        true
                    }
                    None => false,
                },
                // Advance commands let the player cycle its own shuffle/repeat modes;
                // never a hardcoded `MRMediaRemoteSet*Mode(3)`. `call_cmd` reports `false`
                // when `MRMediaRemoteSendCommand` could not be resolved.
                MediaCommand::ToggleShuffle => self.call_cmd(MEDIA_REMOTE_ADVANCE_SHUFFLE_COMMAND),
                MediaCommand::CycleRepeat => self.call_cmd(MEDIA_REMOTE_ADVANCE_REPEAT_COMMAND),
            }
        }

        fn call_cmd(&self, code: c_int) -> bool {
            match self.send_command {
                Some(f) => {
                    // SAFETY: Resolved `MRMediaRemoteSendCommand(int, CFDictionaryRef)` symbol;
                    // NULL userInfo dictionary is explicitly permitted by MediaRemote.
                    unsafe { f(code, ptr::null()) }
                }
                None => false,
            }
        }
    }

    impl Drop for MediaRemoteHandle {
        fn drop(&mut self) {
            if !self.lib.is_null() {
                // SAFETY: `self.lib` was opened by `dlopen` in `MediaRemoteHandle::open` and
                // is closed exactly once on drop.
                unsafe {
                    dlclose(self.lib);
                }
                self.lib = ptr::null_mut();
            }
        }
    }

    unsafe fn resolve_sym(lib: *mut c_void, name: &CStr) -> Option<*mut c_void> {
        // SAFETY: Caller guarantees `lib` is a valid `dlopen` handle and `name` is NUL-terminated.
        let sym = unsafe { dlsym(lib, name.as_ptr()) };
        if sym.is_null() { None } else { Some(sym) }
    }

    enum WorkerMsg {
        RefreshProvider {
            provider: MediaProvider,
            fetch_artwork: bool,
        },
        SendCommand {
            provider: MediaProvider,
            command: MediaCommand,
        },
    }

    struct MediaWorker {
        tx: WorkerSender<WorkerMsg>,
        handle: WorkerHandle,
    }

    enum WorkerSlot {
        Idle,
        Running(MediaWorker),
        Stopped,
    }

    impl WorkerSlot {
        fn take_for_shutdown(&mut self) -> Option<MediaWorker> {
            match std::mem::replace(self, Self::Stopped) {
                Self::Running(worker) => Some(worker),
                Self::Idle | Self::Stopped => None,
            }
        }
    }

    /// Native zero-subprocess macOS media monitor for Apple Music & Spotify with strictly
    /// opt-in lean `MediaRemote.framework` support.
    pub struct MediaMonitor {
        sink: UpdateSink,
        observers: Vec<DistributedObserver>,
        _workspace_observer: WorkspaceObserver,
        worker: Arc<Mutex<WorkerSlot>>,
        media_remote: Arc<Mutex<Option<MediaRemoteHandle>>>,
        system: Arc<SystemMediaSupervisor>,
        native_covering: Arc<Mutex<NativeCoveringState>>,
    }

    impl MediaMonitor {
        /// Installs native `NSDistributedNotificationCenter` observers for Apple Music and
        /// Spotify without spawning any child processes or eagerly starting background threads.
        pub fn new(universal_media_remote: bool, sink: UpdateSink) -> Self {
            let worker: Arc<Mutex<WorkerSlot>> = Arc::new(Mutex::new(WorkerSlot::Idle));
            let media_remote = Arc::new(Mutex::new(if universal_media_remote {
                MediaRemoteHandle::open()
            } else {
                None
            }));
            let active_source = Arc::new(Mutex::new(ActiveMediaSource::default()));
            let native_covering = Arc::new(Mutex::new(NativeCoveringState::default()));
            let sink = wrap_media_sink(sink, Arc::clone(&active_source));
            let system = Arc::new(SystemMediaSupervisor::new(
                universal_media_remote,
                AdapterPaths::bundled(),
                HelperTimings::default(),
                Arc::clone(&sink),
            ));

            let am_obs = register_provider_observer(
                APPLE_MUSIC_NOTIFICATION,
                MediaProvider::AppleMusic,
                Arc::clone(&sink),
                Arc::clone(&worker),
                Arc::clone(&media_remote),
                Arc::clone(&system),
                Arc::clone(&native_covering),
            );
            let sp_obs = register_provider_observer(
                SPOTIFY_NOTIFICATION,
                MediaProvider::Spotify,
                Arc::clone(&sink),
                Arc::clone(&worker),
                Arc::clone(&media_remote),
                Arc::clone(&system),
                Arc::clone(&native_covering),
            );
            let workspace_observer = register_workspace_observer(
                active_source,
                Arc::clone(&sink),
                Arc::clone(&system),
                Arc::clone(&native_covering),
            );

            Self {
                sink,
                observers: vec![am_obs, sp_obs],
                _workspace_observer: workspace_observer,
                worker,
                media_remote,
                system,
                native_covering,
            }
        }

        /// Number of active `NSDistributedNotificationCenter` observers held by this monitor.
        pub fn observer_count(&self) -> usize {
            self.observers.len()
        }

        /// Returns `true` iff the opt-in `MediaRemote.framework` dynamic library is currently loaded.
        pub fn is_media_remote_loaded(&self) -> bool {
            self.media_remote.lock().is_ok_and(|guard| guard.is_some())
        }

        /// Dynamically enables or disables opt-in `MediaRemote.framework` support without
        /// spawning any external adapter subprocesses.
        pub fn set_universal_media_remote(&mut self, enabled: bool) {
            if let Ok(mut guard) = self.media_remote.lock() {
                if enabled {
                    if guard.is_none() {
                        *guard = MediaRemoteHandle::open();
                    }
                } else {
                    *guard = None;
                }
            }
            self.system.set_enabled(enabled);
        }

        /// Probes ONLY already-running players (Apple Music / Spotify) off the UI thread.
        ///
        /// If neither player is running, spawns ZERO worker threads and touches ZERO AppleScript.
        pub fn probe_running_players(&self) {
            for provider in [MediaProvider::AppleMusic, MediaProvider::Spotify] {
                if let Some(bundle_id) = provider.bundle_id()
                    && is_app_running(bundle_id)
                {
                    enqueue_worker(
                        &self.worker,
                        &self.sink,
                        &self.media_remote,
                        &self.system,
                        &self.native_covering,
                        WorkerMsg::RefreshProvider {
                            provider,
                            fetch_artwork: true,
                        },
                    );
                }
            }
        }

        /// Notch-open/wake now-playing probe for Browser & System Media. Never spawns the
        /// adapter unconditionally; the supervisor decides based on its enabled/idle state.
        pub fn probe_now_playing(&self) {
            self.system.probe_now_playing();
        }

        /// Dispatches a transport command off the UI thread, strictly guarded so non-running
        /// Apple Music / Spotify apps are never auto-launched.
        pub fn send_command(&self, provider: MediaProvider, command: MediaCommand) {
            if let Some(bundle_id) = provider.bundle_id()
                && !is_app_running(bundle_id)
            {
                if matches!(provider, MediaProvider::AppleMusic | MediaProvider::Spotify) {
                    update_native_covering(&self.native_covering, &self.system, provider, false);
                }
                (self.sink)(MediaUpdate::Cleared { provider });
                return;
            }
            enqueue_worker(
                &self.worker,
                &self.sink,
                &self.media_remote,
                &self.system,
                &self.native_covering,
                WorkerMsg::SendCommand { provider, command },
            );
        }

        /// Shuts down the lazy background worker thread (if started) within a bounded grace
        /// window so quit never blocks on a hung AppleScript or slow media probe.
        pub fn shutdown(&mut self) {
            let worker = self
                .worker
                .lock()
                .ok()
                .and_then(|mut slot| slot.take_for_shutdown());
            if let Some(worker) = worker.as_ref() {
                worker.handle.request_stop();
            }
            self.system.shutdown();
            if let Some(mut worker) = worker {
                let _ = worker.handle.stop(MEDIA_WORKER_SHUTDOWN_GRACE);
            }
        }
    }

    impl Drop for MediaMonitor {
        fn drop(&mut self) {
            self.observers.clear();
            self.shutdown();
            if let Ok(mut guard) = self.media_remote.lock() {
                *guard = None;
            }
        }
    }

    fn enqueue_worker(
        worker_slot: &Arc<Mutex<WorkerSlot>>,
        sink: &UpdateSink,
        media_remote: &Arc<Mutex<Option<MediaRemoteHandle>>>,
        system: &Arc<SystemMediaSupervisor>,
        native_covering: &Arc<Mutex<NativeCoveringState>>,
        msg: WorkerMsg,
    ) {
        let Ok(mut guard) = worker_slot.lock() else {
            return;
        };
        match &*guard {
            WorkerSlot::Stopped => return,
            WorkerSlot::Idle => {
                let worker_sink = Arc::clone(sink);
                let worker_mr = Arc::clone(media_remote);
                let worker_system = Arc::clone(system);
                let worker_native = Arc::clone(native_covering);
                let config = WorkerConfig::new("glance-media")
                    .with_shutdown_grace(MEDIA_WORKER_SHUTDOWN_GRACE);
                if let Ok((tx, handle)) =
                    WorkerHandle::spawn_with_mailbox(config, move |rx, token| {
                        run_media_worker(
                            rx,
                            token,
                            worker_sink,
                            worker_mr,
                            worker_system,
                            worker_native,
                        );
                    })
                {
                    *guard = WorkerSlot::Running(MediaWorker { tx, handle });
                }
            }
            WorkerSlot::Running(_) => {}
        }
        if let WorkerSlot::Running(worker) = &*guard {
            let _ = worker.tx.send(msg);
        }
    }

    fn register_provider_observer(
        notif_name: &'static str,
        provider: MediaProvider,
        sink: UpdateSink,
        worker: Arc<Mutex<WorkerSlot>>,
        media_remote: Arc<Mutex<Option<MediaRemoteHandle>>>,
        system: Arc<SystemMediaSupervisor>,
        native_covering: Arc<Mutex<NativeCoveringState>>,
    ) -> DistributedObserver {
        let center = NSDistributedNotificationCenter::defaultCenter();
        let ns_name = NSString::from_str(notif_name);

        let block = crate::objc_guard::guarded_notification_block(
            "media.distributed_notification",
            move |notification: NonNull<NSNotification>| {
                // SAFETY: `NSDistributedNotificationCenter` delivers a valid `NSNotification`
                // pointer for the duration of the observer block invocation.
                let notif = unsafe { notification.as_ref() };
                let fields = notif
                    .userInfo()
                    .map(|dict| extract_user_info_fields(provider, &dict))
                    .unwrap_or_default();

                if let Some(track) = parse_notification_fields(provider, &fields) {
                    let playing = track.playback_state == PlaybackState::Playing;
                    update_native_covering(&native_covering, &system, provider, playing);
                    sink(MediaUpdate::Playback {
                        track,
                        measured_age_secs: None,
                        receipt_latency_secs: 0.0,
                    });
                    enqueue_worker(
                        &worker,
                        &sink,
                        &media_remote,
                        &system,
                        &native_covering,
                        WorkerMsg::RefreshProvider {
                            provider,
                            fetch_artwork: true,
                        },
                    );
                } else if fields
                    .player_state
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("stopped"))
                {
                    update_native_covering(&native_covering, &system, provider, false);
                    sink(MediaUpdate::Cleared { provider });
                }
            },
        );

        // SAFETY: `ns_name` is a valid `NSString`; `NSDistributedNotificationCenter` copies
        // `block` until `removeObserver` runs in `DistributedObserver::drop`.
        let token = unsafe {
            center.addObserverForName_object_queue_usingBlock(Some(&ns_name), None, None, &block)
        };
        DistributedObserver { token }
    }

    fn extract_user_info_fields(
        provider: MediaProvider,
        dict: &NSDictionary<AnyObject, AnyObject>,
    ) -> RawNotificationFields {
        let get_str = |key: &str| -> Option<String> {
            let k = NSString::from_str(key);
            // SAFETY: Objective-C dictionary lookup with `NSString` key; downcast checks runtime class.
            let obj = unsafe {
                dict.objectForKey(&*(k.as_ref() as *const NSString as *const AnyObject))
            }?;
            if let Some(s) = obj.downcast_ref::<NSString>() {
                Some(s.to_string())
            } else {
                obj.downcast_ref::<NSNumber>()
                    .map(|n| n.stringValue().to_string())
            }
        };

        let get_f64 = |key: &str| -> Option<f64> {
            let k = NSString::from_str(key);
            // SAFETY: Objective-C dictionary lookup with `NSString` key; downcast checks runtime class.
            let obj = unsafe {
                dict.objectForKey(&*(k.as_ref() as *const NSString as *const AnyObject))
            }?;
            obj.downcast_ref::<NSNumber>().map(|n| n.doubleValue())
        };

        let (duration_raw, duration_is_ms, track_id, position_secs) = match provider {
            MediaProvider::Spotify => (
                get_f64("Duration"),
                true, // Spotify distributed notification Duration is ALWAYS in milliseconds!
                get_str("Track ID"),
                get_f64("Playback Position").or_else(|| get_f64("Position")),
            ),
            MediaProvider::AppleMusic | MediaProvider::MediaRemote => {
                if let Some(total_ms) = get_f64("Total Time") {
                    (
                        Some(total_ms),
                        true,
                        get_str("Persistent ID"),
                        get_f64("Player Position"),
                    )
                } else {
                    (
                        get_f64("Duration"),
                        false,
                        get_str("Persistent ID"),
                        get_f64("Player Position"),
                    )
                }
            }
        };

        RawNotificationFields {
            player_state: get_str("Player State"),
            name: get_str("Name"),
            artist: get_str("Artist"),
            album: get_str("Album"),
            track_id,
            duration_raw,
            duration_is_ms,
            position_secs,
        }
    }

    struct WorkerState {
        artwork_dedupe: Arc<Mutex<ArtworkDeliveryDedupe>>,
        last_inline_identity: Option<MediaIdentity>,
        last_art_request: Option<(MediaIdentity, String, Instant)>,
    }

    impl WorkerState {
        fn new() -> Self {
            Self {
                artwork_dedupe: Arc::new(Mutex::new(ArtworkDeliveryDedupe::new())),
                last_inline_identity: None,
                last_art_request: None,
            }
        }

        fn deliver(
            &mut self,
            identity: &MediaIdentity,
            artwork: DecodedArtwork,
            sink: &UpdateSink,
        ) {
            let should_send = self
                .artwork_dedupe
                .lock()
                .is_ok_and(|mut dedupe| dedupe.should_send(identity, artwork.fingerprint));
            if should_send {
                sink(MediaUpdate::Artwork {
                    owner: identity.clone(),
                    artwork,
                });
            }
        }

        fn should_fetch(&mut self, identity: &MediaIdentity, url: &str) -> bool {
            let now = Instant::now();
            if self
                .last_art_request
                .as_ref()
                .is_some_and(|(last_identity, last_url, at)| {
                    last_identity == identity
                        && last_url == url
                        && now.duration_since(*at) < ARTWORK_URL_RETRY
                })
            {
                return false;
            }
            self.last_art_request = Some((identity.clone(), url.to_string(), now));
            true
        }

        /// A real source clear forgets delivered covers and pending URL requests.
        fn reset(&mut self) {
            if let Ok(mut dedupe) = self.artwork_dedupe.lock() {
                dedupe.reset();
            }
            self.last_inline_identity = None;
            self.last_art_request = None;
        }
    }

    fn store_current_identity(
        slot: &Arc<Mutex<Option<MediaIdentity>>>,
        identity: Option<MediaIdentity>,
    ) {
        if let Ok(mut current) = slot.lock() {
            *current = identity;
        }
    }

    fn run_media_worker(
        rx: WorkerReceiver<WorkerMsg>,
        token: ShutdownToken,
        sink: UpdateSink,
        media_remote: Arc<Mutex<Option<MediaRemoteHandle>>>,
        system: Arc<SystemMediaSupervisor>,
        native_covering: Arc<Mutex<NativeCoveringState>>,
    ) {
        let mut state = WorkerState::new();
        let current_identity = Arc::new(Mutex::new(None));

        while let Some(msg) = rx.recv() {
            if token.is_cancelled() {
                break;
            }
            match msg {
                WorkerMsg::RefreshProvider {
                    provider,
                    fetch_artwork,
                } => {
                    autoreleasepool(|_| {
                        refresh_provider(
                            provider,
                            fetch_artwork,
                            &mut state,
                            &sink,
                            &current_identity,
                            &token,
                            &system,
                            &native_covering,
                        );
                    });
                }
                WorkerMsg::SendCommand { provider, command } => {
                    let executed =
                        autoreleasepool(|_| execute_transport(provider, command, &media_remote));
                    if provider == MediaProvider::MediaRemote {
                        if !executed {
                            system.force_probe_now_playing();
                        } else if matches!(
                            command,
                            MediaCommand::Play | MediaCommand::PlayPause | MediaCommand::Pause
                        ) {
                            if token.wait_timeout(MEDIA_REMOTE_POST_COMMAND_REFRESH) {
                                break;
                            }
                            system.force_probe_now_playing();
                        }
                    } else if post_command_refresh_required(provider, command) {
                        if token.wait_timeout(POST_COMMAND_SETTLE_DELAY) {
                            break;
                        }
                        let fetch_art = matches!(
                            command,
                            MediaCommand::NextTrack | MediaCommand::PreviousTrack
                        );
                        autoreleasepool(|_| {
                            refresh_provider(
                                provider,
                                fetch_art,
                                &mut state,
                                &sink,
                                &current_identity,
                                &token,
                                &system,
                                &native_covering,
                            );
                        });
                    }
                }
            }
        }
        store_current_identity(&current_identity, None);
    }

    fn run_applescript(source: &str) -> Option<Retained<NSAppleEventDescriptor>> {
        let bounded =
            format!("with timeout of {APPLESCRIPT_TIMEOUT_SECS} seconds\n{source}\nend timeout");
        let ns_src = NSString::from_str(&bounded);
        let script = NSAppleScript::initWithSource(NSAppleScript::alloc(), &ns_src)?;
        let err_out: *mut *mut AnyObject = ptr::null_mut();
        // SAFETY: `NSAppleScript` executes strictly on the single dedicated `glance-media`
        // background worker thread. Using `msg_send!` returning `Option<Retained<_>>` safely
        // handles `nil` returns on Automation TCC denial, script timeout, or script error
        // (Apple's header omits `_Nullable` on `executeAndReturnError:`, which would otherwise
        // panic in `objc2`).
        unsafe { objc2::msg_send![&script, executeAndReturnError: err_out] }
    }

    fn desc_string(list: &NSAppleEventDescriptor, idx: isize) -> String {
        list.descriptorAtIndex(idx)
            .and_then(|d| d.stringValue())
            .map(|s| s.to_string())
            .unwrap_or_default()
    }

    fn desc_bool(list: &NSAppleEventDescriptor, idx: isize) -> bool {
        list.descriptorAtIndex(idx)
            .is_some_and(|d| d.booleanValue() != 0)
    }

    fn desc_f64(list: &NSAppleEventDescriptor, idx: isize) -> f64 {
        desc_f64_opt(list, idx).unwrap_or(0.0)
    }

    fn desc_f64_opt(list: &NSAppleEventDescriptor, idx: isize) -> Option<f64> {
        list.descriptorAtIndex(idx)
            .map(|d| d.doubleValue())
            .filter(|v| v.is_finite())
    }

    fn desc_i32(list: &NSAppleEventDescriptor, idx: isize) -> i32 {
        list.descriptorAtIndex(idx)
            .map(|d| d.int32Value())
            .unwrap_or(0)
    }

    #[allow(clippy::too_many_arguments)]
    fn refresh_provider(
        provider: MediaProvider,
        fetch_artwork: bool,
        state: &mut WorkerState,
        sink: &UpdateSink,
        current_identity: &Arc<Mutex<Option<MediaIdentity>>>,
        token: &ShutdownToken,
        system: &Arc<SystemMediaSupervisor>,
        native_covering: &Arc<Mutex<NativeCoveringState>>,
    ) {
        let Some(bundle_id) = provider.bundle_id() else {
            return;
        };
        if token.is_cancelled() {
            return;
        }
        if !is_app_running(bundle_id) {
            if matches!(provider, MediaProvider::AppleMusic | MediaProvider::Spotify) {
                update_native_covering(native_covering, system, provider, false);
            }
            return;
        }

        let started = Instant::now();
        match provider {
            MediaProvider::AppleMusic => {
                refresh_apple_music(
                    fetch_artwork,
                    started,
                    state,
                    sink,
                    current_identity,
                    token,
                    system,
                    native_covering,
                );
            }
            MediaProvider::Spotify => {
                refresh_spotify(
                    fetch_artwork,
                    started,
                    state,
                    sink,
                    current_identity,
                    token,
                    system,
                    native_covering,
                );
            }
            MediaProvider::MediaRemote => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn refresh_apple_music(
        fetch_artwork: bool,
        started: Instant,
        state: &mut WorkerState,
        sink: &UpdateSink,
        current_identity: &Arc<Mutex<Option<MediaIdentity>>>,
        token: &ShutdownToken,
        system: &Arc<SystemMediaSupervisor>,
        native_covering: &Arc<Mutex<NativeCoveringState>>,
    ) {
        let script = if fetch_artwork {
            r#"tell application "Music"
                if player state is stopped then return {false, "", "", "", 0, 0, false, 1, false, missing value}
                set isPlaying to (player state is playing)
                set tName to ""
                set tArtist to ""
                set tAlbum to ""
                set tPos to 0
                set tDur to 0
                set tShuf to false
                set tRep to 1
                set tPosKnown to false
                set tArt to missing value
                try
                    set tName to name of current track
                    set tArtist to artist of current track
                    set tAlbum to album of current track
                end try
                try
                    set tPos to player position
                    set tPosKnown to true
                end try
                try
                    set tDur to duration of current track
                end try
                try
                    set tShuf to shuffle enabled
                end try
                try
                    set rMode to song repeat
                    if rMode is one then
                        set tRep to 2
                    else if rMode is all then
                        set tRep to 3
                    else
                        set tRep to 1
                    end if
                end try
                try
                    set tArt to data of artwork 1 of current track
                end try
                return {isPlaying, tName, tArtist, tAlbum, tPos, tDur, tShuf, tRep, tPosKnown, tArt}
            end tell"#
        } else {
            r#"tell application "Music"
                if player state is stopped then return {false, "", "", "", 0, 0, false, 1, false}
                set isPlaying to (player state is playing)
                set tName to ""
                set tArtist to ""
                set tAlbum to ""
                set tPos to 0
                set tDur to 0
                set tShuf to false
                set tRep to 1
                set tPosKnown to false
                try
                    set tName to name of current track
                    set tArtist to artist of current track
                    set tAlbum to album of current track
                end try
                try
                    set tPos to player position
                    set tPosKnown to true
                end try
                try
                    set tDur to duration of current track
                end try
                try
                    set tShuf to shuffle enabled
                end try
                try
                    set rMode to song repeat
                    if rMode is one then
                        set tRep to 2
                    else if rMode is all then
                        set tRep to 3
                    else
                        set tRep to 1
                    end if
                end try
                return {isPlaying, tName, tArtist, tAlbum, tPos, tDur, tShuf, tRep, tPosKnown}
            end tell"#
        };

        let Some(desc) = run_applescript(script) else {
            return;
        };
        if token.is_cancelled() || desc.numberOfItems() < 9 {
            return;
        }

        let is_playing = desc_bool(&desc, 1);
        update_native_covering(
            native_covering,
            system,
            MediaProvider::AppleMusic,
            is_playing,
        );
        let title = desc_string(&desc, 2);
        let artist = desc_string(&desc, 3);
        let album = desc_string(&desc, 4);
        let position = desc_f64_opt(&desc, 5).map(|position| position.max(0.0));
        // `player position` has its own AppleScript `try`: a failed read is unknown, not 0.
        let position_known = desc_bool(&desc, 9) && position.is_some();
        let position_secs = position.unwrap_or(0.0);
        let duration_secs = desc_f64(&desc, 6).max(0.0);
        let shuffle = desc_bool(&desc, 7);
        let repeat = match desc_i32(&desc, 8) {
            2 => RepeatMode::One,
            3 => RepeatMode::All,
            _ => RepeatMode::Off,
        };

        if title.is_empty() && artist.is_empty() {
            if !is_playing {
                state.reset();
                store_current_identity(current_identity, None);
                sink(MediaUpdate::Cleared {
                    provider: MediaProvider::AppleMusic,
                });
            }
            return;
        }

        let track_key = format!("am:{title}|{artist}|{album}");
        let track = MediaTrack {
            provider: MediaProvider::AppleMusic,
            source_bundle_id: Some(APPLE_MUSIC_BUNDLE_ID.to_string()),
            source_label: MediaProvider::AppleMusic.display_name().to_string(),
            track_id: track_key.clone(),
            title,
            artist,
            album,
            duration_secs,
            position_secs,
            position_timestamp_secs: 0.0,
            position_known,
            playback_rate: if is_playing { 1.0 } else { 0.0 },
            playback_state: if is_playing {
                PlaybackState::Playing
            } else {
                PlaybackState::Paused
            },
            shuffle: Some(shuffle),
            repeat: Some(repeat),
            artwork_key: Some(track_key.clone()),
        };

        let identity = MediaIdentity::from_track(&track);
        store_current_identity(current_identity, Some(identity.clone()));
        sink(MediaUpdate::Playback {
            track,
            measured_age_secs: None,
            receipt_latency_secs: started.elapsed().as_secs_f64(),
        });

        if fetch_artwork
            && state.last_inline_identity.as_ref() != Some(&identity)
            && desc.numberOfItems() >= 10
            && let Some(art_desc) = desc.descriptorAtIndex(10)
        {
            let data = art_desc.data();
            let length = data.length();
            if length == 0 || length > ARTWORK_MAX_ENCODED_BYTES {
                return;
            }
            let raw_bytes = data.to_vec();
            drop(data);
            if let Ok(art) = decode_and_bound_artwork(&raw_bytes) {
                state.last_inline_identity = Some(identity.clone());
                state.deliver(&identity, art, sink);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn refresh_spotify(
        fetch_artwork: bool,
        started: Instant,
        state: &mut WorkerState,
        sink: &UpdateSink,
        current_identity: &Arc<Mutex<Option<MediaIdentity>>>,
        token: &ShutdownToken,
        system: &Arc<SystemMediaSupervisor>,
        native_covering: &Arc<Mutex<NativeCoveringState>>,
    ) {
        let script = r#"tell application "Spotify"
            if player state is stopped then return {false, "", "", "", 0, 0, false, false, false, ""}
            set isPlaying to (player state is playing)
            set tName to ""
            set tArtist to ""
            set tAlbum to ""
            set tPos to 0
            set tDur to 0
            set tShuf to false
            set tRep to false
            set tPosKnown to false
            set tArtUrl to ""
            try
                set tName to name of current track
                set tArtist to artist of current track
                set tAlbum to album of current track
            end try
            try
                set tPos to player position
                set tPosKnown to true
            end try
            try
                set tDur to duration of current track
            end try
            try
                set tShuf to shuffling
                set tRep to repeating
                set tArtUrl to artwork url of current track
            end try
            return {isPlaying, tName, tArtist, tAlbum, tPos, tDur, tShuf, tRep, tPosKnown, tArtUrl}
        end tell"#;

        let Some(desc) = run_applescript(script) else {
            return;
        };
        if token.is_cancelled() || desc.numberOfItems() < 10 {
            return;
        }

        let is_playing = desc_bool(&desc, 1);
        update_native_covering(native_covering, system, MediaProvider::Spotify, is_playing);
        let title = desc_string(&desc, 2);
        let artist = desc_string(&desc, 3);
        let album = desc_string(&desc, 4);
        let position = desc_f64_opt(&desc, 5).map(|position| position.max(0.0));
        let position_known = desc_bool(&desc, 9) && position.is_some();
        let position_secs = position.unwrap_or(0.0);
        // Spotify AppleScript `duration of current track` is in milliseconds -> divide by 1000!
        let duration_secs = (desc_f64(&desc, 6) / 1000.0).max(0.0);
        let shuffle = desc_bool(&desc, 7);
        let repeat = if desc_bool(&desc, 8) {
            RepeatMode::All
        } else {
            RepeatMode::Off
        };
        let art_url = desc_string(&desc, 10);

        if title.is_empty() && artist.is_empty() {
            if !is_playing {
                state.reset();
                store_current_identity(current_identity, None);
                sink(MediaUpdate::Cleared {
                    provider: MediaProvider::Spotify,
                });
            }
            return;
        }

        let track_key = format!("sp:{title}|{artist}|{album}");
        let art_key = if art_url.is_empty() {
            None
        } else {
            Some(art_url.clone())
        };
        let track = MediaTrack {
            provider: MediaProvider::Spotify,
            source_bundle_id: Some(SPOTIFY_BUNDLE_ID.to_string()),
            source_label: MediaProvider::Spotify.display_name().to_string(),
            track_id: track_key,
            title,
            artist,
            album,
            duration_secs,
            position_secs,
            position_timestamp_secs: 0.0,
            position_known,
            playback_rate: if is_playing { 1.0 } else { 0.0 },
            playback_state: if is_playing {
                PlaybackState::Playing
            } else {
                PlaybackState::Paused
            },
            shuffle: Some(shuffle),
            repeat: Some(repeat),
            artwork_key: art_key,
        };

        let identity = MediaIdentity::from_track(&track);
        store_current_identity(current_identity, Some(identity.clone()));
        sink(MediaUpdate::Playback {
            track,
            measured_age_secs: None,
            receipt_latency_secs: started.elapsed().as_secs_f64(),
        });

        if fetch_artwork
            && artwork_url_is_fetchable(&art_url)
            && state.should_fetch(&identity, &art_url)
        {
            let dedupe = Arc::clone(&state.artwork_dedupe);
            let current = Arc::clone(current_identity);
            let sink = Arc::clone(sink);
            let art_token = token.clone();
            let expected = identity;
            fetch_artwork_url_async(art_url, move |artwork| {
                if art_token.is_cancelled() {
                    return;
                }
                if !current
                    .lock()
                    .is_ok_and(|current| current.as_ref() == Some(&expected))
                {
                    return;
                }
                let should_send = dedupe
                    .lock()
                    .is_ok_and(|mut dedupe| dedupe.should_send(&expected, artwork.fingerprint));
                if should_send {
                    sink(MediaUpdate::Artwork {
                        owner: expected.clone(),
                        artwork,
                    });
                }
            });
        }
    }

    fn execute_transport(
        provider: MediaProvider,
        command: MediaCommand,
        media_remote: &Arc<Mutex<Option<MediaRemoteHandle>>>,
    ) -> bool {
        match provider {
            MediaProvider::AppleMusic => {
                if !is_app_running(APPLE_MUSIC_BUNDLE_ID) {
                    return false;
                }
                let script = match command {
                    MediaCommand::PlayPause => {
                        String::from(r#"tell application "Music" to playpause"#)
                    }
                    MediaCommand::Play => String::from(r#"tell application "Music" to play"#),
                    MediaCommand::Pause => String::from(r#"tell application "Music" to pause"#),
                    MediaCommand::NextTrack => {
                        String::from(r#"tell application "Music" to next track"#)
                    }
                    MediaCommand::PreviousTrack => {
                        String::from(r#"tell application "Music" to previous track"#)
                    }
                    MediaCommand::Seek { position_secs } => {
                        let clamped = position_secs.max(0.0);
                        format!(
                            r#"tell application "Music" to set player position to {clamped:.3}"#
                        )
                    }
                    MediaCommand::ToggleShuffle => String::from(
                        r#"tell application "Music" to set shuffle enabled to not shuffle enabled"#,
                    ),
                    MediaCommand::CycleRepeat => String::from(
                        r#"tell application "Music"
                            if song repeat is off then
                                set song repeat to all
                            else if song repeat is all then
                                set song repeat to one
                            else
                                set song repeat to off
                            end if
                        end tell"#,
                    ),
                };
                let _ = run_applescript(&script);
                true
            }
            MediaProvider::Spotify => {
                if !is_app_running(SPOTIFY_BUNDLE_ID) {
                    return false;
                }
                let script = match command {
                    MediaCommand::PlayPause => {
                        String::from(r#"tell application "Spotify" to playpause"#)
                    }
                    MediaCommand::Play => String::from(r#"tell application "Spotify" to play"#),
                    MediaCommand::Pause => String::from(r#"tell application "Spotify" to pause"#),
                    MediaCommand::NextTrack => {
                        String::from(r#"tell application "Spotify" to next track"#)
                    }
                    MediaCommand::PreviousTrack => {
                        String::from(r#"tell application "Spotify" to previous track"#)
                    }
                    MediaCommand::Seek { position_secs } => {
                        let clamped = position_secs.max(0.0);
                        format!(
                            r#"tell application "Spotify" to set player position to {clamped:.3}"#
                        )
                    }
                    MediaCommand::ToggleShuffle => String::from(
                        r#"tell application "Spotify" to set shuffling to not shuffling"#,
                    ),
                    MediaCommand::CycleRepeat => String::from(
                        r#"tell application "Spotify" to set repeating to not repeating"#,
                    ),
                };
                let _ = run_applescript(&script);
                true
            }
            MediaProvider::MediaRemote => {
                if let Ok(guard) = media_remote.lock()
                    && let Some(handle) = guard.as_ref()
                {
                    handle.execute(command)
                } else {
                    false
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use std::sync::{Arc, Mutex};

        use glance_core::media::{
            MediaProvider, MediaTrack, PlaybackState, RepeatMode, bound_rgba_and_extract_accent,
        };

        use super::{MediaUpdate, WorkerState};

        fn track(title: &str) -> MediaTrack {
            MediaTrack {
                provider: MediaProvider::Spotify,
                source_bundle_id: None,
                source_label: "Spotify".into(),
                track_id: format!("sp:{title}"),
                title: title.into(),
                artist: "M83".into(),
                album: "Hurry Up".into(),
                duration_secs: 240.0,
                position_secs: 10.0,
                position_timestamp_secs: 0.0,
                position_known: true,
                playback_state: PlaybackState::Playing,
                playback_rate: 1.0,
                shuffle: Some(false),
                repeat: Some(RepeatMode::Off),
                artwork_key: Some(format!("https://example.com/{title}.png")),
            }
        }

        #[test]
        fn native_delivery_sends_same_cover_again_for_a_new_track_and_after_clear() {
            let rgba = [20u8, 90, 160, 255].repeat(16 * 16);
            let artwork = bound_rgba_and_extract_accent(&rgba, 16, 16).expect("bounded cover");
            let fingerprint = artwork.fingerprint;
            let a = glance_core::media::MediaIdentity::from_track(&track("A"));
            let b = glance_core::media::MediaIdentity::from_track(&track("B"));
            let updates = Arc::new(Mutex::new(Vec::new()));
            let sink_updates = Arc::clone(&updates);
            let sink: super::UpdateSink = Arc::new(move |update| {
                sink_updates.lock().expect("test update sink").push(update);
            });
            let mut state = WorkerState::new();

            state.deliver(&a, artwork.clone(), &sink);
            state.deliver(&a, artwork.clone(), &sink);
            state.deliver(&b, artwork.clone(), &sink);
            state.reset();
            state.deliver(&a, artwork, &sink);

            let delivered: Vec<u64> = updates
                .lock()
                .expect("test updates")
                .iter()
                .filter_map(|update| match update {
                    MediaUpdate::Artwork { artwork, .. } => Some(artwork.fingerprint),
                    _ => None,
                })
                .collect();
            assert_eq!(
                delivered,
                vec![fingerprint, fingerprint, fingerprint],
                "same-identity resend suppressed, but new identity and replay after clear sent"
            );
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::{MediaMonitor, is_app_running};

#[cfg(test)]
mod tests {
    use super::{
        MediaProvider, RawNotificationFields, TerminatedAppAction, parse_notification_fields,
        terminated_media_action,
    };

    fn fields(position: Option<f64>) -> RawNotificationFields {
        RawNotificationFields {
            player_state: Some("playing".into()),
            name: Some("Midnight City".into()),
            artist: Some("M83".into()),
            album: Some("Hurry Up".into()),
            track_id: Some("track-1".into()),
            duration_raw: Some(240_000.0),
            duration_is_ms: true,
            position_secs: position,
        }
    }

    // REG-121: see docs/regressions.md
    #[test]
    fn a_notification_without_a_position_is_not_known_and_never_anchors_zero() {
        let track = parse_notification_fields(MediaProvider::AppleMusic, &fields(None))
            .expect("notification with metadata parses");
        assert!(
            !track.position_known,
            "a missing Player Position must not claim a real 0:00 position"
        );
        assert_eq!(track.position_secs, 0.0);

        // The core treats an unknown position as metadata-only and keeps its clock
        // advancing; `receipt_at` must not advance a synthetic zero either.
        let mut track = track;
        track.receipt_at(100.0, 2.0);
        assert_eq!(track.position_secs, 0.0);
        assert_eq!(track.position_timestamp_secs, 100.0);
    }

    // REG-121: see docs/regressions.md
    #[test]
    fn an_explicit_zero_position_is_known() {
        let track = parse_notification_fields(MediaProvider::Spotify, &fields(Some(0.0)))
            .expect("notification with metadata parses");
        assert!(track.position_known);
        assert_eq!(track.position_secs, 0.0);
    }

    // REG-121: see docs/regressions.md
    #[test]
    fn a_negative_or_non_finite_position_is_unknown() {
        for invalid in [Some(-1.0), Some(f64::NAN), Some(f64::INFINITY)] {
            let track = parse_notification_fields(MediaProvider::AppleMusic, &fields(invalid))
                .expect("notification with metadata parses");
            assert!(
                !track.position_known,
                "invalid position {invalid:?} is not known"
            );
            assert_eq!(track.position_secs, 0.0);
        }
    }

    #[test]
    fn apple_music_termination_clears_apple_music() {
        assert_eq!(
            terminated_media_action("com.apple.Music", None, None),
            TerminatedAppAction::ClearProvider(MediaProvider::AppleMusic)
        );
        assert_eq!(
            terminated_media_action(
                "com.apple.Music",
                Some(MediaProvider::MediaRemote),
                Some("net.imput.helium"),
            ),
            TerminatedAppAction::ClearProvider(MediaProvider::AppleMusic)
        );
    }

    #[test]
    fn spotify_termination_clears_spotify() {
        assert_eq!(
            terminated_media_action("com.spotify.client", None, None),
            TerminatedAppAction::ClearProvider(MediaProvider::Spotify)
        );
        assert_eq!(
            terminated_media_action(
                "com.spotify.client",
                Some(MediaProvider::Spotify),
                Some("com.spotify.client"),
            ),
            TerminatedAppAction::ClearProvider(MediaProvider::Spotify)
        );
    }

    #[test]
    fn media_remote_source_termination_matches_the_active_bundle_case_insensitively() {
        for (terminated, active) in [
            ("net.imput.helium", "NET.IMPUT.HELIUM"),
            ("com.google.Chrome", "  com.google.Chrome  "),
            (
                "com.google.Chrome.app.youtube-music-pwa",
                "COM.GOOGLE.CHROME.APP.YOUTUBE-MUSIC-PWA",
            ),
        ] {
            assert_eq!(
                terminated_media_action(terminated, Some(MediaProvider::MediaRemote), Some(active),),
                TerminatedAppAction::ClearProvider(MediaProvider::MediaRemote),
                "terminated={terminated} active={active}"
            );
        }
    }

    #[test]
    fn unrelated_app_termination_while_helium_is_active_is_ignored() {
        assert_eq!(
            terminated_media_action(
                "com.apple.finder",
                Some(MediaProvider::MediaRemote),
                Some("net.imput.helium"),
            ),
            TerminatedAppAction::Ignore
        );
    }

    #[test]
    fn unknown_media_remote_bundle_id_probes_media_remote() {
        assert_eq!(
            terminated_media_action("net.imput.helium", Some(MediaProvider::MediaRemote), None),
            TerminatedAppAction::ProbeMediaRemote
        );
        assert_eq!(
            terminated_media_action(
                "net.imput.helium",
                Some(MediaProvider::MediaRemote),
                Some("   "),
            ),
            TerminatedAppAction::ProbeMediaRemote
        );
    }

    #[test]
    fn empty_terminated_bundle_id_is_ignored() {
        assert_eq!(
            terminated_media_action("", Some(MediaProvider::MediaRemote), None),
            TerminatedAppAction::Ignore
        );
        assert_eq!(
            terminated_media_action("   ", Some(MediaProvider::MediaRemote), None),
            TerminatedAppAction::Ignore
        );
    }
}
