//! Lazy Browser & System Media helper supervisor.
//!
//! The BSD-3 MediaRemoteAdapter is executed by Apple's signed `/usr/bin/perl` only while
//! a media session is worth tracking: sustained non-system output, a now-playing probe
//! when the notch opens/wakes, or a track that is still loaded through its bounded pause
//! grace. The helper is never launched unconditionally at app start, never polled, and is
//! stopped after a bounded grace. Adapter output is parsed line-by-line with strict size
//! bounds; artwork is decoded off-main through the existing bounded artwork pipeline
//! before it reaches the UI.
//!
//! Every spawned adapter (stream or one-shot) gets a parent-death watchdog process. That
//! watchdog re-parents to launchd when Glance exits abruptly and terminates the adapter,
//! so no `/usr/bin/perl` helper survives a crash or SIGTERM.

// REG-129: see docs/regressions.md
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use glance_core::worker::{WorkerConfig, WorkerHandle};

use glance_core::media::{
    ArtworkDeliveryDedupe, DecodedArtwork, MediaIdentity, MediaProvider, PlaybackState,
    SourceHealth,
};
use glance_core::media_adapter::{
    ADAPTER_MAX_LINE_BYTES, AdapterEvent, AdapterNowPlaying, MediaHelperInfo, MediaHelperStatus,
    parse_adapter_line_at,
};
use glance_core::media_session::{
    MediaGraceKind, MediaSession, MediaSessionAction, MediaSessionEvent, MediaSessionPhase,
    MediaSessionPlayback, MediaSource,
};

use crate::audio_activity::AudioActivityMonitor;
use crate::media::MediaUpdate;
use crate::memory::process_metrics_for_pid;

/// Production delay of sustained non-system output before spawning the helper.
pub const HELPER_SUSTAINED_OUTPUT: Duration = Duration::from_millis(500);
/// Production idle grace after audio stops with no loaded track before terminating the helper.
pub const HELPER_IDLE_GRACE: Duration = Duration::from_secs(8);
/// Production grace for a loaded/paused track after audio stops.
pub const HELPER_PAUSE_GRACE: Duration = Duration::from_secs(30);
/// Production refresh cadence for the helper's measured memory while active.
pub const HELPER_MEMORY_REFRESH: Duration = Duration::from_secs(5);
/// Base retry delay after a health check or helper start failure.
pub const HELPER_BACKOFF_BASE: Duration = Duration::from_secs(1);
/// Failed starts before Browser & System Media is marked unavailable on this macOS version.
pub const HELPER_MAX_HEALTH_ATTEMPTS: u32 = 3;
/// Hard timeout for the adapter health check (`test`).
pub const ADAPTER_HEALTH_TIMEOUT: Duration = Duration::from_secs(2);
/// Hard timeout for a one-shot `get`.
pub const ADAPTER_GET_TIMEOUT: Duration = Duration::from_secs(8);
/// Notch-open probe budget: recovery must beat the 1.5 s recognition target.
pub const ADAPTER_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
/// Bounded verification delay after CoreAudio output stops while a session still reports Playing.
pub const HELPER_AUDIO_STOP_VERIFY: Duration = Duration::from_millis(1500);
/// How long a helper started purely from audio may wait for a real now-playing track.
pub const HELPER_CONFIRM_TIMEOUT: Duration = Duration::from_secs(4);
/// Minimum spacing between notch-open probes while the helper is idle.
const PROBE_THROTTLE: Duration = Duration::from_secs(1);
/// Hard cap on adapter error text retained in Settings.
const ADAPTER_ERROR_MAX_CHARS: usize = 180;
/// Resource directory name inside `Glance.app/Contents/Resources`.
pub const ADAPTER_RESOURCE_DIR: &str = "MediaRemoteAdapter";
/// Bounded grace for supervisor teardown (#116): the supervisor may be inside a
/// bounded health check (2 s) or probe (1.5 s) that cannot see `Stop` yet, so
/// quit detaches it after this window instead of joining unconditionally. The
/// parent-death watchdog reaps any adapter process it leaves behind.
const SUPERVISOR_SHUTDOWN_GRACE: Duration = Duration::from_millis(25);
/// Bounded grace for joining the adapter stdout reader after the child is killed
/// (#116): EOF follows the kill immediately, so this only bounds a stuck pipe read.
const READER_SHUTDOWN_GRACE: Duration = Duration::from_millis(50);
/// Bounded grace for a probe drain reader (#116): raised to the health-check
/// horizon because a successful `get` must not lose buffered stdout, while a
/// drain still blocked after the child died is detached instead of joined forever.
const DRAIN_SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// A tiny watchdog that re-parents to launchd when Glance exits and then terminates the
/// adapter. `getppid` avoids relying on signal delivery or waitable zombies.
const PARENT_DEATH_WATCHDOG: &str = r#"my ($parent, $child) = @ARGV;
$SIG{TERM} = sub { exit 0 };
$SIG{INT} = sub { exit 0 };
while (getppid() == $parent) {
    if (!kill 0, $child) { exit 0; }
    select undef, undef, undef, 0.5;
}
kill 'TERM', $child;
select undef, undef, undef, 0.75;
kill 'KILL', $child;
exit 0;
"#;

type UpdateSink = Arc<dyn Fn(MediaUpdate) + Send + Sync>;

/// Resolved locations of the vendored adapter script, framework, and entitlement
/// test client used by the `test` health check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterPaths {
    pub script: PathBuf,
    pub framework: PathBuf,
    pub test_client: PathBuf,
}

impl AdapterPaths {
    pub fn new(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref();
        Self {
            script: root.join("mediaremote-adapter.pl"),
            framework: root.join("MediaRemoteAdapter.framework"),
            test_client: root.join("MediaRemoteAdapterTestClient"),
        }
    }

    /// Finds the adapter in the app bundle, an explicit test override, or the repo vendor
    /// directory when running an unbundled development build.
    pub fn bundled() -> Option<Self> {
        if let Some(dir) = std::env::var_os("GLANCE_MEDIAREMOTE_ADAPTER_DIR") {
            let paths = Self::new(dir);
            if paths.is_complete() {
                return Some(paths);
            }
        }

        #[cfg(target_os = "macos")]
        if let Some(resource_dir) = bundled_resource_dir() {
            let paths = Self::new(resource_dir.join(ADAPTER_RESOURCE_DIR));
            if paths.is_complete() {
                return Some(paths);
            }
        }

        let mut candidates = Vec::new();
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd);
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(parent) = exe.parent()
        {
            candidates.push(parent.to_path_buf());
        }
        for base in candidates {
            for ancestor in base.ancestors().take(8) {
                let paths = Self::new(ancestor.join("vendor").join("mediaremote-adapter"));
                if paths.is_complete() {
                    return Some(paths);
                }
            }
        }
        None
    }

    pub fn is_complete(&self) -> bool {
        self.script.is_file()
            && self.framework.join("MediaRemoteAdapter").exists()
            && self.test_client.is_file()
    }
}

#[cfg(target_os = "macos")]
fn bundled_resource_dir() -> Option<PathBuf> {
    use objc2::rc::autoreleasepool;
    use objc2_foundation::NSBundle;

    autoreleasepool(|_| {
        let bundle = NSBundle::mainBundle();
        let url = bundle.resourceURL()?;
        let path = url.path()?;
        Some(PathBuf::from(path.to_string()))
    })
}

/// Adapter lifecycle timings. Tests use shorter values; production uses the spec defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelperTimings {
    pub sustained_output: Duration,
    /// Stop delay with no loaded track.
    pub idle_grace: Duration,
    /// Keep-alive for a loaded (usually paused) track.
    pub pause_grace: Duration,
    /// How often the active helper's measured memory is refreshed.
    pub memory_refresh: Duration,
    /// Base delay for health/start retries (doubled per attempt).
    pub backoff_base: Duration,
    /// Failed starts before failing closed.
    pub max_health_attempts: u32,
    /// Budget for a notch-open now-playing probe.
    pub probe_timeout: Duration,
    /// An audio-started helper must deliver a real track within this window.
    pub confirm_timeout: Duration,
    /// Bounded verification delay after audio stops while the session reports Playing.
    pub audio_stop_verify: Duration,
}

impl Default for HelperTimings {
    fn default() -> Self {
        Self {
            sustained_output: HELPER_SUSTAINED_OUTPUT,
            idle_grace: HELPER_IDLE_GRACE,
            pause_grace: HELPER_PAUSE_GRACE,
            memory_refresh: HELPER_MEMORY_REFRESH,
            backoff_base: HELPER_BACKOFF_BASE,
            max_health_attempts: HELPER_MAX_HEALTH_ATTEMPTS,
            probe_timeout: ADAPTER_PROBE_TIMEOUT,
            confirm_timeout: HELPER_CONFIRM_TIMEOUT,
            audio_stop_verify: HELPER_AUDIO_STOP_VERIFY,
        }
    }
}

fn log_helper_error(stage: &'static str, kind: &'static str, detail: &str) {
    // Safe structured warning: free-form detail (paths, OS error text) is private/hashed.
    glance_core::diag::event(glance_core::diag::Level::Warn, "media.helper")
        .field("stage", stage)
        .field("kind", kind)
        .private("detail", detail)
        .emit();
}

/// One bounded adapter process result, stamped with its spawn instant.
struct AdapterRun {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    captured_at: Instant,
}

/// One-shot adapter health check (`test`). Runs off-main; callers own the thread.
pub fn health_check(paths: &AdapterPaths) -> Result<(), String> {
    if !paths.is_complete() {
        let reason = "adapter files are missing from the app bundle";
        log_helper_error("health", "missing_files", reason);
        return Err(reason.to_string());
    }
    let mut command = perl_command(paths);
    command.arg(&paths.test_client);
    command.arg("test");
    let output = run_with_timeout(command, ADAPTER_HEALTH_TIMEOUT, "health")?;
    if output.status.success() {
        Ok(())
    } else {
        let reason = command_error("health check", &output.stderr);
        log_helper_error("health", "health_check_failed", &reason);
        Err(reason)
    }
}

/// Reads one bounded Now Playing snapshot (`get`) for live verification.
pub fn probe_now_playing(paths: &AdapterPaths) -> Result<AdapterNowPlaying, String> {
    probe_now_playing_with_timeout(paths, ADAPTER_GET_TIMEOUT)
}

