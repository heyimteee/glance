//! Lazy Browser & System Media helper supervisor.
//!
//! The BSD-3 MediaRemoteAdapter is executed by Apple's signed `/usr/bin/perl` only while
//! a non-system process is producing audio. The helper is never launched unconditionally
//! at app start, never polled, and is stopped after a bounded idle grace. Adapter output
//! is parsed line-by-line with strict size bounds; artwork is decoded off-main through the
//! existing bounded artwork pipeline before it reaches the UI.

use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use glance_core::media::MediaProvider;
use glance_core::media_adapter::{
    ADAPTER_MAX_LINE_BYTES, AdapterEvent, AdapterNowPlaying, MediaHelperInfo, parse_adapter_line,
};

use crate::audio_activity::AudioActivityMonitor;
use crate::media::MediaUpdate;
use crate::memory::process_metrics_for_pid;

/// Production delay of sustained non-system output before spawning the helper.
pub const HELPER_SUSTAINED_OUTPUT: Duration = Duration::from_millis(500);
/// Production idle grace after audio stops before terminating the helper.
pub const HELPER_IDLE_GRACE: Duration = Duration::from_secs(8);
/// Production refresh cadence for the helper's measured memory while active.
pub const HELPER_MEMORY_REFRESH: Duration = Duration::from_secs(5);
/// Hard timeout for the adapter health check (`test`).
pub const ADAPTER_HEALTH_TIMEOUT: Duration = Duration::from_secs(2);
/// Hard timeout for a one-shot `get`.
pub const ADAPTER_GET_TIMEOUT: Duration = Duration::from_secs(8);
/// Hard cap on adapter error text retained in Settings.
const ADAPTER_ERROR_MAX_CHARS: usize = 180;
/// Resource directory name inside `Glance.app/Contents/Resources`.
pub const ADAPTER_RESOURCE_DIR: &str = "MediaRemoteAdapter";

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
    pub idle_grace: Duration,
    /// How often the active helper's measured memory is refreshed.
    pub memory_refresh: Duration,
}

impl Default for HelperTimings {
    fn default() -> Self {
        Self {
            sustained_output: HELPER_SUSTAINED_OUTPUT,
            idle_grace: HELPER_IDLE_GRACE,
            memory_refresh: HELPER_MEMORY_REFRESH,
        }
    }
}

/// One-shot adapter health check (`test`). Runs off-main; callers own the thread.
pub fn health_check(paths: &AdapterPaths) -> Result<(), String> {
    if !paths.is_complete() {
        return Err("adapter files are missing from the app bundle".to_string());
    }
    let mut command = perl_command(paths);
    command.arg(&paths.test_client);
    command.arg("test");
    let output = run_with_timeout(command, ADAPTER_HEALTH_TIMEOUT)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(command_error("health check", &output.stderr))
    }
}

