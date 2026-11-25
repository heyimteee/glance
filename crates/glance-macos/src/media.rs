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

use glance_core::media::{DecodedArtwork, MediaProvider, MediaTrack, PlaybackState, RepeatMode};
use glance_core::media_adapter::MediaHelperInfo;

/// macOS bundle identifier for Apple Music.
pub const APPLE_MUSIC_BUNDLE_ID: &str = "com.apple.Music";
/// macOS bundle identifier for Spotify.
pub const SPOTIFY_BUNDLE_ID: &str = "com.spotify.client";
/// Distributed notification emitted by Apple Music on playback/metadata changes.
pub const APPLE_MUSIC_NOTIFICATION: &str = "com.apple.Music.playerInfo";
/// Distributed notification emitted by Spotify on playback/metadata changes.
pub const SPOTIFY_NOTIFICATION: &str = "com.spotify.client.PlaybackStateChanged";

/// Updates delivered from the native macOS media adapter across the bridge boundary.
#[derive(Clone, Debug)]
pub enum MediaUpdate {
    /// Fresh track metadata and playback state; `captured_age_secs` indicates how long
    /// ago the snapshot was captured so the UI thread can anchor accurately to `tx.clock()`.
    Playback {
        track: MediaTrack,
        captured_age_secs: f64,
    },
    /// Active player stopped completely or quit.
    Cleared { provider: MediaProvider },
    /// Off-thread bounded (`<= 180×180`, `<= 126 KB`) RGBA artwork + `16×16` OKLCH accent.
    Artwork(DecodedArtwork),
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