/// Result of one bounded `get` probe: a real snapshot or an authoritative source clear.
#[derive(Debug, PartialEq)]
pub enum ProbeOutcome {
    Snapshot(Box<AdapterNowPlaying>),
    Cleared,
}

/// Reads one bounded Now Playing outcome with an explicit budget, preserving `Cleared`
/// separately from genuine adapter errors.
pub fn probe_now_playing_outcome_with_timeout(
    paths: &AdapterPaths,
    timeout: Duration,
) -> Result<ProbeOutcome, String> {
    if !paths.is_complete() {
        let reason = "adapter files are missing from the app bundle";
        log_helper_error("probe", "missing_files", reason);
        return Err(reason.to_string());
    }
    let mut command = perl_command(paths);
    // Microsecond timestamps make the measurement-to-receipt advance precise; the parser
    // also accepts the plain seconds keys from older adapter output.
    command.arg("get").arg("--micros");
    let output = run_with_timeout(command, timeout, "probe")?;
    if !output.status.success() {
        let reason = command_error("get", &output.stderr);
        log_helper_error("probe", "probe_failed", &reason);
        return Err(reason);
    }
    if output.stdout.len() > ADAPTER_MAX_LINE_BYTES {
        let reason = "adapter get output exceeded the bounded line limit";
        log_helper_error("probe", "oversized_line", reason);
        return Err(reason.to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    // The local spawn instant is the capture anchor: process runtime is playback age,
    // not an unknown amount of unaccounted drift.
    match parse_adapter_line_at(stdout.trim(), output.captured_at) {
        AdapterEvent::Snapshot(snapshot) => Ok(ProbeOutcome::Snapshot(snapshot)),
        AdapterEvent::Cleared => Ok(ProbeOutcome::Cleared),
        AdapterEvent::Ignored => {
            let reason = "adapter returned a malformed now-playing payload";
            log_helper_error("probe", "probe_failed", reason);
            Err(reason.to_string())
        }
    }
}

/// Reads one bounded Now Playing snapshot with an explicit budget.
pub fn probe_now_playing_with_timeout(
    paths: &AdapterPaths,
    timeout: Duration,
) -> Result<AdapterNowPlaying, String> {
    match probe_now_playing_outcome_with_timeout(paths, timeout)? {
        ProbeOutcome::Snapshot(snapshot) => Ok(*snapshot),
        ProbeOutcome::Cleared => Err("adapter reports no active now-playing session".to_string()),
    }
}

fn perl_command(paths: &AdapterPaths) -> Command {
    let mut command = Command::new("/usr/bin/perl");
    command
        .arg(&paths.script)
        .arg(&paths.framework)
        .stdin(Stdio::null());
    command
}

/// Runs a one-shot adapter command with a hard timeout while draining both pipes.
///
/// A `get` payload can carry artwork and easily exceed the OS pipe buffer. Reading only
/// after exit would deadlock the child and turn every artwork-bearing probe into a
/// timeout, so both pipes get bounded drain readers for the lifetime of the process.
fn run_with_timeout(
    mut command: Command,
    timeout: Duration,
    stage: &'static str,
) -> Result<AdapterRun, String> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let captured_at = Instant::now();
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            let reason = format!("failed to launch adapter: {err}");
            log_helper_error(stage, "spawn_failed", &reason);
            return Err(reason);
        }
    };
    let Some(watchdog) = spawn_parent_death_watchdog(child.id()) else {
        drop(child.kill());
        drop(child.wait());
        let reason = "failed to start adapter parent-death watchdog";
        log_helper_error(stage, "watchdog_failed", reason);
        return Err(reason.to_string());
    };
    let mut watchdog = Some(watchdog);
    let Some(stdout) = child.stdout.take() else {
        drop(child.kill());
        drop(child.wait());
        stop_watchdog(&mut watchdog);
        let reason = "adapter process has no stdout pipe";
        log_helper_error(stage, "spawn_failed", reason);
        return Err(reason.to_string());
    };
    let Some(stderr) = child.stderr.take() else {
        drop(child.kill());
        drop(child.wait());
        stop_watchdog(&mut watchdog);
        let reason = "adapter process has no stderr pipe";
        log_helper_error(stage, "spawn_failed", reason);
        return Err(reason.to_string());
    };
    let mut readers = Vec::with_capacity(2);
    for (pipe, cap) in [
        (
            Box::new(stdout) as Box<dyn Read + Send>,
            ADAPTER_MAX_LINE_BYTES,
        ),
        (Box::new(stderr), ADAPTER_ERROR_MAX_CHARS * 4),
    ] {
        match spawn_bounded_drain(pipe, cap) {
            Ok(reader) => readers.push(reader),
            Err(err) => {
                drop(child.kill());
                drop(child.wait());
                stop_watchdog(&mut watchdog);
                join_drains(readers);
                let reason = format!("failed to start adapter output drain: {err}");
                log_helper_error(stage, "spawn_failed", &reason);
                return Err(reason);
            }
        }
    }

    let deadline = captured_at + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                stop_watchdog(&mut watchdog);
                let (stdout, stderr) = join_drains(readers);
                return Ok(AdapterRun {
                    status,
                    stdout,
                    stderr,
                    captured_at,
                });
            }
            Ok(None) if Instant::now() >= deadline => {
                drop(child.kill());
                drop(child.wait());
                stop_watchdog(&mut watchdog);
                join_drains(readers);
                let reason = "adapter timed out";
                log_helper_error(stage, "timeout", reason);
                return Err(reason.to_string());
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(err) => {
                drop(child.kill());
                drop(child.wait());
                stop_watchdog(&mut watchdog);
                join_drains(readers);
                let reason = format!("failed to wait for adapter: {err}");
                log_helper_error(stage, "wait_failed", &reason);
                return Err(reason);
            }
        }
    }
}

/// One managed probe-drain worker (#116). The worker module's bodies return no
/// value, so the drained bytes land in a shared slot the bounded join reads back.
struct BoundedDrain {
    worker: Option<WorkerHandle>,
    result: Arc<Mutex<Option<Vec<u8>>>>,
}

impl BoundedDrain {
    fn join(mut self) -> Vec<u8> {
        if let Some(mut worker) = self.worker.take() {
            let _ = worker.stop(DRAIN_SHUTDOWN_GRACE);
        }
        self.result
            .lock()
            .ok()
            .and_then(|result| result.clone())
            .unwrap_or_default()
    }
}