/// Reads one bounded Now Playing snapshot (`get`) for live verification.
pub fn probe_now_playing(paths: &AdapterPaths) -> Result<AdapterNowPlaying, String> {
    if !paths.is_complete() {
        return Err("adapter files are missing from the app bundle".to_string());
    }
    let mut command = perl_command(paths);
    command.arg("get");
    let output = run_with_timeout(command, ADAPTER_GET_TIMEOUT)?;
    if !output.status.success() {
        return Err(command_error("get", &output.stderr));
    }
    if output.stdout.len() > ADAPTER_MAX_LINE_BYTES {
        return Err("adapter get output exceeded the bounded line limit".to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    match parse_adapter_line(stdout.trim()) {
        AdapterEvent::Snapshot(snapshot) => Ok(*snapshot),
        AdapterEvent::Cleared => Err("adapter reports no active now-playing session".to_string()),
        AdapterEvent::Ignored => {
            Err("adapter returned a malformed now-playing payload".to_string())
        }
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

fn run_with_timeout(
    mut command: Command,
    timeout: Duration,
) -> Result<std::process::Output, String> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|err| format!("failed to launch adapter: {err}"))?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                return child
                    .wait_with_output()
                    .map_err(|err| format!("failed to read adapter output: {err}"));
            }
            Ok(None) if started.elapsed() >= timeout => {
                drop(child.kill());
                drop(child.wait());
                return Err("adapter timed out".to_string());
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(err) => {
                drop(child.kill());
                drop(child.wait());
                return Err(format!("failed to wait for adapter: {err}"));
            }
        }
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

struct Shared {
    paths: Option<AdapterPaths>,
    timings: HelperTimings,
    sink: UpdateSink,
    enabled: AtomicBool,
    stopping: AtomicBool,
    status: Mutex<MediaHelperInfo>,
    tx: Sender<Msg>,
    failed_os: Mutex<Option<String>>,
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

    fn can_attempt(&self) -> bool {
        let Some(failed_os) = self.failed_os.lock().ok().and_then(|os| os.clone()) else {
            return true;
        };
        failed_os != current_os_version()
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
}

/// Lazy helper supervisor. Construction never spawns the adapter; the process starts
/// only after sustained non-system audio output is reported by CoreAudio.
pub struct SystemMediaSupervisor {
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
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
        });
        let supervisor = Self {
            shared,
            thread: Mutex::new(None),
            receiver: Mutex::new(Some(rx)),
            audio: Mutex::new(None),
            audio_trigger,
        };
        if enabled {
            supervisor.ensure_thread();
            supervisor.install_audio_monitor();
            if supervisor.shared.paths.is_none() {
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
        if self.thread.lock().is_ok_and(|thread| thread.is_some()) {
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
        match thread::Builder::new()
            .name("glance-media-adapter".into())
            .spawn(move || run_supervisor(shared, receiver))
        {
            Ok(thread) => {
                if let Ok(mut slot) = self.thread.lock() {
                    *slot = Some(thread);
                }
            }
            Err(_) => {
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
                self.shared.fail("adapter not found in the app bundle");
            } else {
                self.ensure_thread();
                self.install_audio_monitor();
            }
        } else {
            drop(self.shared.tx.send(Msg::Disable));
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
            None => self
                .shared
                .fail("CoreAudio audio-activity listener is unavailable"),
        }
    }

    /// Test/independent-integration seam: inject a CoreAudio activity transition.
    pub fn on_audio_output(&self, active: bool) {
        if self.shared.enabled.load(Ordering::Relaxed) {
            drop(self.shared.tx.send(Msg::OutputActive(active)));
        }
    }

    pub fn shutdown(&self) {
        self.shared.stopping.store(true, Ordering::SeqCst);
        drop(self.shared.tx.send(Msg::Stop));
        if let Ok(mut audio) = self.audio.lock() {
            *audio = None;
        }
        let thread = self.thread.lock().ok().and_then(|mut thread| thread.take());
        if let Some(thread) = thread
            && thread.join().is_err()
        {
            // Supervisor thread exited abnormally; teardown continues.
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

fn run_supervisor(shared: Arc<Shared>, rx: Receiver<Msg>) {
    loop {
        if shared.stopping.load(Ordering::Relaxed) {
            return;
        }
        // Idle: block without a timer until CoreAudio or Settings sends an event.
        let mut active = loop {
            match rx.recv() {
                Ok(Msg::OutputActive(active)) => break active,
                Ok(Msg::Disable) => {
                    shared.set_status(if shared.enabled.load(Ordering::Relaxed) {
                        MediaHelperInfo::idle()
                    } else {
                        MediaHelperInfo::disabled()
                    });
                }
                Ok(Msg::Stop) => {
                    shared.set_status(if shared.enabled.load(Ordering::Relaxed) {
                        MediaHelperInfo::idle()
                    } else {
                        MediaHelperInfo::disabled()
                    });
                    return;
                }
                Ok(Msg::Reader(_)) => {}
                Err(_) => return,
            }
        };

        if !active || !shared.enabled.load(Ordering::Relaxed) {
            continue;
        }
        if !shared.can_attempt() {
            // Health failed on this macOS version: stay unavailable instead of retrying.
            shared.set_status(shared.current_status());
            continue;
        }

        // Require sustained output to avoid system-sound blips.
        let deadline = Instant::now() + shared.timings.sustained_output;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(remaining) {
                Ok(Msg::OutputActive(next)) => {
                    active = next;
                    if !active {
                        break;
                    }
                }
                Ok(Msg::Disable) | Ok(Msg::Stop) => {
                    if !shared.enabled.load(Ordering::Relaxed) {
                        shared.set_status(MediaHelperInfo::disabled());
                    }
                    break;
                }
                Ok(Msg::Reader(_)) => {}
                Err(RecvTimeoutError::Timeout) => {
                    if active {
                        run_helper_session(&shared, &rx);
                    }
                    break;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

fn run_helper_session(shared: &Arc<Shared>, rx: &Receiver<Msg>) {
    let Some(paths) = shared.paths.clone() else {
        shared.fail("adapter not found in the app bundle");
        return;
    };
    shared.set_status(MediaHelperInfo::starting());
    if let Err(reason) = health_check(&paths) {
        shared.fail(reason);
        return;
    }
    shared.clear_failure();
    if !shared.enabled.load(Ordering::Relaxed) {
        shared.set_status(MediaHelperInfo::disabled());
        return;
    }

    let mut command = perl_command(&paths);
    command
        .arg("stream")
        .arg("--no-diff")
        .arg("--debounce=250")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            shared.fail(format!("failed to launch adapter stream: {err}"));
            return;
        }
    };
    let helper_pid = child.id();
    let Some(stdout) = child.stdout.take() else {
        drop(child.kill());
        drop(child.wait());
        shared.fail("adapter stream has no stdout pipe");
        return;
    };
    let reader_tx = shared.tx.clone();
    let reader = match thread::Builder::new()
        .name("glance-media-adapter-reader".into())
        .spawn(move || read_adapter_stream(stdout, reader_tx))
    {
        Ok(reader) => reader,
        Err(err) => {
            drop(child.kill());
            drop(child.wait());
            shared.fail(format!("failed to start adapter reader: {err}"));
            return;
        }
    };
    shared.set_status(MediaHelperInfo::active_unmeasured());

    let memory_refresh = shared
        .timings
        .memory_refresh
        .max(Duration::from_millis(100));
    let mut last_artwork: Option<u64> = None;
    let mut idle_since: Option<Instant> = None;
    let mut next_memory_sample = Instant::now() + memory_refresh;
    let mut measured_memory = false;
    let mut stop_reason: Option<String> = None;
    let mut had_snapshot = false;

    loop {
        let idle_wait = idle_since
            .map(|since| shared.timings.idle_grace.saturating_sub(since.elapsed()))
            .unwrap_or(shared.timings.idle_grace);
        let memory_wait = next_memory_sample.saturating_duration_since(Instant::now());
        let wait = idle_wait.min(memory_wait);
        match rx.recv_timeout(wait) {
            Ok(Msg::OutputActive(active)) => {
                if active {
                    idle_since = None;
                } else if idle_since.is_none() {
                    idle_since = Some(Instant::now());
                }
            }
            Ok(Msg::Reader(ReaderEvent::Snapshot(event))) => match event {
                AdapterEvent::Snapshot(snapshot) => {
                    let snapshot = *snapshot;
                    had_snapshot = true;
                    shared.sink_ref()(MediaUpdate::Playback {
                        track: snapshot.track,
                        captured_age_secs: 0.0,
                    });
                    if let Some(artwork) = snapshot.artwork
                        && last_artwork != Some(artwork.fingerprint)
                    {
                        last_artwork = Some(artwork.fingerprint);
                        shared.sink_ref()(MediaUpdate::Artwork(artwork));
                    }
                    if !measured_memory {
                        // The helper has loaded the framework and read a real snapshot,
                        // so its footprint now reflects the streaming process rather
                        // than the ~0.1 MB resident immediately after fork/exec.
                        measured_memory = true;
                        sample_helper_memory(shared, helper_pid);
                        next_memory_sample = Instant::now() + memory_refresh;
                    }
                }
                AdapterEvent::Cleared => {
                    had_snapshot = false;
                    shared.sink_ref()(MediaUpdate::Cleared {
                        provider: MediaProvider::MediaRemote,
                    });
                }
                AdapterEvent::Ignored => {}
            },
            Ok(Msg::Reader(ReaderEvent::Failed(reason))) => {
                stop_reason = Some(reason);
                break;
            }
            Ok(Msg::Reader(ReaderEvent::Ended)) => {
                stop_reason = Some("adapter stream ended unexpectedly".to_string());
                break;
            }
            Ok(Msg::Disable) | Ok(Msg::Stop) => {
                stop_helper(&mut child, reader);
                let info = if shared.enabled.load(Ordering::Relaxed) {
                    MediaHelperInfo::idle()
                } else {
                    MediaHelperInfo::disabled()
                };
                shared.set_status(info);
                if had_snapshot {
                    shared.sink_ref()(MediaUpdate::Cleared {
                        provider: MediaProvider::MediaRemote,
                    });
                }
                return;
            }
            Err(RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                if now >= next_memory_sample {
                    // Covers adapters that stay active without a now-playing snapshot,
                    // and keeps the Settings value honest while media is playing.
                    measured_memory = true;
                    sample_helper_memory(shared, helper_pid);
                    next_memory_sample = now + memory_refresh;
                }
                if idle_since.is_some_and(|since| since.elapsed() >= shared.timings.idle_grace) {
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                stop_helper(&mut child, reader);
                return;
            }
        }
    }

    stop_helper(&mut child, reader);
    if had_snapshot {
        shared.sink_ref()(MediaUpdate::Cleared {
            provider: MediaProvider::MediaRemote,
        });
    }
    if let Some(reason) = stop_reason {
        shared.fail(reason);
    } else {
        shared.set_status(MediaHelperInfo::idle());
    }
}

impl Shared {
    fn sink_ref(&self) -> &UpdateSink {
        &self.sink
    }
}

fn stop_helper(child: &mut Child, reader: JoinHandle<()>) {
    drop(child.kill());
    drop(child.wait());
    if reader.join().is_err() {
        // Reader already exited; child wait above is authoritative.
    }
}

/// Samples the live adapter process and publishes the measured memory. A failed
/// `proc_pid_rusage` (process already exited) leaves the previous status untouched.
fn sample_helper_memory(shared: &Shared, pid: u32) {
    if let Some(metrics) = process_metrics_for_pid(pid) {
        let bytes = metrics.phys_footprint_bytes.max(metrics.resident_bytes);
        if bytes > 0 {
            shared.set_status(MediaHelperInfo::active(bytes));
        }
    }
}

fn read_adapter_stream(stdout: std::process::ChildStdout, tx: Sender<Msg>) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_bounded_line(&mut reader, ADAPTER_MAX_LINE_BYTES) {
            Ok(LineRead::Line(bytes)) => {
                let event = match std::str::from_utf8(&bytes) {
                    Ok(line) => parse_adapter_line(line),
                    Err(_) => AdapterEvent::Ignored,
                };
                if tx.send(Msg::Reader(ReaderEvent::Snapshot(event))).is_err() {
                    return;
                }
            }
            Ok(LineRead::Oversized) => {
                if tx
                    .send(Msg::Reader(ReaderEvent::Snapshot(AdapterEvent::Ignored)))
                    .is_err()
                {
                    return;
                }
            }
            Ok(LineRead::Eof) => break,
            Err(err) => {
                drop(tx.send(Msg::Reader(ReaderEvent::Failed(format!(
                    "failed to read adapter output: {err}"
                )))));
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
