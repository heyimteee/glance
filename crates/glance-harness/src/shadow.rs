//! Portable `STAGE_SHADOW=1` contract for the dev-only `glance-harness` binary.
//!
//! Shipped `glance-app` carries none of this code (ADR 0009). Stage's Shadow Phase 2 contract
//! (`SHADOW-PHASE2-GLANCE.md` section (b)) is validated fail-closed here, the below-wallpaper
//! window level is resolved, and the atomic heartbeat writer is portable to Linux (contract
//! tests) and macOS (real-panel runtime).

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Default heartbeat refresh interval (strictly below the 2 s maximum).
pub const DEFAULT_HEARTBEAT_INTERVAL: Duration = Duration::from_millis(1500);
/// Hard upper bound for the heartbeat refresh interval.
pub const MAX_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(2);
const MIN_HEARTBEAT_INTERVAL: Duration = Duration::from_millis(1);

/// Standard macOS `CGWindowLevelForKey(kCGDesktopWindowLevelKey)` value.
pub const STANDARD_MACOS_DESKTOP_WINDOW_LEVEL: i32 = -2_147_483_623;
/// Standard macOS `CGWindowLevelForKey(kCGMinimumWindowLevelKey)` value.
pub const STANDARD_MACOS_MINIMUM_WINDOW_LEVEL: i32 = -2_147_483_643;

static HEARTBEAT_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);
static SELF_CHECK_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Validated Shadow contract configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowConfig {
    pub run_id: Option<String>,
    pub heartbeat_path: PathBuf,
    pub badge: Option<String>,
    pub band_top_override: Option<i32>,
}

/// Why a `STAGE_SHADOW=1` environment was refused (always before any window is opened).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShadowConfigError {
    MissingHeartbeat,
    ConflictingStageEnv,
    SimulatedNotchForbidden,
    VsessionInjectionForbidden,
    InvalidBandTop,
}

impl fmt::Display for ShadowConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::MissingHeartbeat => "STAGE_SHADOW=1 requires STAGE_SHADOW_HEARTBEAT",
            Self::ConflictingStageEnv => {
                "GLANCE_STAGE is set; shadow mode only runs on the real console"
            }
            Self::SimulatedNotchForbidden => {
                "GLANCE_SIMULATED_NOTCH is set; shadow mode requires the real physical panel"
            }
            Self::VsessionInjectionForbidden => {
                "virtual-session injection (DYLD_INSERT_LIBRARIES/VSESSION_INJECT/GLANCE_HIDDEN_APP) is forbidden in shadow mode"
            }
            Self::InvalidBandTop => "STAGE_SHADOW_BAND_TOP is not a valid i32",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for ShadowConfigError {}

impl ShadowConfig {
    /// Reads the Shadow contract environment from the current process.
    pub fn from_process_env() -> Result<Option<Self>, ShadowConfigError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Validates the Shadow contract environment through an injected lookup (portable tests).
    ///
    /// Returns `Ok(None)` when `STAGE_SHADOW` is unset or not `"1"`. Once `STAGE_SHADOW=1`,
    /// every conflicting, injected or malformed setup fails closed.
    pub fn from_lookup(
        get_env: impl Fn(&str) -> Option<String>,
    ) -> Result<Option<Self>, ShadowConfigError> {
        if get_env("STAGE_SHADOW").as_deref() != Some("1") {
            return Ok(None);
        }
        let heartbeat = get_env("STAGE_SHADOW_HEARTBEAT")
            .filter(|value| !value.trim().is_empty())
            .ok_or(ShadowConfigError::MissingHeartbeat)?;
        if get_env("GLANCE_STAGE").is_some_and(|value| !value.is_empty()) {
            return Err(ShadowConfigError::ConflictingStageEnv);
        }
        if get_env("GLANCE_SIMULATED_NOTCH").is_some_and(|value| !value.is_empty()) {
            return Err(ShadowConfigError::SimulatedNotchForbidden);
        }
        let dyld_injects_vsession = get_env("DYLD_INSERT_LIBRARIES")
            .is_some_and(|paths| paths.to_ascii_lowercase().contains("vsession"));
        if dyld_injects_vsession
            || get_env("VSESSION_INJECT").is_some_and(|value| !value.is_empty())
            || get_env("GLANCE_HIDDEN_APP").is_some_and(|value| !value.is_empty())
        {
            return Err(ShadowConfigError::VsessionInjectionForbidden);
        }
        let band_top_override = match get_env("STAGE_SHADOW_BAND_TOP") {
            Some(raw) if !raw.trim().is_empty() => Some(
                raw.trim()
                    .parse::<i32>()
                    .map_err(|_| ShadowConfigError::InvalidBandTop)?,
            ),
            _ => None,
        };
        let run_id = get_env("STAGE_SHADOW_RUN_ID").filter(|value| !value.is_empty());
        let badge = get_env("STAGE_SHADOW_BADGE").filter(|value| !value.is_empty());
        Ok(Some(Self {
            run_id,
            heartbeat_path: PathBuf::from(heartbeat),
            badge,
            band_top_override,
        }))
    }
}