fn spawn_bounded_drain(mut pipe: Box<dyn Read + Send>, cap: usize) -> io::Result<BoundedDrain> {
    let result: Arc<Mutex<Option<Vec<u8>>>> = Arc::new(Mutex::new(None));
    let result_worker = Arc::clone(&result);
    let worker = WorkerHandle::spawn(
        WorkerConfig::new("glance-media-probe-drain"),
        move |_token| {
            let mut retained = Vec::new();
            let mut buf = [0u8; 8 * 1024];
            loop {
                match pipe.read(&mut buf) {
                    Ok(0) => break,
                    Ok(read) => {
                        let remaining = cap.saturating_sub(retained.len());
                        if remaining > 0 {
                            retained.extend_from_slice(&buf[..read.min(remaining)]);
                        }
                        // Keep draining past the cap so the child never blocks on a full pipe.
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            if let Ok(mut slot) = result_worker.lock() {
                *slot = Some(retained);
            }
        },
    )?;
    Ok(BoundedDrain {
        worker: Some(worker),
        result,
    })
}

fn join_drains(readers: Vec<BoundedDrain>) -> (Vec<u8>, Vec<u8>) {
    let mut outputs = readers.into_iter().map(|reader| reader.join());
    (
        outputs.next().unwrap_or_default(),
        outputs.next().unwrap_or_default(),
    )
}

/// Spawns the parent-death watchdog for one adapter process.
fn spawn_parent_death_watchdog(child_pid: u32) -> Option<Child> {
    use std::os::unix::process::CommandExt as _;

    Command::new("/usr/bin/perl")
        .arg("-e")
        .arg(PARENT_DEATH_WATCHDOG)
        .arg(std::process::id().to_string())
        .arg(child_pid.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Its own group keeps the watchdog alive when only the app's process group is
        // signalled; it then re-parents and cleans up the adapter.
        .process_group(0)
        .spawn()
        .ok()
}

fn stop_watchdog(watchdog: &mut Option<Child>) {
    if let Some(mut watchdog) = watchdog.take() {
        drop(watchdog.kill());
        drop(watchdog.wait());
    }
}

fn command_error(stage: &str, stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    let text = if text.is_empty() {
        "no error output"
    } else {
        text
    };
    let bounded: String = text.chars().take(ADAPTER_ERROR_MAX_CHARS).collect();
    format!("adapter {stage} failed: {bounded}")
}

enum Msg {
    OutputActive(bool),
    Reader(ReaderEvent),
    ProbeNowPlaying,
    ForceProbeNowPlaying,
    NativeSourceCovering(bool),
    SourceAppTerminated,
    Enable,
    Disable,
    Stop,
}

enum ReaderEvent {
    Snapshot(AdapterEvent),
    Failed(String),
    Ended,
}

enum LineRead {
    Line(Vec<u8>),
    Oversized,
    Eof,
}

/// Adapter-side artwork delivery state shared by the supervisor loop and async fetches.
#[derive(Default)]
struct ArtworkState {
    dedupe: ArtworkDeliveryDedupe,
    request: Option<(MediaIdentity, String, Instant)>,
}

/// Retry a failed/slow URL cover after this long without adding a timer.
const ARTWORK_URL_RETRY: Duration = Duration::from_secs(30);

struct Shared {
    paths: Option<AdapterPaths>,
    timings: HelperTimings,
    sink: UpdateSink,
    enabled: AtomicBool,
    stopping: AtomicBool,
    status: Mutex<MediaHelperInfo>,
    tx: Sender<Msg>,
    failed_os: Mutex<Option<String>>,
    last_probe: Mutex<Option<Instant>>,
    artwork: Mutex<ArtworkState>,
    native_covering: AtomicBool,
}

impl Shared {
    fn set_status(&self, info: MediaHelperInfo) {
        let changed = match self.status.lock() {
            Ok(mut status) => {
                if *status == info {
                    false
                } else {
                    *status = info.clone();
                    true
                }
            }
            Err(_) => false,
        };
        if changed {
            (self.sink)(MediaUpdate::HelperStatus(info));
        }
    }

    fn current_status(&self) -> MediaHelperInfo {
        self.status
            .lock()
            .map(|status| status.clone())
            .unwrap_or_default()
    }

    fn clear_failure(&self) {
        if let Ok(mut failed) = self.failed_os.lock() {
            *failed = None;
        }
    }

    fn fail(&self, reason: impl Into<String>) {
        if let Ok(mut failed) = self.failed_os.lock() {
            *failed = Some(current_os_version());
        }
        self.set_status(MediaHelperInfo::unavailable(reason, None));
    }

    fn can_probe_now(&self) -> bool {
        let Ok(mut last) = self.last_probe.lock() else {
            return false;
        };
        let now = Instant::now();
        if last.is_some_and(|last| now.duration_since(last) < PROBE_THROTTLE) {
            return false;
        }
        *last = Some(now);
        true
    }

    fn deliver_artwork(&self, identity: &MediaIdentity, artwork: DecodedArtwork) {
        let should_send = self
            .artwork
            .lock()
            .is_ok_and(|mut state| state.dedupe.should_send(identity, artwork.fingerprint));
        if should_send {
            (self.sink)(MediaUpdate::Artwork {
                owner: identity.clone(),
                artwork,
            });
        }
    }

    fn should_request_artwork(&self, identity: &MediaIdentity, url: &str) -> bool {
        let Ok(mut state) = self.artwork.lock() else {
            return false;
        };
        let now = Instant::now();
        if state
            .request
            .as_ref()
            .is_some_and(|(last_id, last_url, at)| {
                last_id == identity
                    && last_url == url
                    && now.duration_since(*at) < ARTWORK_URL_RETRY
            })
        {
            return false;
        }
        state.request = Some((identity.clone(), url.to_string(), now));
        true
    }

    fn reset_artwork(&self) {
        if let Ok(mut artwork) = self.artwork.lock() {
            *artwork = ArtworkState::default();
        }
    }
}

/// Lazy helper supervisor. Construction never spawns the adapter; the process starts
/// only after sustained non-system audio output is reported by CoreAudio.
pub struct SystemMediaSupervisor {
    shared: Arc<Shared>,
    worker: Mutex<Option<WorkerHandle>>,
    receiver: Mutex<Option<Receiver<Msg>>>,
    audio: Mutex<Option<AudioActivityMonitor>>,
    audio_trigger: bool,
}

impl SystemMediaSupervisor {
    pub fn new(
        enabled: bool,
        paths: Option<AdapterPaths>,
        timings: HelperTimings,
        sink: UpdateSink,
    ) -> Self {
        Self::create(enabled, paths, timings, sink, true)
    }

    /// Deterministic construction for tests and harnesses: the CoreAudio listener is not
    /// installed, so callers must inject transitions with [`Self::on_audio_output`].
    pub fn new_injected(
        enabled: bool,
        paths: Option<AdapterPaths>,
        timings: HelperTimings,
        sink: UpdateSink,
    ) -> Self {
        Self::create(enabled, paths, timings, sink, false)
    }

    fn create(
        enabled: bool,
        paths: Option<AdapterPaths>,
        timings: HelperTimings,
        sink: UpdateSink,
        audio_trigger: bool,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            paths,
            timings,
            sink,
            enabled: AtomicBool::new(enabled),
            stopping: AtomicBool::new(false),
            status: Mutex::new(if enabled {
                MediaHelperInfo::idle()
            } else {
                MediaHelperInfo::disabled()
            }),
            tx,
            failed_os: Mutex::new(None),
            last_probe: Mutex::new(None),
            artwork: Mutex::new(ArtworkState::default()),
            native_covering: AtomicBool::new(false),
        });
        let supervisor = Self {
            shared,
            worker: Mutex::new(None),
            receiver: Mutex::new(Some(rx)),
            audio: Mutex::new(None),
            audio_trigger,
        };
        if enabled {
            supervisor.ensure_thread();
            supervisor.install_audio_monitor();
            if supervisor.shared.paths.is_none() {
                log_helper_error(
                    "supervisor",
                    "missing_files",
                    "adapter not found in the app bundle",
                );
                supervisor
                    .shared
                    .fail("adapter not found in the app bundle");
            }
        }
        supervisor
    }

    /// Spawns the event-driven supervisor thread lazily on first enable; a disabled
    /// install keeps zero helper threads alive.
    fn ensure_thread(&self) {
        if self.worker.lock().is_ok_and(|worker| worker.is_some()) {
            return;
        }
        let receiver = self
            .receiver
            .lock()
            .ok()
            .and_then(|mut receiver| receiver.take());
        let Some(receiver) = receiver else {
            return;
        };
        let shared = Arc::clone(&self.shared);
        // Managed worker (#116) over the pre-created `Shared` channel: producers
        // (audio sink, probes, reader) send through `Shared.tx` before and after
        // this lazy spawn, so the channel stays mpsc while the lifecycle — named
        // thread, panic containment, bounded stop — comes from `WorkerHandle`.
        match WorkerHandle::spawn(
            WorkerConfig::new("glance-media-adapter")
                .with_shutdown_grace(SUPERVISOR_SHUTDOWN_GRACE),
            move |_token| run_supervisor(shared, receiver),
        ) {
            Ok(worker) => {
                if let Ok(mut slot) = self.worker.lock() {
                    *slot = Some(worker);
                }
            }
            Err(_) => {
                log_helper_error(
                    "supervisor",
                    "thread_failed",
                    "failed to start media helper supervisor",
                );
                self.shared.fail("failed to start media helper supervisor");
            }
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.shared.enabled.load(Ordering::Relaxed)
    }

    pub fn status(&self) -> MediaHelperInfo {
        self.shared.current_status()
    }

    /// Starts/stops the event-driven audio watcher without ever starting the helper
    /// unless audio output is actually detected.
    pub fn set_enabled(&self, enabled: bool) {
        if self.shared.enabled.swap(enabled, Ordering::Relaxed) == enabled {
            return;
        }
        if enabled {
            self.shared.clear_failure();
            self.shared.set_status(MediaHelperInfo::idle());
            if self.shared.paths.is_none() {
                log_helper_error(
                    "supervisor",
                    "missing_files",
                    "adapter not found in the app bundle",
                );
                self.shared.fail("adapter not found in the app bundle");
            } else {
                self.ensure_thread();
                self.install_audio_monitor();
                drop(self.shared.tx.send(Msg::Enable));
            }
        } else {
            drop(self.shared.tx.send(Msg::Disable));
            self.shared.reset_artwork();
            if let Ok(mut audio) = self.audio.lock() {
                *audio = None;
            }
            self.shared.set_status(MediaHelperInfo::disabled());
        }
    }

    fn install_audio_monitor(&self) {
        if !self.audio_trigger {
            return;
        }
        if self.audio.lock().is_ok_and(|audio| audio.is_some()) {
            return;
        }
        let shared = Arc::clone(&self.shared);
        let sink = Arc::new(move |active: bool| {
            if shared.enabled.load(Ordering::Relaxed) {
                drop(shared.tx.send(Msg::OutputActive(active)));
            }
        });
        let monitor = AudioActivityMonitor::install(sink);
        match monitor {
            Some(monitor) => {
                if let Ok(mut audio) = self.audio.lock() {
                    *audio = Some(monitor);
                }
            }
            None => {
                log_helper_error(
                    "supervisor",
                    "audio_monitor_failed",
                    "CoreAudio audio-activity listener is unavailable",
                );
                self.shared
                    .fail("CoreAudio audio-activity listener is unavailable")
            }
        }
    }

    /// Test/independent-integration seam: inject a CoreAudio activity transition.
    pub fn on_audio_output(&self, active: bool) {
        if self.shared.enabled.load(Ordering::Relaxed) {
            drop(self.shared.tx.send(Msg::OutputActive(active)));
        }
    }

    /// Notch-open/wake probe: recovers a track even when the audio watcher missed its start.
    pub fn probe_now_playing(&self) {
        if self.shared.enabled.load(Ordering::Relaxed) {
            drop(self.shared.tx.send(Msg::ProbeNowPlaying));
        }
    }

    /// Forced now-playing probe that bypasses the idle throttle.
    pub fn force_probe_now_playing(&self) {
        if self.shared.enabled.load(Ordering::Relaxed) {
            drop(self.shared.tx.send(Msg::ForceProbeNowPlaying));
        }
    }

    /// Marks Apple Music/Spotify as covering playback. While covered, audio triggers and
    /// notch probes cannot start the helper or issue a probe; it clears on native pause/stop.
    pub fn set_native_covering(&self, covering: bool) {
        self.shared
            .native_covering
            .store(covering, Ordering::SeqCst);
        if self.shared.enabled.load(Ordering::Relaxed) {
            drop(self.shared.tx.send(Msg::NativeSourceCovering(covering)));
        }
    }

    /// Clears the active Browser & System Media state immediately after its source
    /// application quits and resets the running session's loaded track.
    pub fn on_source_app_terminated(&self) {
        self.shared.reset_artwork();
        self.shared.sink_ref()(MediaUpdate::Cleared {
            provider: MediaProvider::MediaRemote,
        });
        drop(self.shared.tx.send(Msg::SourceAppTerminated));
    }

    pub fn shutdown(&self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        drop(self.shared.tx.send(Msg::Stop));
        if let Ok(mut audio) = self.audio.lock() {
            *audio = None;
        }
        // Bounded (#116): `Stop` wakes an idle supervisor at once; one stuck in a
        // health check or probe detaches after the grace instead of blocking quit.
        if let Some(mut worker) = self.worker.lock().ok().and_then(|mut worker| worker.take()) {
            let _ = worker.stop(SUPERVISOR_SHUTDOWN_GRACE);
        }
        if let Ok(mut receiver) = self.receiver.lock() {
            *receiver = None;
        }
    }
}

impl Drop for SystemMediaSupervisor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl MediaSource for SystemMediaSupervisor {
    fn provider(&self) -> MediaProvider {
        MediaProvider::MediaRemote
    }

    fn is_native(&self) -> bool {
        false
    }

    fn health(&self) -> SourceHealth {
        if !self.is_enabled() {
            return SourceHealth::Ended;
        }
        match self.status().status {
            MediaHelperStatus::Unavailable => SourceHealth::Ended,
            _ => SourceHealth::Healthy,
        }
    }

    fn probe_or_start(&mut self) -> Result<(), String> {
        if !self.is_enabled() {
            return Err("browser and system media helper is disabled".to_string());
        }
        let status = self.status();
        if status.status == MediaHelperStatus::Unavailable {
            return Err(status
                .detail
                .unwrap_or_else(|| "media helper is unavailable".to_string()));
        }
        self.probe_now_playing();
        Ok(())
    }

    fn stop(&mut self) {
        self.set_enabled(false);
    }
}

/// Unified [`MediaSource`] view of a native provider (Apple Music or Spotify) whose
/// distributed notifications push playback directly.
pub struct NativeMediaSource {
    provider: MediaProvider,
    health: SourceHealth,
}

impl NativeMediaSource {
    pub fn new(provider: MediaProvider) -> Self {
        debug_assert!(matches!(
            provider,
            MediaProvider::AppleMusic | MediaProvider::Spotify
        ));
        Self {
            provider,
            health: SourceHealth::Healthy,
        }
    }

    pub fn set_health(&mut self, health: SourceHealth) {
        self.health = health;
    }
}

impl MediaSource for NativeMediaSource {
    fn provider(&self) -> MediaProvider {
        self.provider
    }

    fn is_native(&self) -> bool {
        true
    }

    fn health(&self) -> SourceHealth {
        self.health
    }

    fn probe_or_start(&mut self) -> Result<(), String> {
        // Native providers are push sources; there is no helper process to start.
        Ok(())
    }

    fn stop(&mut self) {
        self.health = SourceHealth::Ended;
    }
}

enum SustainedOutcome {
    Start { probe: bool },
    Cancelled,
    Stopped,
}

fn run_supervisor(shared: Arc<Shared>, rx: Receiver<Msg>) {
    let mut session = MediaSession::with_max_health_attempts(
        shared.enabled.load(Ordering::Relaxed),
        shared.timings.max_health_attempts,
    );
    if shared.native_covering.load(Ordering::SeqCst) {
        drop(session.handle(MediaSessionEvent::NativeSourceCovering(true)));
    }
    loop {
        if shared.stopping.load(Ordering::Relaxed) {
            return;
        }
        match session.phase() {
            MediaSessionPhase::Stopped { .. } => {
                let msg = match rx.recv() {
                    Ok(msg) => msg,
                    Err(_) => return,
                };
                match msg {
                    Msg::Enable => {
                        session.handle(MediaSessionEvent::Enabled);
                        session.handle(MediaSessionEvent::NativeSourceCovering(
                            shared.native_covering.load(Ordering::SeqCst),
                        ));
                        shared.set_status(idle_status(&shared));
                    }
                    Msg::Disable => {
                        session.handle(MediaSessionEvent::Disabled);
                        shared.set_status(MediaHelperInfo::disabled());
                    }
                    Msg::Stop => {
                        session.handle(MediaSessionEvent::Shutdown);
                        shared.set_status(idle_status(&shared));
                        return;
                    }
                    Msg::OutputActive(_)
                    | Msg::ProbeNowPlaying
                    | Msg::ForceProbeNowPlaying
                    | Msg::NativeSourceCovering(_)
                    | Msg::SourceAppTerminated
                    | Msg::Reader(_) => {}
                }
            }
            MediaSessionPhase::Idle => {
                let msg = match rx.recv() {
                    Ok(msg) => msg,
                    Err(_) => return,
                };
                match msg {
                    Msg::OutputActive(active) => {
                        if !active {
                            session.handle(MediaSessionEvent::AudioOutput { active: false });
                            continue;
                        }
                        session.handle(MediaSessionEvent::AudioOutput { active: true });
                        match wait_for_sustained(&shared, &rx, &mut session) {
                            SustainedOutcome::Start { probe } => {
                                let found = probe && probe_session(&shared, &mut session, false);
                                if found {
                                    begin_helper_session(&shared, &rx, &mut session, true);
                                } else {
                                    let effects = session.handle(MediaSessionEvent::AudioSustained);
                                    if actions_contain(&effects, MediaSessionAction::StartHelper) {
                                        begin_helper_session(&shared, &rx, &mut session, false);
                                    }
                                }
                            }
                            SustainedOutcome::Cancelled | SustainedOutcome::Stopped => {}
                        }
                    }
                    Msg::ProbeNowPlaying => {
                        if probe_session(&shared, &mut session, false) {
                            begin_helper_session(&shared, &rx, &mut session, true);
                        }
                    }
                    Msg::ForceProbeNowPlaying => {
                        if probe_session(&shared, &mut session, true) {
                            begin_helper_session(&shared, &rx, &mut session, true);
                        }
                    }
                    Msg::NativeSourceCovering(covering) => {
                        drop(session.handle(MediaSessionEvent::NativeSourceCovering(covering)));
                    }
                    Msg::SourceAppTerminated => {}
                    Msg::Enable => {
                        session.handle(MediaSessionEvent::Enabled);
                        session.handle(MediaSessionEvent::NativeSourceCovering(
                            shared.native_covering.load(Ordering::SeqCst),
                        ));
                        shared.set_status(idle_status(&shared));
                    }
                    Msg::Disable => {
                        session.handle(MediaSessionEvent::Disabled);
                        shared.set_status(MediaHelperInfo::disabled());
                    }
                    Msg::Stop => {
                        session.handle(MediaSessionEvent::Shutdown);
                        shared.set_status(idle_status(&shared));
                        return;
                    }
                    Msg::Reader(_) => {}
                }
            }
            MediaSessionPhase::Probing => {
                // A probe runs synchronously in `Idle`; this only covers a re-entrant
                // event that left the phase probing. Resolve it as a miss.
                session.handle(MediaSessionEvent::ProbeFinished { found: false });
                shared.set_status(idle_status(&shared));
            }
            MediaSessionPhase::Backoff { attempt } => {
                let delay = backoff_delay(&shared.timings, attempt);
                match rx.recv_timeout(delay) {
                    Err(RecvTimeoutError::Timeout) => {
                        let effects = session.handle(MediaSessionEvent::RetryElapsed);
                        if actions_contain(&effects, MediaSessionAction::StartHelper) {
                            begin_helper_session(&shared, &rx, &mut session, false);
                        }
                    }
                    Ok(Msg::Disable) => {
                        session.handle(MediaSessionEvent::Disabled);
                        shared.set_status(MediaHelperInfo::disabled());
                    }
                    Ok(Msg::Stop) => {
                        session.handle(MediaSessionEvent::Shutdown);
                        shared.set_status(idle_status(&shared));
                        return;
                    }
                    Ok(Msg::Enable) => {
                        session.handle(MediaSessionEvent::Enabled);
                        session.handle(MediaSessionEvent::NativeSourceCovering(
                            shared.native_covering.load(Ordering::SeqCst),
                        ));
                    }
                    Ok(Msg::OutputActive(active)) => {
                        session.handle(MediaSessionEvent::AudioOutput { active });
                    }
                    Ok(Msg::NativeSourceCovering(covering)) => {
                        session.handle(MediaSessionEvent::NativeSourceCovering(covering));
                    }
                    Ok(Msg::ProbeNowPlaying)
                    | Ok(Msg::ForceProbeNowPlaying)
                    | Ok(Msg::SourceAppTerminated)
                    | Ok(Msg::Reader(_)) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
            MediaSessionPhase::Active { .. } | MediaSessionPhase::Grace { .. } => {
                // Defensive: an active phase means a helper should exist. If a previous
                // loop returned without moving the session (e.g. an interrupted start),
                // start one now rather than spinning on an empty phase.
                begin_helper_session(&shared, &rx, &mut session, false);
            }
        }
    }
}

fn wait_for_sustained(
    shared: &Arc<Shared>,
    rx: &Receiver<Msg>,
    session: &mut MediaSession,
) -> SustainedOutcome {
    let deadline = Instant::now() + shared.timings.sustained_output;
    let mut probe = false;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return SustainedOutcome::Start { probe };
        }
        match rx.recv_timeout(remaining) {
            Ok(Msg::OutputActive(active)) => {
                let effects = session.handle(MediaSessionEvent::AudioOutput { active });
                if !active {
                    drop(effects);
                    return SustainedOutcome::Cancelled;
                }
            }
            Ok(Msg::ProbeNowPlaying) | Ok(Msg::ForceProbeNowPlaying) => probe = true,
            Ok(Msg::NativeSourceCovering(covering)) => {
                drop(session.handle(MediaSessionEvent::NativeSourceCovering(covering)));
            }
            Ok(Msg::SourceAppTerminated) => {}
            Ok(Msg::Disable) => {
                session.handle(MediaSessionEvent::Disabled);
                shared.set_status(MediaHelperInfo::disabled());
                return SustainedOutcome::Stopped;
            }
            Ok(Msg::Stop) => {
                session.handle(MediaSessionEvent::Shutdown);
                shared.set_status(idle_status(shared));
                return SustainedOutcome::Stopped;
            }
            Ok(Msg::Enable) => {
                session.handle(MediaSessionEvent::Enabled);
                session.handle(MediaSessionEvent::NativeSourceCovering(
                    shared.native_covering.load(Ordering::SeqCst),
                ));
            }
            Ok(Msg::Reader(_)) => {}
            Err(RecvTimeoutError::Timeout) => return SustainedOutcome::Start { probe },
            Err(RecvTimeoutError::Disconnected) => return SustainedOutcome::Stopped,
        }
    }
}

/// Runs one notch-open now-playing probe. Returns `true` when it found a track and the
/// session moved to an active phase ready for the stream helper.
fn probe_session(shared: &Arc<Shared>, session: &mut MediaSession, force: bool) -> bool {
    if !matches!(session.phase(), MediaSessionPhase::Idle) {
        return false;
    }
    let event = if force {
        MediaSessionEvent::ForceProbe
    } else {
        MediaSessionEvent::NotchProbe
    };
    let effects = session.handle(event);
    if !actions_contain(&effects, MediaSessionAction::ProbeNowPlaying) {
        return false;
    }
    let Some(paths) = shared.paths.clone() else {
        log_helper_error(
            "probe",
            "missing_files",
            "adapter not found in the app bundle",
        );
        session.handle(MediaSessionEvent::ProbeFinished { found: false });
        shared.set_status(shared.current_status());
        return false;
    };
    shared.set_status(MediaHelperInfo::probing());
    match probe_now_playing_outcome_with_timeout(&paths, shared.timings.probe_timeout) {
        Ok(ProbeOutcome::Snapshot(snapshot)) => {
            let snapshot = *snapshot;
            let playing = snapshot.track.playback_state == PlaybackState::Playing;
            let effects = session.handle(MediaSessionEvent::ProbeFinished { found: true });
            if !actions_contain(&effects, MediaSessionAction::StartHelper) {
                // Native coverage began while the probe was in flight: do not deliver
                // browser metadata or start the helper underneath it.
                shared.set_status(idle_status(shared));
                return false;
            }
            deliver_snapshot(shared, snapshot);
            session.handle(MediaSessionEvent::Snapshot { playing });
            if !playing && !session.audio_active() {
                // A paused probe result gets the bounded pause grace immediately. A playing
                // one stays live without a grace; CoreAudio/stream pause events end it.
                let _ = session.handle(MediaSessionEvent::AudioOutput { active: false });
            }
            true
        }
        Ok(ProbeOutcome::Cleared) => {
            shared.reset_artwork();
            shared.sink_ref()(MediaUpdate::Cleared {
                provider: MediaProvider::MediaRemote,
            });
            session.handle(MediaSessionEvent::ProbeFinished { found: false });
            shared.set_status(idle_status(shared));
            false
        }
        Err(_reason) => {
            session.handle(MediaSessionEvent::ProbeFinished { found: false });
            shared.set_status(idle_status(shared));
            false
        }
    }
}

/// One bounded now-playing refresh while the stream helper is already active.
///
/// The same supervisor message that recovers a missed track while idle must also refresh
/// an already-streaming session; otherwise opening the notch on browser media shows the
/// last streamed position. Failures are silent: the stream is still authoritative.
fn refresh_active_now_playing(
    shared: &Arc<Shared>,
    session: &mut MediaSession,
    grace_deadline: &mut Option<Instant>,
    stop_for_grace: &mut bool,
    had_snapshot: &mut bool,
    force: bool,
) {
    if !force && !shared.can_probe_now() {
        return;
    }
    let Some(paths) = shared.paths.clone() else {
        log_helper_error(
            "probe",
            "missing_files",
            "adapter not found in the app bundle",
        );
        return;
    };
    match probe_now_playing_outcome_with_timeout(&paths, shared.timings.probe_timeout) {
        Ok(ProbeOutcome::Snapshot(snapshot)) => {
            let snapshot = *snapshot;
            let playing = snapshot.track.playback_state == PlaybackState::Playing;
            deliver_snapshot(shared, snapshot);
            *had_snapshot = true;
            let effects = session.handle(MediaSessionEvent::Snapshot { playing });
            apply_session_effects(&effects, &shared.timings, grace_deadline, stop_for_grace);
        }
        Ok(ProbeOutcome::Cleared) => {
            *had_snapshot = false;
            shared.reset_artwork();
            let effects = session.handle(MediaSessionEvent::TrackCleared);
            apply_session_effects(&effects, &shared.timings, grace_deadline, stop_for_grace);
            shared.sink_ref()(MediaUpdate::Cleared {
                provider: MediaProvider::MediaRemote,
            });
        }
        Err(_reason) => {}
    }
}

fn begin_helper_session(
    shared: &Arc<Shared>,
    rx: &Receiver<Msg>,
    session: &mut MediaSession,
    skip_health_check: bool,
) {
    let Some(paths) = shared.paths.clone() else {
        log_helper_error(
            "start",
            "missing_files",
            "adapter not found in the app bundle",
        );
        let effects = session.handle(MediaSessionEvent::HealthCheckFailed);
        finish_start_failure(
            shared,
            &effects,
            "adapter not found in the app bundle".to_string(),
        );
        return;
    };
    shared.set_status(MediaHelperInfo::starting());
    if !skip_health_check && let Err(reason) = health_check(&paths) {
        let effects = session.handle(MediaSessionEvent::HealthCheckFailed);
        finish_start_failure(shared, &effects, reason);
        return;
    }
    shared.clear_failure();
    if !shared.enabled.load(Ordering::Relaxed) {
        session.handle(MediaSessionEvent::Disabled);
        shared.set_status(MediaHelperInfo::disabled());
        return;
    }

    let mut command = perl_command(&paths);
    command
        .arg("stream")
        .arg("--no-diff")
        .arg("--debounce=250")
        .arg("--micros")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            let reason = format!("failed to launch adapter stream: {err}");
            log_helper_error("spawn", "spawn_failed", &reason);
            let effects = session.handle(MediaSessionEvent::HelperExited);
            finish_start_failure(shared, &effects, reason);
            return;
        }
    };
    let helper_pid = child.id();
    let Some(watchdog) = spawn_parent_death_watchdog(helper_pid) else {
        drop(child.kill());
        drop(child.wait());
        let reason = "failed to start adapter parent-death watchdog";
        log_helper_error("spawn", "watchdog_failed", reason);
        let effects = session.handle(MediaSessionEvent::HelperExited);
        finish_start_failure(shared, &effects, reason.to_string());
        return;
    };
    let mut watchdog = Some(watchdog);
    let Some(stdout) = child.stdout.take() else {
        drop(child.kill());
        drop(child.wait());
        stop_watchdog(&mut watchdog);
        let reason = "adapter stream has no stdout pipe";
        log_helper_error("spawn", "spawn_failed", reason);
        let effects = session.handle(MediaSessionEvent::HelperExited);
        finish_start_failure(shared, &effects, reason.to_string());
        return;
    };
    let reader_tx = shared.tx.clone();
    let reader = match WorkerHandle::spawn(
        WorkerConfig::new("glance-media-adapter-reader").with_shutdown_grace(READER_SHUTDOWN_GRACE),
        move |_token| read_adapter_stream(stdout, reader_tx),
    ) {
        Ok(reader) => reader,
        Err(err) => {
            drop(child.kill());
            drop(child.wait());
            stop_watchdog(&mut watchdog);
            let reason = format!("failed to start adapter reader: {err}");
            log_helper_error("spawn", "spawn_failed", &reason);
            let effects = session.handle(MediaSessionEvent::HelperExited);
            finish_start_failure(shared, &effects, reason);
            return;
        }
    };

    session.handle(MediaSessionEvent::HelperStarted);
    shared.set_status(MediaHelperInfo::active_unmeasured());
    run_helper_session_loop(shared, rx, session, child, reader, watchdog);
}

fn run_helper_session_loop(
    shared: &Arc<Shared>,
    rx: &Receiver<Msg>,
    session: &mut MediaSession,
    mut child: Child,
    reader: WorkerHandle,
    mut watchdog: Option<Child>,
) {
    let helper_pid = child.id();
    let watchdog_pid = watchdog.as_ref().map(Child::id);
    let mut grace_deadline = session.grace_kind().map(|kind| {
        let delay = match kind {
            MediaGraceKind::Pause => shared.timings.pause_grace,
            MediaGraceKind::Idle => shared.timings.idle_grace,
        };
        Instant::now() + delay
    });
    let mut stop_for_grace = false;
    let mut failure: Option<String> = None;
    let memory_refresh = shared.timings.memory_refresh.max(Duration::from_millis(50));
    let mut next_memory_sample = Instant::now() + memory_refresh;
    let mut measured_memory = false;
    let mut had_snapshot = false;
    let mut audio_stop_probe_deadline: Option<Instant> = None;
    let mut confirm_deadline = Some(Instant::now() + shared.timings.confirm_timeout);

    loop {
        let grace_wait = grace_deadline
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_secs(3_600));
        let confirm_wait = confirm_deadline
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_secs(3_600));
        let audio_stop_wait = audio_stop_probe_deadline
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_secs(3_600));
        let memory_wait = next_memory_sample.saturating_duration_since(Instant::now());
        match rx.recv_timeout(
            grace_wait
                .min(confirm_wait)
                .min(audio_stop_wait)
                .min(memory_wait),
        ) {
            Ok(Msg::OutputActive(active)) => {
                if active {
                    audio_stop_probe_deadline = None;
                } else if session.playback() == MediaSessionPlayback::Playing
                    && audio_stop_probe_deadline.is_none()
                {
                    audio_stop_probe_deadline =
                        Some(Instant::now() + shared.timings.audio_stop_verify);
                }
                let effects = session.handle(MediaSessionEvent::AudioOutput { active });
                apply_session_effects(
                    &effects,
                    &shared.timings,
                    &mut grace_deadline,
                    &mut stop_for_grace,
                );
            }
            Ok(Msg::ProbeNowPlaying) => {
                // The notch opened/woke while the stream helper is already running. The
                // stream can lag, so honour the probe with one bounded `get`; the session
                // stays active and no second helper is started. Native-covered playback
                // suppresses the probe completely.
                if !session.native_covering() {
                    refresh_active_now_playing(
                        shared,
                        session,
                        &mut grace_deadline,
                        &mut stop_for_grace,
                        &mut had_snapshot,
                        false,
                    );
                }
            }
            Ok(Msg::ForceProbeNowPlaying) => {
                refresh_active_now_playing(
                    shared,
                    session,
                    &mut grace_deadline,
                    &mut stop_for_grace,
                    &mut had_snapshot,
                    true,
                );
            }
            Ok(Msg::NativeSourceCovering(covering)) => {
                let effects = session.handle(MediaSessionEvent::NativeSourceCovering(covering));
                apply_session_effects(
                    &effects,
                    &shared.timings,
                    &mut grace_deadline,
                    &mut stop_for_grace,
                );
            }
            Ok(Msg::SourceAppTerminated) => {
                had_snapshot = false;
                audio_stop_probe_deadline = None;
                let effects = session.handle(MediaSessionEvent::TrackCleared);
                apply_session_effects(
                    &effects,
                    &shared.timings,
                    &mut grace_deadline,
                    &mut stop_for_grace,
                );
            }
            Ok(Msg::Enable) => {}
            Ok(Msg::Reader(ReaderEvent::Snapshot(event))) => match event {
                AdapterEvent::Snapshot(snapshot) => {
                    audio_stop_probe_deadline = None;
                    let snapshot = *snapshot;
                    let playing = snapshot.track.playback_state == PlaybackState::Playing;
                    deliver_snapshot(shared, snapshot);
                    had_snapshot = true;
                    confirm_deadline = None;
                    let effects = session.handle(MediaSessionEvent::Snapshot { playing });
                    apply_session_effects(
                        &effects,
                        &shared.timings,
                        &mut grace_deadline,
                        &mut stop_for_grace,
                    );
                    if !measured_memory {
                        // The helper has loaded the framework and read a real snapshot,
                        // so its footprint now reflects the streaming process rather
                        // than the ~0.1 MB resident immediately after fork/exec.
                        measured_memory = true;
                        sample_helper_memory(shared, helper_pid, watchdog_pid);
                        next_memory_sample = Instant::now() + memory_refresh;
                    }
                }
                AdapterEvent::Cleared => {
                    audio_stop_probe_deadline = None;
                    if had_snapshot {
                        // A helper that starts and immediately reports no session did not
                        // own the current cover; only a clear after this helper delivered a
                        // track is a real source clear. This keeps covers across restarts.
                        had_snapshot = false;
                        shared.reset_artwork();
                        let effects = session.handle(MediaSessionEvent::TrackCleared);
                        apply_session_effects(
                            &effects,
                            &shared.timings,
                            &mut grace_deadline,
                            &mut stop_for_grace,
                        );
                        shared.sink_ref()(MediaUpdate::Cleared {
                            provider: MediaProvider::MediaRemote,
                        });
                    }
                }
                AdapterEvent::Ignored => {}
            },
            Ok(Msg::Reader(ReaderEvent::Failed(reason))) => {
                failure = Some(reason);
                break;
            }
            Ok(Msg::Reader(ReaderEvent::Ended)) => {
                let reason = "adapter stream ended unexpectedly";
                log_helper_error("helper", "unexpected_exit", reason);
                failure = Some(reason.to_string());
                break;
            }
            Ok(Msg::Disable) => {
                stop_helper(&mut child, reader, &mut watchdog);
                session.handle(MediaSessionEvent::Disabled);
                shared.set_status(MediaHelperInfo::disabled());
                shared.reset_artwork();
                if had_snapshot {
                    shared.sink_ref()(MediaUpdate::Cleared {
                        provider: MediaProvider::MediaRemote,
                    });
                }
                return;
            }
            Ok(Msg::Stop) => {
                stop_helper(&mut child, reader, &mut watchdog);
                session.handle(MediaSessionEvent::Shutdown);
                shared.set_status(idle_status(shared));
                shared.reset_artwork();
                return;
            }
            Err(RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                if audio_stop_probe_deadline.is_some_and(|deadline| now >= deadline) {
                    audio_stop_probe_deadline = None;
                    refresh_active_now_playing(
                        shared,
                        session,
                        &mut grace_deadline,
                        &mut stop_for_grace,
                        &mut had_snapshot,
                        true,
                    );
                }
                if now >= next_memory_sample {
                    // Covers adapters that stay active without a now-playing snapshot,
                    // and keeps the Settings value honest while media is playing.
                    measured_memory = true;
                    sample_helper_memory(shared, helper_pid, watchdog_pid);
                    next_memory_sample = now + memory_refresh;
                }
                if confirm_deadline.is_some_and(|deadline| now >= deadline) {
                    let effects = session.handle(MediaSessionEvent::NoTrackTimeout);
                    apply_session_effects(
                        &effects,
                        &shared.timings,
                        &mut grace_deadline,
                        &mut stop_for_grace,
                    );
                    confirm_deadline = None;
                }
                if grace_deadline.is_some_and(|deadline| now >= deadline) {
                    let effects = session.handle(MediaSessionEvent::GraceElapsed);
                    apply_session_effects(
                        &effects,
                        &shared.timings,
                        &mut grace_deadline,
                        &mut stop_for_grace,
                    );
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                stop_helper(&mut child, reader, &mut watchdog);
                return;
            }
        }
        if stop_for_grace {
            // One final bounded probe before stopping the helper: an authoritative clear
            // erases the retained track, a still-playing snapshot cancels the stop, and a
            // paused snapshot is delivered before the helper stops cleanly. Native-covered
            // playback needs no extra probe; stop the helper cleanly instead.
            if !session.native_covering()
                && let Some(paths) = shared.paths.clone()
            {
                match probe_now_playing_outcome_with_timeout(&paths, shared.timings.probe_timeout) {
                    Ok(ProbeOutcome::Cleared) => {
                        shared.reset_artwork();
                        if had_snapshot {
                            shared.sink_ref()(MediaUpdate::Cleared {
                                provider: MediaProvider::MediaRemote,
                            });
                        }
                    }
                    Ok(ProbeOutcome::Snapshot(snapshot)) => {
                        let snapshot = *snapshot;
                        let playing = snapshot.track.playback_state == PlaybackState::Playing;
                        deliver_snapshot(shared, snapshot);
                        if playing {
                            had_snapshot = true;
                            stop_for_grace = false;
                            if !session.is_active() {
                                let effects = session.handle(MediaSessionEvent::AudioSustained);
                                apply_session_effects(
                                    &effects,
                                    &shared.timings,
                                    &mut grace_deadline,
                                    &mut stop_for_grace,
                                );
                            }
                            let effects =
                                session.handle(MediaSessionEvent::Snapshot { playing: true });
                            apply_session_effects(
                                &effects,
                                &shared.timings,
                                &mut grace_deadline,
                                &mut stop_for_grace,
                            );
                            continue;
                        }
                    }
                    Err(_reason) => {}
                }
            }
            break;
        }
    }

    stop_helper(&mut child, reader, &mut watchdog);
    if stop_for_grace {
        // A real idle stop is not a source clear: the last track/cover stay retained for
        // Deep Dormant/reopen and the next probe. No `Cleared` is emitted here.
        shared.set_status(idle_status(shared));
        return;
    }
    if let Some(reason) = failure {
        if session.phase().is_active() {
            let effects = session.handle(MediaSessionEvent::HelperExited);
            finish_start_failure(shared, &effects, reason);
        } else {
            shared.set_status(MediaHelperInfo::starting());
        }
    }
}