    let position_secs = match fields.position_secs {
        Some(pos) if pos.is_finite() && pos > 0.0 => {
            if duration_secs > 0.0 {
                pos.min(duration_secs)
            } else {
                pos
            }
        }
        _ => 0.0,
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
        position_known: true,
        playback_state,
        playback_rate: if playback_state == PlaybackState::Playing {
            1.0
        } else {
            0.0
        },
        shuffle: false,
        repeat: RepeatMode::Off,
        artwork_key: Some(track_id),
    })
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::ptr::{self, NonNull};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use block2::RcBlock;
    use glance_core::media::{
        MediaCommand, MediaProvider, MediaTrack, PlaybackState, RepeatMode,
        decode_and_bound_artwork,
    };
    use objc2::AnyThread;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2_app_kit::NSRunningApplication;
    use objc2_foundation::{
        NSAppleEventDescriptor, NSAppleScript, NSData, NSDictionary,
        NSDistributedNotificationCenter, NSNotification, NSNumber, NSObjectProtocol, NSString,
        NSURL,
    };

    use super::{
        APPLE_MUSIC_BUNDLE_ID, APPLE_MUSIC_NOTIFICATION, MediaUpdate, RawNotificationFields,
        SPOTIFY_BUNDLE_ID, SPOTIFY_NOTIFICATION, parse_notification_fields,
    };
    use crate::media_adapter::{AdapterPaths, HelperTimings, SystemMediaSupervisor};

    type UpdateSink = Arc<dyn Fn(MediaUpdate) + Send + Sync>;

    /// Sanity cap on downloaded artwork before off-thread decode (16 MiB).
    const MAX_ENCODED_ARTWORK_BYTES: usize = 16 * 1024 * 1024;
    /// Delay after mutating transport AppleScript so player state settles before lightweight re-query.
    const POST_COMMAND_SETTLE_DELAY: Duration = Duration::from_millis(80);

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

    struct MediaRemoteHandle {
        lib: *mut c_void,
        send_command: Option<unsafe extern "C" fn(c_int, *const c_void) -> bool>,
        set_elapsed: Option<unsafe extern "C" fn(f64)>,
        set_shuffle: Option<unsafe extern "C" fn(c_int)>,
        set_repeat: Option<unsafe extern "C" fn(c_int)>,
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
                let set_shuffle = resolve_sym(lib, c"MRMediaRemoteSetShuffleMode")
                    .map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(c_int)>(p));
                let set_repeat = resolve_sym(lib, c"MRMediaRemoteSetRepeatMode")
                    .map(|p| std::mem::transmute::<*mut c_void, unsafe extern "C" fn(c_int)>(p));
                Some(Self {
                    lib,
                    send_command,
                    set_elapsed,
                    set_shuffle,
                    set_repeat,
                })
            }
        }

        fn execute(&self, command: MediaCommand) {
            match command {
                MediaCommand::Play => self.call_cmd(0),
                MediaCommand::Pause => self.call_cmd(1),
                MediaCommand::PlayPause => self.call_cmd(2),
                MediaCommand::NextTrack => self.call_cmd(4),
                MediaCommand::PreviousTrack => self.call_cmd(5),
                MediaCommand::Seek { position_secs } => {
                    if let Some(f) = self.set_elapsed {
                        // SAFETY: Resolved `MRMediaRemoteSetElapsedTime(double)` symbol.
                        unsafe { f(position_secs.max(0.0)) };
                    }
                }
                MediaCommand::ToggleShuffle => {
                    if let Some(f) = self.set_shuffle {
                        // SAFETY: Resolved `MRMediaRemoteSetShuffleMode(int)` (`3` = All).
                        unsafe { f(3) };
                    }
                }
                MediaCommand::CycleRepeat => {
                    if let Some(f) = self.set_repeat {
                        // SAFETY: Resolved `MRMediaRemoteSetRepeatMode(int)` (`3` = All).
                        unsafe { f(3) };
                    }
                }
            }
        }

        fn call_cmd(&self, code: c_int) {
            if let Some(f) = self.send_command {
                // SAFETY: Resolved `MRMediaRemoteSendCommand(int, CFDictionaryRef)` symbol;
                // NULL userInfo dictionary is explicitly permitted by MediaRemote.
                let _ = unsafe { f(code, ptr::null()) };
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
        Shutdown,
    }

    struct WorkerHandle {
        tx: mpsc::Sender<WorkerMsg>,
        join: Option<JoinHandle<()>>,
    }

    /// Native zero-subprocess macOS media monitor for Apple Music & Spotify with strictly
    /// opt-in lean `MediaRemote.framework` support.
    pub struct MediaMonitor {
        sink: UpdateSink,
        observers: Vec<DistributedObserver>,
        worker: Arc<Mutex<Option<WorkerHandle>>>,
        media_remote: Arc<Mutex<Option<MediaRemoteHandle>>>,
        system: SystemMediaSupervisor,
    }

    impl MediaMonitor {
        /// Installs native `NSDistributedNotificationCenter` observers for Apple Music and
        /// Spotify without spawning any child processes or eagerly starting background threads.
        pub fn new(universal_media_remote: bool, sink: UpdateSink) -> Self {
            let worker: Arc<Mutex<Option<WorkerHandle>>> = Arc::new(Mutex::new(None));
            let media_remote = Arc::new(Mutex::new(if universal_media_remote {
                MediaRemoteHandle::open()
            } else {
                None
            }));
            let system = SystemMediaSupervisor::new(
                universal_media_remote,
                AdapterPaths::bundled(),
                HelperTimings::default(),
                Arc::clone(&sink),
            );

            let am_obs = register_provider_observer(
                APPLE_MUSIC_NOTIFICATION,
                MediaProvider::AppleMusic,
                Arc::clone(&sink),
                Arc::clone(&worker),
                Arc::clone(&media_remote),
            );
            let sp_obs = register_provider_observer(
                SPOTIFY_NOTIFICATION,
                MediaProvider::Spotify,
                Arc::clone(&sink),
                Arc::clone(&worker),
                Arc::clone(&media_remote),
            );

            Self {
                sink,
                observers: vec![am_obs, sp_obs],
                worker,
                media_remote,
                system,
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
                return;
            }
            enqueue_worker(
                &self.worker,
                &self.sink,
                &self.media_remote,
                WorkerMsg::SendCommand { provider, command },
            );
        }

        /// Cleanly shuts down the lazy background worker thread (if started).
        pub fn shutdown(&mut self) {
            self.system.shutdown();
            let handle = self.worker.lock().ok().and_then(|mut g| g.take());
            if let Some(mut handle) = handle {
                if handle.tx.send(WorkerMsg::Shutdown).is_err() {
                    // Worker already exited.
                }
                if let Some(join) = handle.join.take()
                    && join.join().is_err()
                {
                    // Worker exited abnormally; nothing to propagate on teardown.
                }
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
        worker_slot: &Arc<Mutex<Option<WorkerHandle>>>,
        sink: &UpdateSink,
        media_remote: &Arc<Mutex<Option<MediaRemoteHandle>>>,
        msg: WorkerMsg,
    ) {
        let Ok(mut guard) = worker_slot.lock() else {
            return;
        };
        if guard.is_none() {
            let (tx, rx) = mpsc::channel::<WorkerMsg>();
            let worker_sink = Arc::clone(sink);
            let worker_mr = Arc::clone(media_remote);
            if let Ok(join) = thread::Builder::new()
                .name("glance-media".into())
                .spawn(move || run_media_worker(rx, worker_sink, worker_mr))
            {
                *guard = Some(WorkerHandle {
                    tx,
                    join: Some(join),
                });
            }
        }
        if let Some(worker) = guard.as_ref()
            && worker.tx.send(msg).is_err()
        {
            // Worker already exited during shutdown.
        }
    }

    fn register_provider_observer(
        notif_name: &'static str,
        provider: MediaProvider,
        sink: UpdateSink,
        worker: Arc<Mutex<Option<WorkerHandle>>>,
        media_remote: Arc<Mutex<Option<MediaRemoteHandle>>>,
    ) -> DistributedObserver {
        let center = NSDistributedNotificationCenter::defaultCenter();
        let ns_name = NSString::from_str(notif_name);

        let block = RcBlock::new(move |notification: NonNull<NSNotification>| {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // SAFETY: `NSDistributedNotificationCenter` delivers a valid `NSNotification`
                // pointer for the duration of the observer block invocation.
                let notif = unsafe { notification.as_ref() };
                let fields = notif
                    .userInfo()
                    .map(|dict| extract_user_info_fields(provider, &dict))
                    .unwrap_or_default();

                if let Some(track) = parse_notification_fields(provider, &fields) {
                    sink(MediaUpdate::Playback {
                        track,
                        captured_age_secs: 0.0,
                    });
                    enqueue_worker(
                        &worker,
                        &sink,
                        &media_remote,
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
                    sink(MediaUpdate::Cleared { provider });
                }
            }))
            .is_err()
            {
                // Never unwind across Objective-C FFI boundary.
            }
        });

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
        last_artwork_key: Option<String>,
        last_artwork_fingerprint: Option<u64>,
    }

    fn run_media_worker(
        rx: mpsc::Receiver<WorkerMsg>,
        sink: UpdateSink,
        media_remote: Arc<Mutex<Option<MediaRemoteHandle>>>,
    ) {
        let mut state = WorkerState {
            last_artwork_key: None,
            last_artwork_fingerprint: None,
        };

        while let Ok(msg) = rx.recv() {
            match msg {
                WorkerMsg::RefreshProvider {
                    provider,
                    fetch_artwork,
                } => {
                    autoreleasepool(|_| {
                        refresh_provider(provider, fetch_artwork, &mut state, &sink);
                    });
                }
                WorkerMsg::SendCommand { provider, command } => {
                    autoreleasepool(|_| {
                        execute_transport(provider, command, &media_remote);
                    });
                    if matches!(provider, MediaProvider::AppleMusic | MediaProvider::Spotify) {
                        thread::sleep(POST_COMMAND_SETTLE_DELAY);
                        let fetch_art = matches!(
                            command,
                            MediaCommand::NextTrack | MediaCommand::PreviousTrack
                        );
                        autoreleasepool(|_| {
                            refresh_provider(provider, fetch_art, &mut state, &sink);
                        });
                    }
                }
                WorkerMsg::Shutdown => break,
            }
        }
    }

    fn run_applescript(source: &str) -> Option<Retained<NSAppleEventDescriptor>> {
        let ns_src = NSString::from_str(source);
        let script = NSAppleScript::initWithSource(NSAppleScript::alloc(), &ns_src)?;
        let err_out: *mut *mut AnyObject = ptr::null_mut();
        // SAFETY: `NSAppleScript` executes strictly on the single dedicated `glance-media`
        // background worker thread. Using `msg_send!` returning `Option<Retained<_>>` safely
        // handles `nil` returns on Automation TCC denial or script error (Apple's header omits
        // `_Nullable` on `executeAndReturnError:`, which would otherwise panic in `objc2`).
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
        list.descriptorAtIndex(idx)
            .map(|d| d.doubleValue())
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
    }

    fn desc_i32(list: &NSAppleEventDescriptor, idx: isize) -> i32 {
        list.descriptorAtIndex(idx)
            .map(|d| d.int32Value())
            .unwrap_or(0)
    }

    fn refresh_provider(
        provider: MediaProvider,
        fetch_artwork: bool,
        state: &mut WorkerState,
        sink: &UpdateSink,
    ) {
        let Some(bundle_id) = provider.bundle_id() else {
            return;
        };
        if !is_app_running(bundle_id) {
            return;
        }

        let started = Instant::now();
        match provider {
            MediaProvider::AppleMusic => {
                refresh_apple_music(fetch_artwork, started, state, sink);
            }
            MediaProvider::Spotify => {
                refresh_spotify(fetch_artwork, started, state, sink);
            }
            MediaProvider::MediaRemote => {}
        }
    }

    fn refresh_apple_music(
        fetch_artwork: bool,
        started: Instant,
        state: &mut WorkerState,
        sink: &UpdateSink,
    ) {
        let script = if fetch_artwork {
            r#"tell application "Music"
                if player state is stopped then return {false, "", "", "", 0, 0, false, 1, missing value}
                set isPlaying to (player state is playing)
                set tName to ""
                set tArtist to ""
                set tAlbum to ""
                set tPos to 0
                set tDur to 0
                set tShuf to false
                set tRep to 1
                set tArt to missing value
                try
                    set tName to name of current track
                    set tArtist to artist of current track
                    set tAlbum to album of current track
                    set tPos to player position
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
                return {isPlaying, tName, tArtist, tAlbum, tPos, tDur, tShuf, tRep, tArt}
            end tell"#
        } else {
            r#"tell application "Music"
                if player state is stopped then return {false, "", "", "", 0, 0, false, 1}
                set isPlaying to (player state is playing)
                set tName to ""
                set tArtist to ""
                set tAlbum to ""
                set tPos to 0
                set tDur to 0
                set tShuf to false
                set tRep to 1
                try
                    set tName to name of current track
                    set tArtist to artist of current track
                    set tAlbum to album of current track
                    set tPos to player position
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
                return {isPlaying, tName, tArtist, tAlbum, tPos, tDur, tShuf, tRep}
            end tell"#
        };

        let Some(desc) = run_applescript(script) else {
            return;
        };
        if desc.numberOfItems() < 8 {
            return;
        }

        let is_playing = desc_bool(&desc, 1);
        let title = desc_string(&desc, 2);
        let artist = desc_string(&desc, 3);
        let album = desc_string(&desc, 4);
        let position_secs = desc_f64(&desc, 5).max(0.0);
        let duration_secs = desc_f64(&desc, 6).max(0.0);
        let shuffle = desc_bool(&desc, 7);
        let repeat = match desc_i32(&desc, 8) {
            2 => RepeatMode::One,
            3 => RepeatMode::All,
            _ => RepeatMode::Off,
        };

        if title.is_empty() && artist.is_empty() {
            if !is_playing {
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
            position_known: true,
            playback_rate: if is_playing { 1.0 } else { 0.0 },
            playback_state: if is_playing {
                PlaybackState::Playing
            } else {
                PlaybackState::Paused
            },
            shuffle,
            repeat,
            artwork_key: Some(track_key.clone()),
        };

        sink(MediaUpdate::Playback {
            track,
            captured_age_secs: started.elapsed().as_secs_f64(),
        });

        if fetch_artwork
            && desc.numberOfItems() >= 9
            && state.last_artwork_key.as_deref() != Some(track_key.as_str())
            && let Some(art_desc) = desc.descriptorAtIndex(9)
        {
            let data = art_desc.data();
            let raw_bytes = data.to_vec();
            drop(data);
            if !raw_bytes.is_empty() && raw_bytes.len() <= MAX_ENCODED_ARTWORK_BYTES {
                let decoded = decode_and_bound_artwork(&raw_bytes);
                drop(raw_bytes);
                if let Ok(art) = decoded {
                    state.last_artwork_key = Some(track_key);
                    if state.last_artwork_fingerprint != Some(art.fingerprint) {
                        state.last_artwork_fingerprint = Some(art.fingerprint);
                        sink(MediaUpdate::Artwork(art));
                    }
                }
            }
        }
    }

    fn refresh_spotify(
        fetch_artwork: bool,
        started: Instant,
        state: &mut WorkerState,
        sink: &UpdateSink,
    ) {
        let script = r#"tell application "Spotify"
            if player state is stopped then return {false, "", "", "", 0, 0, false, false, ""}
            set isPlaying to (player state is playing)
            set tName to ""
            set tArtist to ""
            set tAlbum to ""
            set tPos to 0
            set tDur to 0
            set tShuf to false
            set tRep to false
            set tArtUrl to ""
            try
                set tName to name of current track
                set tArtist to artist of current track
                set tAlbum to album of current track
                set tPos to player position
                set tDur to duration of current track
                set tShuf to shuffling
                set tRep to repeating
                set tArtUrl to artwork url of current track
            end try
            return {isPlaying, tName, tArtist, tAlbum, tPos, tDur, tShuf, tRep, tArtUrl}
        end tell"#;

        let Some(desc) = run_applescript(script) else {
            return;
        };
        if desc.numberOfItems() < 9 {
            return;
        }

        let is_playing = desc_bool(&desc, 1);
        let title = desc_string(&desc, 2);
        let artist = desc_string(&desc, 3);
        let album = desc_string(&desc, 4);
        let position_secs = desc_f64(&desc, 5).max(0.0);
        // Spotify AppleScript `duration of current track` is in milliseconds -> divide by 1000!
        let duration_secs = (desc_f64(&desc, 6) / 1000.0).max(0.0);
        let shuffle = desc_bool(&desc, 7);
        let repeat = if desc_bool(&desc, 8) {
            RepeatMode::All
        } else {
            RepeatMode::Off
        };
        let art_url = desc_string(&desc, 9);

        if title.is_empty() && artist.is_empty() {
            if !is_playing {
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
            position_known: true,
            playback_rate: if is_playing { 1.0 } else { 0.0 },
            playback_state: if is_playing {
                PlaybackState::Playing
            } else {
                PlaybackState::Paused
            },
            shuffle,
            repeat,
            artwork_key: art_key,
        };

        sink(MediaUpdate::Playback {
            track,
            captured_age_secs: started.elapsed().as_secs_f64(),
        });

        if fetch_artwork
            && (art_url.starts_with("https://") || art_url.starts_with("http://"))
            && state.last_artwork_key.as_deref() != Some(art_url.as_str())
            && let Some(ns_url) = NSURL::URLWithString(&NSString::from_str(&art_url))
            && let Some(data) = NSData::dataWithContentsOfURL(&ns_url)
        {
            let raw_bytes = data.to_vec();
            drop(data);
            if !raw_bytes.is_empty() && raw_bytes.len() <= MAX_ENCODED_ARTWORK_BYTES {
                let decoded = decode_and_bound_artwork(&raw_bytes);
                drop(raw_bytes);
                if let Ok(art) = decoded {
                    state.last_artwork_key = Some(art_url);
                    if state.last_artwork_fingerprint != Some(art.fingerprint) {
                        state.last_artwork_fingerprint = Some(art.fingerprint);
                        sink(MediaUpdate::Artwork(art));
                    }
                }
            }
        }
    }

    fn execute_transport(
        provider: MediaProvider,
        command: MediaCommand,
        media_remote: &Arc<Mutex<Option<MediaRemoteHandle>>>,
    ) {
        match provider {
            MediaProvider::AppleMusic => {
                if !is_app_running(APPLE_MUSIC_BUNDLE_ID) {
                    return;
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
            }
            MediaProvider::Spotify => {
                if !is_app_running(SPOTIFY_BUNDLE_ID) {
                    return;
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
            }
            MediaProvider::MediaRemote => {
                if let Ok(guard) = media_remote.lock()
                    && let Some(handle) = guard.as_ref()
                {
                    handle.execute(command);
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::{MediaMonitor, is_app_running};