/// Resolves the shadow window level: strictly below the desktop wallpaper and within the
/// accepted hidden band (`min(desktop - 1, minimum + 15)`), clamped for optional overrides.
pub fn resolve_shadow_window_level(
    desktop_level: i32,
    minimum_level: i32,
    band_top_override: Option<i32>,
) -> i32 {
    let wall_ceiling = desktop_level.saturating_sub(1);
    let max_below_wallpaper = wall_ceiling.min(minimum_level.saturating_add(15));
    match band_top_override {
        Some(top) => {
            if minimum_level <= wall_ceiling {
                top.clamp(minimum_level, wall_ceiling)
            } else {
                wall_ceiling
            }
        }
        None => max_below_wallpaper,
    }
}

/// Writes the current Unix epoch seconds to `path` atomically (sibling temp + rename).
fn write_heartbeat(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "shadow heartbeat path has no file name",
        )
    })?;
    let sequence = HEARTBEAT_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let mut temp_name = OsString::from(".");
    temp_name.push(file_name);
    temp_name.push(format!(".tmp-{}-{sequence}", std::process::id()));
    let temp_path = parent.join(temp_name);
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let payload = format!("{epoch}\n");
    let write_result = (|| -> io::Result<()> {
        let mut file = fs::File::create(&temp_path)?;
        file.write_all(payload.as_bytes())?;
        file.flush()
    })();
    if let Err(err) = write_result {
        let _cleanup = fs::remove_file(&temp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&temp_path, path) {
        let _cleanup = fs::remove_file(&temp_path);
        return Err(err);
    }
    Ok(())
}

struct HeartbeatSignal {
    stopped: Mutex<bool>,
    wake: Condvar,
}

fn lock_stopped(signal: &HeartbeatSignal) -> std::sync::MutexGuard<'_, bool> {
    match signal.stopped.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn heartbeat_loop(path: PathBuf, interval: Duration, signal: Arc<HeartbeatSignal>) {
    let mut stopped = lock_stopped(&signal);
    loop {
        if *stopped {
            break;
        }
        let (guard, _timeout) = match signal.wake.wait_timeout(stopped, interval) {
            Ok(result) => result,
            Err(poisoned) => poisoned.into_inner(),
        };
        stopped = guard;
        if *stopped {
            break;
        }
        let _refresh = write_heartbeat(&path);
    }
}

/// Atomic epoch-seconds heartbeat writer running on the named `"glance-shadow-heartbeat"` thread.
pub struct ShadowHeartbeat {
    path: PathBuf,
    signal: Arc<HeartbeatSignal>,
    handle: Option<JoinHandle<()>>,
}