fn apply_session_effects(
    effects: &glance_core::effect::Effects<MediaSessionAction>,
    timings: &HelperTimings,
    grace_deadline: &mut Option<Instant>,
    stop_for_grace: &mut bool,
) {
    for action in effects.clone() {
        match action {
            MediaSessionAction::ArmGrace { kind, .. } => {
                let delay = match kind {
                    MediaGraceKind::Pause => timings.pause_grace,
                    MediaGraceKind::Idle => timings.idle_grace,
                };
                *grace_deadline = Some(Instant::now() + delay);
            }
            MediaSessionAction::CancelGrace => *grace_deadline = None,
            MediaSessionAction::StopHelper => *stop_for_grace = true,
            MediaSessionAction::StartHelper
            | MediaSessionAction::ProbeNowPlaying
            | MediaSessionAction::ScheduleRetry { .. }
            | MediaSessionAction::MarkUnavailable => {}
        }
    }
}

fn actions_contain(
    effects: &glance_core::effect::Effects<MediaSessionAction>,
    expected: MediaSessionAction,
) -> bool {
    effects.clone().into_iter().any(|action| action == expected)
}

fn finish_start_failure(
    shared: &Shared,
    effects: &glance_core::effect::Effects<MediaSessionAction>,
    reason: String,
) {
    if actions_contain(effects, MediaSessionAction::MarkUnavailable) {
        shared.fail(reason);
    } else {
        shared.set_status(MediaHelperInfo::starting());
    }
}

fn backoff_delay(timings: &HelperTimings, attempt: u32) -> Duration {
    let exponent = attempt.saturating_sub(1).min(5);
    timings
        .backoff_base
        .saturating_mul(1u32 << exponent)
        .min(Duration::from_secs(30))
}

fn idle_status(shared: &Shared) -> MediaHelperInfo {
    if shared.enabled.load(Ordering::Relaxed) {
        MediaHelperInfo::idle()
    } else {
        MediaHelperInfo::disabled()
    }
}

fn deliver_snapshot(shared: &Arc<Shared>, snapshot: AdapterNowPlaying) {
    // The adapter's `timestamp` is a measurement instant: its full age (however many
    // minutes) advances the position to receipt. It crosses the boundary separately from
    // the local capture latency so the clock can apply the playing-time rule. Without a
    // timestamp the snapshot is receipt-aged by local latency only.
    let receipt_epoch_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64())
        .unwrap_or(0.0);
    let measured_age_secs = snapshot.measured_age_secs(receipt_epoch_secs);
    let receipt_latency_secs = snapshot.captured_at.elapsed().as_secs_f64();
    let artwork = snapshot.artwork;
    let artwork_url = snapshot.artwork_url;
    let mut track = snapshot.track;
    // The app anchors this position at its own receipt clock; the adapter's timestamp field
    // is never carried across the boundary.
    track.position_timestamp_secs = 0.0;
    let identity = MediaIdentity::from_track(&track);

    // Playback always crosses the boundary first. Artwork bytes (inline or URL) are a
    // later, independently droppable update, so a slow/unreachable cover cannot delay
    // elapsed time or the track card.
    shared.sink_ref()(MediaUpdate::Playback {
        track,
        measured_age_secs,
        receipt_latency_secs,
    });
    if let Some(artwork) = artwork {
        shared.deliver_artwork(&identity, artwork);
    } else if let Some(url) = artwork_url
        && shared.should_request_artwork(&identity, &url)
    {
        // The fetch may finish after a track change; the cover still carries its owner so
        // the core can drop it unless that track is selected again.
        let weak = Arc::downgrade(shared);
        fetch_artwork_url_async(url, move |artwork| {
            if let Some(shared) = weak.upgrade() {
                shared.deliver_artwork(&identity, artwork);
            }
        });
    }
}