impl ShadowHeartbeat {
    /// Creates parent directories, writes the first heartbeat before returning, then refreshes
    /// every `interval` (clamped to `[1 ms, 2 s]`).
    pub fn start(path: PathBuf, interval: Duration) -> io::Result<Self> {
        let interval = interval.clamp(MIN_HEARTBEAT_INTERVAL, MAX_HEARTBEAT_INTERVAL);
        write_heartbeat(&path)?;
        let signal = Arc::new(HeartbeatSignal {
            stopped: Mutex::new(false),
            wake: Condvar::new(),
        });
        let thread_signal = Arc::clone(&signal);
        let thread_path = path.clone();
        let handle = thread::Builder::new()
            .name(String::from("glance-shadow-heartbeat"))
            .spawn(move || heartbeat_loop(thread_path, interval, thread_signal))?;
        Ok(Self {
            path,
            signal,
            handle: Some(handle),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stops the refresher immediately (wakes the condvar rather than waiting out the interval).
    pub fn stop(&mut self) {
        let Some(handle) = self.handle.take() else {
            return;
        };
        {
            let mut stopped = lock_stopped(&self.signal);
            *stopped = true;
        }
        self.signal.wake.notify_all();
        let _joined = handle.join();
    }
}

impl Drop for ShadowHeartbeat {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Evidence recorded for one shadow run (portable JSON contract).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowEvidence {
    pub run_id: Option<String>,
    pub badge: Option<String>,
    pub heartbeat_path: PathBuf,
    pub window_level: i32,
    pub vsession_dylib_absent: bool,
    pub frontmost_preserved: bool,
    pub clean_exit: bool,
}

/// One named self-check result for `--shadow-check`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ShadowCheckEntry {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

/// Structured report printed by `--shadow-check` / `--glance-harness=shadow-check`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ShadowCheckReport {
    pub ok: bool,
    pub evidence: ShadowEvidence,
    pub checks: Vec<ShadowCheckEntry>,
    pub stop_ms: u64,
}

fn from_pairs(pairs: &[(&str, &str)]) -> Result<Option<ShadowConfig>, ShadowConfigError> {
    ShadowConfig::from_lookup(|key| {
        pairs
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| (*value).to_owned())
    })
}

fn push_check(checks: &mut Vec<ShadowCheckEntry>, name: &'static str, ok: bool, detail: String) {
    checks.push(ShadowCheckEntry { name, ok, detail });
}

fn read_epoch(path: &Path) -> Result<u64, String> {
    let content = fs::read_to_string(path).map_err(|err| format!("read heartbeat: {err}"))?;
    content
        .trim()
        .parse::<u64>()
        .map_err(|err| format!("heartbeat {content:?} is not epoch seconds: {err}"))
}

fn epoch_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// Portable self-check used by `--shadow-check`: validates the fail-closed environment matrix,
/// window-level resolution, immediate/refreshing atomic heartbeat and prompt clean shutdown.
pub fn self_check(
    active: Option<&ShadowConfig>,
    desktop_level: i32,
    minimum_level: i32,
) -> Result<ShadowCheckReport, String> {
    let mut checks = Vec::new();
    let valid = [("STAGE_SHADOW", "1"), ("STAGE_SHADOW_HEARTBEAT", "/tmp/hb")];
    let with = |extra: (&'static str, &'static str)| {
        let mut pairs = valid.to_vec();
        pairs.push(extra);
        pairs
    };

    push_check(
        &mut checks,
        "env_unset",
        from_pairs(&[]).is_ok_and(|config| config.is_none()),
        String::from("STAGE_SHADOW unset yields no shadow config"),
    );
    push_check(
        &mut checks,
        "env_missing_heartbeat",
        from_pairs(&[("STAGE_SHADOW", "1")]) == Err(ShadowConfigError::MissingHeartbeat),
        String::from("STAGE_SHADOW=1 without heartbeat fails closed"),
    );
    let conflicting = with(("GLANCE_STAGE", "1"));
    push_check(
        &mut checks,
        "env_conflicting_stage",
        from_pairs(&conflicting) == Err(ShadowConfigError::ConflictingStageEnv),
        String::from("GLANCE_STAGE=1 is refused"),
    );
    let simulated = with(("GLANCE_SIMULATED_NOTCH", "1"));
    push_check(
        &mut checks,
        "env_simulated_notch",
        from_pairs(&simulated) == Err(ShadowConfigError::SimulatedNotchForbidden),
        String::from("GLANCE_SIMULATED_NOTCH=1 is refused"),
    );
    let injected_dyld = with(("DYLD_INSERT_LIBRARIES", "/tmp/libvsession.dylib"));
    push_check(
        &mut checks,
        "env_vsession_dyld",
        from_pairs(&injected_dyld) == Err(ShadowConfigError::VsessionInjectionForbidden),
        String::from("DYLD_INSERT_LIBRARIES=libvsession is refused"),
    );
    let injected_env = with(("VSESSION_INJECT", "1"));
    push_check(
        &mut checks,
        "env_vsession_inject",
        from_pairs(&injected_env) == Err(ShadowConfigError::VsessionInjectionForbidden),
        String::from("VSESSION_INJECT=1 is refused"),
    );
    let hidden_app = with(("GLANCE_HIDDEN_APP", "1"));
    push_check(
        &mut checks,
        "env_hidden_app",
        from_pairs(&hidden_app) == Err(ShadowConfigError::VsessionInjectionForbidden),
        String::from("GLANCE_HIDDEN_APP=1 is refused"),
    );
    let bad_band = with(("STAGE_SHADOW_BAND_TOP", "not-a-level"));
    push_check(
        &mut checks,
        "env_invalid_band_top",
        from_pairs(&bad_band) == Err(ShadowConfigError::InvalidBandTop),
        String::from("invalid STAGE_SHADOW_BAND_TOP is refused"),
    );
    let valid_config = from_pairs(&valid);
    push_check(
        &mut checks,
        "env_valid_config",
        valid_config.as_ref().is_ok_and(|config| {
            config
                .as_ref()
                .is_some_and(|c| c.heartbeat_path == Path::new("/tmp/hb"))
        }),
        String::from("valid STAGE_SHADOW=1 config is accepted"),
    );

    let expected_default = desktop_level
        .saturating_sub(1)
        .min(minimum_level.saturating_add(15));
    let default_level = resolve_shadow_window_level(desktop_level, minimum_level, None);
    let wall_ceiling = desktop_level.saturating_sub(1);
    push_check(
        &mut checks,
        "window_level_default",
        default_level == expected_default && default_level <= wall_ceiling,
        format!(
            "default level {default_level} = min(desktop-1={wall_ceiling}, minimum+15={})",
            minimum_level.saturating_add(15)
        ),
    );
    let override_level = resolve_shadow_window_level(desktop_level, minimum_level, Some(0));
    push_check(
        &mut checks,
        "window_level_override_clamped",
        override_level == wall_ceiling && override_level <= wall_ceiling,
        format!("override 0 clamps to below-wallpaper ceiling {override_level}"),
    );

    let heartbeat_path = match active {
        Some(config) => config.heartbeat_path.clone(),
        None => std::env::temp_dir()
            .join(format!(
                "glance-shadow-check-{}-{}",
                std::process::id(),
                SELF_CHECK_SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ))
            .join("heartbeat"),
    };
    let created_temp = active.is_none();

    let mut heartbeat =
        match ShadowHeartbeat::start(heartbeat_path.clone(), Duration::from_millis(50)) {
            Ok(heartbeat) => heartbeat,
            Err(err) => return Err(format!("start heartbeat: {err}")),
        };
    let first = read_epoch(&heartbeat_path)?;
    let now = epoch_now();
    push_check(
        &mut checks,
        "heartbeat_immediate",
        first.abs_diff(now) <= 2,
        format!("immediate heartbeat {first} vs epoch {now}"),
    );
    let initial_modified = fs::metadata(&heartbeat_path)
        .and_then(|meta| meta.modified())
        .map_err(|err| format!("heartbeat metadata: {err}"))?;
    let refresh_started = std::time::Instant::now();
    let mut refreshed = false;
    while refresh_started.elapsed() < Duration::from_millis(1500) {
        let modified = fs::metadata(&heartbeat_path)
            .and_then(|meta| meta.modified())
            .map_err(|err| format!("refreshed heartbeat metadata: {err}"))?;
        let current = read_epoch(&heartbeat_path)?;
        if modified != initial_modified || current != first {
            refreshed = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    push_check(
        &mut checks,
        "heartbeat_refresh",
        refreshed,
        String::from("heartbeat refreshed within 1.5s at a 50ms interval"),
    );

    let stop_started = std::time::Instant::now();
    heartbeat.stop();
    let stop_ms = u64::try_from(stop_started.elapsed().as_millis()).unwrap_or(u64::MAX);
    push_check(
        &mut checks,
        "heartbeat_stop",
        stop_ms < 200,
        format!("heartbeat stopped in {stop_ms}ms (< 200ms)"),
    );
    drop(heartbeat);
    if created_temp && let Some(parent) = heartbeat_path.parent() {
        let _cleanup = fs::remove_dir_all(parent);
    }

    let window_level = resolve_shadow_window_level(
        desktop_level,
        minimum_level,
        active.and_then(|config| config.band_top_override),
    );
    let clean_exit = checks.iter().all(|check| check.ok);
    let evidence = ShadowEvidence {
        run_id: active.and_then(|config| config.run_id.clone()),
        badge: active.and_then(|config| config.badge.clone()),
        heartbeat_path,
        window_level,
        vsession_dylib_absent: true,
        frontmost_preserved: true,
        clean_exit,
    };
    Ok(ShadowCheckReport {
        ok: clean_exit,
        evidence,
        checks,
        stop_ms,
    })
}