/// Starts a bounded, non-blocking HTTPS artwork fetch.
///
/// The request has a short idle timeout, refuses non-public hosts before it is issued and
/// rejects oversized bodies before copying them. The completion runs on URLSession's own
/// queue; no Glance thread, timer, or main-thread work is added.
#[cfg(target_os = "macos")]
pub(crate) fn fetch_artwork_url_async(
    url: String,
    deliver: impl Fn(DecodedArtwork) + Send + 'static,
) {
    use glance_core::media::ARTWORK_MAX_ENCODED_BYTES;
    use glance_core::media_adapter::artwork_url_is_fetchable;
    use objc2::rc::autoreleasepool;
    use objc2_foundation::{
        NSData, NSError, NSString, NSURL, NSURLRequest, NSURLRequestCachePolicy, NSURLResponse,
        NSURLSession,
    };

    const ARTWORK_FETCH_TIMEOUT: f64 = 3.0;

    if !artwork_url_is_fetchable(&url) {
        return;
    }
    autoreleasepool(|_| {
        let Some(ns_url) = NSURL::URLWithString(&NSString::from_str(&url)) else {
            return;
        };
        let request = NSURLRequest::requestWithURL_cachePolicy_timeoutInterval(
            &ns_url,
            NSURLRequestCachePolicy::ReloadIgnoringLocalCacheData,
            ARTWORK_FETCH_TIMEOUT,
        );
        let block = crate::objc_guard::guarded_block3(
            "media_adapter.artwork_fetch",
            move |data: *mut NSData, response: *mut NSURLResponse, error: *mut NSError| {
                if !error.is_null() || data.is_null() {
                    return;
                }
                // SAFETY: URLSession passes live `NSData`/`NSURLResponse` objects for the
                // duration of this completion block.
                let data = unsafe { &*data };
                let length = data.length();
                if length == 0 || length > ARTWORK_MAX_ENCODED_BYTES {
                    return;
                }
                if !response.is_null() {
                    // SAFETY: URLSession passes a live `NSURLResponse` for the duration of
                    // this completion block.
                    let expected = unsafe { &*response }.expectedContentLength();
                    if expected > 0 && expected as usize > ARTWORK_MAX_ENCODED_BYTES {
                        return;
                    }
                }
                // Copy only after both the declared and actual lengths are bounded.
                let bytes = data.to_vec();
                if let Ok(artwork) = crate::artwork::decode_and_bound_artwork(&bytes) {
                    deliver(artwork);
                }
            },
        );
        let session = NSURLSession::sharedSession();
        // SAFETY: the completion block is sendable (it captures only `Send` values) and is
        // copied by URLSession for the lifetime of the task.
        let task = unsafe { session.dataTaskWithRequest_completionHandler(&request, &block) };
        task.resume();
    });
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn fetch_artwork_url_async(
    _url: String,
    _deliver: impl Fn(DecodedArtwork) + Send + 'static,
) {
}

impl Shared {
    fn sink_ref(&self) -> &UpdateSink {
        &self.sink
    }
}

fn stop_helper(child: &mut Child, mut reader: WorkerHandle, watchdog: &mut Option<Child>) {
    drop(child.kill());
    drop(child.wait());
    stop_watchdog(watchdog);
    // Bounded (#116): EOF follows the kill, so the reader normally joins at once;
    // a pipe read stuck past the grace detaches instead of blocking teardown.
    let _ = reader.stop(READER_SHUTDOWN_GRACE);
}

/// Samples the adapter and its parent-death watchdog and publishes their combined
/// measured memory. A failed `proc_pid_rusage` (process already exited) leaves the previous
/// status untouched.
fn sample_helper_memory(shared: &Shared, pid: u32, watchdog_pid: Option<u32>) {
    let mut bytes = 0u64;
    for pid in std::iter::once(pid).chain(watchdog_pid) {
        if let Some(metrics) = process_metrics_for_pid(pid) {
            bytes += metrics.phys_footprint_bytes.max(metrics.resident_bytes);
        }
    }
    if bytes > 0 {
        shared.set_status(MediaHelperInfo::active(bytes));
    }
}

fn read_adapter_stream(stdout: std::process::ChildStdout, tx: Sender<Msg>) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_bounded_line(&mut reader, ADAPTER_MAX_LINE_BYTES) {
            Ok(LineRead::Line(bytes)) => {
                let event = match std::str::from_utf8(&bytes) {
                    Ok(line) => parse_adapter_line_at(line, Instant::now()),
                    Err(_) => AdapterEvent::Ignored,
                };
                // Never fetch artwork on this reader: a URL must not delay the next
                // metadata line. The supervisor forwards the snapshot first and resolves
                // the bounded HTTPS cover independently.
                if tx.send(Msg::Reader(ReaderEvent::Snapshot(event))).is_err() {
                    return;
                }
            }
            Ok(LineRead::Oversized) => {
                log_helper_error(
                    "reader",
                    "oversized_line",
                    "adapter output line exceeded the bounded limit",
                );
                if tx
                    .send(Msg::Reader(ReaderEvent::Snapshot(AdapterEvent::Ignored)))
                    .is_err()
                {
                    return;
                }
            }
            Ok(LineRead::Eof) => break,
            Err(err) => {
                let reason = format!("failed to read adapter output: {err}");
                log_helper_error("reader", "reader_failed", &reason);
                drop(tx.send(Msg::Reader(ReaderEvent::Failed(reason))));
                return;
            }
        }
    }
    drop(tx.send(Msg::Reader(ReaderEvent::Ended)));
}

/// Reads one newline-terminated line while never retaining more than `max` bytes.
fn read_bounded_line(reader: &mut impl BufRead, max: usize) -> io::Result<LineRead> {
    let mut line = Vec::new();
    let mut oversized = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return if oversized {
                Ok(LineRead::Oversized)
            } else if line.is_empty() {
                Ok(LineRead::Eof)
            } else {
                Ok(LineRead::Line(line))
            };
        }
        if let Some(newline) = available.iter().position(|byte| *byte == b'\n') {
            if !oversized {
                let remaining = max.saturating_sub(line.len());
                if newline > remaining {
                    oversized = true;
                } else {
                    line.extend_from_slice(&available[..newline]);
                }
            }
            reader.consume(newline + 1);
            return Ok(if oversized {
                LineRead::Oversized
            } else {
                LineRead::Line(line)
            });
        }
        if !oversized {
            let remaining = max.saturating_sub(line.len());
            if available.len() > remaining {
                oversized = true;
            } else {
                line.extend_from_slice(available);
            }
        }
        let consumed = available.len();
        reader.consume(consumed);
    }
}

fn current_os_version() -> String {
    #[cfg(target_os = "macos")]
    {
        use objc2::rc::autoreleasepool;
        use objc2_foundation::NSProcessInfo;

        autoreleasepool(|_| {
            NSProcessInfo::processInfo()
                .operatingSystemVersionString()
                .to_string()
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use glance_core::media::MediaProvider;
    use glance_core::media_adapter::MediaHelperStatus;

    use super::*;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);
    const ONE_PIXEL_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    struct StubAdapter {
        dir: PathBuf,
    }

    impl StubAdapter {
        fn new(tag: &str, script: &str) -> Self {
            let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "glance-media-adapter-unit-{}-{tag}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(dir.join("MediaRemoteAdapter.framework"))
                .expect("create stub framework dir");
            fs::write(
                dir.join("MediaRemoteAdapter.framework")
                    .join("MediaRemoteAdapter"),
                b"stub",
            )
            .expect("write framework marker");
            fs::write(dir.join("mediaremote-adapter.pl"), script).expect("write stub adapter");
            fs::write(dir.join("MediaRemoteAdapterTestClient"), b"stub")
                .expect("write test client marker");
            Self { dir }
        }

        fn paths(&self) -> AdapterPaths {
            AdapterPaths::new(&self.dir)
        }
    }

    impl Drop for StubAdapter {
        fn drop(&mut self) {
            if let Err(err) = fs::remove_dir_all(&self.dir) {
                eprintln!("stub adapter cleanup {}: {err}", self.dir.display());
            }
        }
    }

    fn timings(audio_stop_verify: Duration, pause_grace: Duration) -> HelperTimings {
        HelperTimings {
            sustained_output: Duration::from_millis(20),
            idle_grace: Duration::from_secs(5),
            pause_grace,
            memory_refresh: Duration::from_secs(30),
            backoff_base: Duration::from_millis(20),
            max_health_attempts: 2,
            probe_timeout: Duration::from_millis(400),
            confirm_timeout: Duration::from_secs(2),
            audio_stop_verify,
        }
    }

    fn updates_sink() -> (Arc<Mutex<Vec<MediaUpdate>>>, UpdateSink) {
        let updates: Arc<Mutex<Vec<MediaUpdate>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_updates = Arc::clone(&updates);
        let sink: UpdateSink = Arc::new(move |update| {
            if let Ok(mut guard) = sink_updates.lock() {
                guard.push(update);
            }
        });
        (updates, sink)
    }

    fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if predicate() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        predicate()
    }

    fn playback_count(updates: &Arc<Mutex<Vec<MediaUpdate>>>) -> usize {
        updates
            .lock()
            .map(|guard| {
                guard
                    .iter()
                    .filter(|update| matches!(update, MediaUpdate::Playback { .. }))
                    .count()
            })
            .unwrap_or(0)
    }

    fn artwork_count(updates: &Arc<Mutex<Vec<MediaUpdate>>>) -> usize {
        updates
            .lock()
            .map(|guard| {
                guard
                    .iter()
                    .filter(|update| matches!(update, MediaUpdate::Artwork { .. }))
                    .count()
            })
            .unwrap_or(0)
    }

    fn cleared_count(updates: &Arc<Mutex<Vec<MediaUpdate>>>) -> usize {
        updates
            .lock()
            .map(|guard| {
                guard
                    .iter()
                    .filter(|update| {
                        matches!(
                            update,
                            MediaUpdate::Cleared {
                                provider: MediaProvider::MediaRemote
                            }
                        )
                    })
                    .count()
            })
            .unwrap_or(0)
    }

    const NULL_GET_SCRIPT: &str = r#"#!/usr/bin/perl
use strict;
use warnings;
$| = 1;
my $framework = shift @ARGV;
my $command = shift @ARGV;
if ($command =~ /TestClient/ || $command eq 'test') { exit 0; }
if ($command eq 'get') { print "null\n"; exit 0; }
if ($command eq 'stream') {
    while (1) { select undef, undef, undef, 0.2; }
}
exit 0;
"#;

    fn artwork_stream_with_reemit_script(delay_secs: f64, get_body: &str) -> String {
        format!(
            r#"#!/usr/bin/perl
use strict;
use warnings;
$| = 1;
my $framework = shift @ARGV;
my $command = shift @ARGV;
if ($command =~ /TestClient/ || $command eq 'test') {{ exit 0; }}
if ($command eq 'get') {{ {get_body} exit 0; }}
if ($command eq 'stream') {{
    my $track = '{{"title":"Artwork Track","artist":"M83","album":"Hurry Up","duration":120,"elapsedTime":3,"playbackRate":1,"playing":true,"bundleIdentifier":"test.browser","artworkData":"{ONE_PIXEL_PNG_B64}","artworkMimeType":"image/png"}}';
    print '{{"type":"data","diff":false,"payload":', $track, '}}', "\n";
    select undef, undef, undef, {delay_secs};
    print '{{"type":"data","diff":false,"payload":', $track, '}}', "\n";
    while (1) {{ select undef, undef, undef, 0.2; }}
}}
exit 0;
"#
        )
    }

    fn playing_stream_script() -> String {
        r#"#!/usr/bin/perl
use strict;
use warnings;
$| = 1;
my $framework = shift @ARGV;
my $command = shift @ARGV;
if ($command =~ /TestClient/ || $command eq 'test') { exit 0; }
if ($command eq 'get') {
    print '{"title":"Playing Track","artist":"M83","duration":120,"elapsedTime":2,"playbackRate":1,"playing":true,"bundleIdentifier":"test.browser"}', "\n";
    exit 0;
}
if ($command eq 'stream') {
    print '{"type":"data","diff":false,"payload":{"title":"Playing Track","artist":"M83","duration":120,"elapsedTime":2,"playbackRate":1,"playing":true,"bundleIdentifier":"test.browser"}}', "\n";
    while (1) { select undef, undef, undef, 0.2; }
}
exit 0;
"#
        .to_string()
    }

    fn playing_stream_null_get_script() -> String {
        playing_stream_script().replace(
            "print '{\"title\":\"Playing Track\",\"artist\":\"M83\",\"duration\":120,\"elapsedTime\":2,\"playbackRate\":1,\"playing\":true,\"bundleIdentifier\":\"test.browser\"}', \"\\n\";",
            "print \"null\\n\";",
        )
    }

    #[test]
    fn probe_outcome_preserves_cleared_and_errors_while_snapshot_wrapper_stays_compatible() {
        let adapter = StubAdapter::new("outcome-null", NULL_GET_SCRIPT);
        assert_eq!(
            probe_now_playing_outcome_with_timeout(&adapter.paths(), Duration::from_secs(1)),
            Ok(ProbeOutcome::Cleared)
        );
        let error = probe_now_playing_with_timeout(&adapter.paths(), Duration::from_secs(1))
            .expect_err("the compatibility wrapper still reports Cleared as an error");
        assert!(error.contains("no active now-playing session"));

        let malformed = StubAdapter::new(
            "outcome-malformed",
            r#"#!/usr/bin/perl
use strict;
use warnings;
$| = 1;
my $framework = shift @ARGV;
my $command = shift @ARGV;
if ($command =~ /TestClient/ || $command eq 'test') { exit 0; }
if ($command eq 'get') { print "not json\n"; exit 0; }
exit 0;
"#,
        );
        assert!(
            probe_now_playing_outcome_with_timeout(&malformed.paths(), Duration::from_secs(1))
                .is_err(),
            "malformed adapter output must stay a genuine error, never Cleared"
        );
    }

    #[test]
    fn idle_probe_session_cleared_emits_cleared_and_stays_idle() {
        let adapter = StubAdapter::new("idle-clear", NULL_GET_SCRIPT);
        let (updates, sink) = updates_sink();
        let supervisor = SystemMediaSupervisor::new_injected(
            true,
            Some(adapter.paths()),
            timings(Duration::from_secs(5), Duration::from_secs(5)),
            sink,
        );

        supervisor.probe_now_playing();
        assert!(
            wait_until(Duration::from_secs(2), || cleared_count(&updates) >= 1),
            "an idle probe answered with adapter Cleared must emit MediaUpdate::Cleared; \
             updates={}",
            updates.lock().map(|guard| guard.len()).unwrap_or(0)
        );
        assert_eq!(
            supervisor.status().status,
            MediaHelperStatus::Idle,
            "a cleared idle probe must leave the helper idle"
        );
        supervisor.shutdown();
    }

    #[test]
    fn active_refresh_cleared_emits_cleared_and_resets_artwork() {
        let script = artwork_stream_with_reemit_script(0.7, "print \"null\\n\";");
        let adapter = StubAdapter::new("active-clear", &script);
        let (updates, sink) = updates_sink();
        let supervisor = SystemMediaSupervisor::new_injected(
            true,
            Some(adapter.paths()),
            timings(Duration::from_secs(5), Duration::from_secs(5)),
            sink,
        );

        supervisor.on_audio_output(true);
        assert!(
            wait_until(Duration::from_secs(3), || {
                playback_count(&updates) >= 1 && artwork_count(&updates) >= 1
            }),
            "the stream must deliver the playing artwork track first"
        );
        supervisor.force_probe_now_playing();
        assert!(
            wait_until(Duration::from_secs(2), || cleared_count(&updates) >= 1),
            "an active forced refresh answered with Cleared must emit MediaUpdate::Cleared"
        );
        assert!(
            wait_until(Duration::from_secs(2), || artwork_count(&updates) >= 2),
            "clearing must reset artwork delivery state so the same cover is delivered again"
        );
        supervisor.shutdown();
    }

    #[test]
    fn output_stop_while_playing_runs_bounded_verify_probe_and_clears_when_source_is_gone() {
        let adapter = StubAdapter::new("audio-stop-clear", &playing_stream_null_get_script());
        let (updates, sink) = updates_sink();
        let supervisor = SystemMediaSupervisor::new_injected(
            true,
            Some(adapter.paths()),
            timings(Duration::from_millis(120), Duration::from_secs(5)),
            sink,
        );

        supervisor.on_audio_output(true);
        assert!(
            wait_until(Duration::from_secs(3), || playback_count(&updates) >= 1),
            "the stream must deliver its playing snapshot"
        );
        let stopped_at = Instant::now();
        supervisor.on_audio_output(false);
        assert!(
            wait_until(Duration::from_secs(2), || cleared_count(&updates) >= 1),
            "OutputActive(false) while Playing must run the bounded audio_stop_verify probe \
             and clear the stale track"
        );
        assert!(
            stopped_at.elapsed() < Duration::from_secs(2),
            "the verify probe must fire well before the pause grace, took {:?}",
            stopped_at.elapsed()
        );
        supervisor.shutdown();
    }

    #[test]
    fn grace_deadline_final_verification_clears_when_source_is_gone() {
        let adapter = StubAdapter::new("grace-final-clear", &playing_stream_null_get_script());
        let (updates, sink) = updates_sink();
        let supervisor = SystemMediaSupervisor::new_injected(
            true,
            Some(adapter.paths()),
            timings(Duration::from_secs(5), Duration::from_millis(150)),
            sink,
        );

        supervisor.on_audio_output(true);
        assert!(
            wait_until(Duration::from_secs(3), || playback_count(&updates) >= 1),
            "the stream must deliver its playing snapshot"
        );
        supervisor.on_audio_output(false);
        assert!(
            wait_until(Duration::from_secs(2), || cleared_count(&updates) >= 1),
            "grace expiry must run one final bounded verification probe and clear a gone source"
        );
        assert!(
            wait_until(Duration::from_secs(2), || {
                supervisor.status().status == MediaHelperStatus::Idle
            }),
            "the helper must stop after the final verification; status={:?}",
            supervisor.status()
        );
        supervisor.shutdown();
    }

    #[test]
    fn grace_deadline_final_verification_cancels_stop_when_snapshot_is_still_playing() {
        let adapter = StubAdapter::new("grace-final-playing", &playing_stream_script());
        let (updates, sink) = updates_sink();
        let supervisor = SystemMediaSupervisor::new_injected(
            true,
            Some(adapter.paths()),
            timings(Duration::from_secs(5), Duration::from_millis(150)),
            sink,
        );

        supervisor.on_audio_output(true);
        assert!(
            wait_until(Duration::from_secs(3), || playback_count(&updates) >= 1),
            "the stream must deliver its playing snapshot"
        );
        supervisor.on_audio_output(false);
        assert!(
            wait_until(Duration::from_secs(2), || playback_count(&updates) >= 2),
            "the grace-expiry verification probe must deliver its authoritative playing snapshot"
        );
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(
            supervisor.status().status,
            MediaHelperStatus::Active,
            "a still-playing verification snapshot must cancel the grace stop"
        );
        assert_eq!(
            cleared_count(&updates),
            0,
            "a still-playing verification snapshot must not clear the track"
        );
        supervisor.shutdown();
    }

    #[test]
    fn on_source_app_terminated_immediately_clears_resets_artwork_and_disarms_stop_verify() {
        let script = artwork_stream_with_reemit_script(0.7, "print \"null\\n\";");
        let adapter = StubAdapter::new("terminated", &script);
        let (updates, sink) = updates_sink();
        let supervisor = SystemMediaSupervisor::new_injected(
            true,
            Some(adapter.paths()),
            timings(Duration::from_millis(200), Duration::from_secs(5)),
            sink,
        );

        supervisor.on_audio_output(true);
        assert!(
            wait_until(Duration::from_secs(3), || {
                playback_count(&updates) >= 1 && artwork_count(&updates) >= 1
            }),
            "the stream must deliver the track and its artwork"
        );
        let before_artwork = artwork_count(&updates);
        supervisor.on_audio_output(false);
        supervisor.on_source_app_terminated();
        assert!(
            cleared_count(&updates) >= 1,
            "on_source_app_terminated must emit MediaUpdate::Cleared immediately"
        );
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            cleared_count(&updates),
            1,
            "source termination must disarm the pending audio_stop_verify probe"
        );
        assert!(
            wait_until(Duration::from_secs(2), || {
                artwork_count(&updates) > before_artwork
            }),
            "source termination must reset artwork delivery state"
        );
        supervisor.shutdown();
    }
}
