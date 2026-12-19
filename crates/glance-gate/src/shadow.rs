//! Native Shadow Phase 2 Section (c): `Mode::Shadow` ceilings, preflight, runner and verdict.
//!
//! Shadow runs the dev-only `glance-harness` in the dev bundle (`com.heyimteee.glance.dev`) on
//! the real console panel without a virtual session or dylib injection. Ceilings are read at run
//! time from `release.toml`; no memory or latency number is hardcoded here.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::digest;
use crate::plan::{Host, StageTable};
use crate::quick::{BuildKind, build_kind};
use crate::stage::{
    Action, AppRole, CommandSpec, Exclusivity, Input, Phase, Resources, Stage, StageGroup,
    Storable, Tier,
};
use crate::verdict::FailureClass;

pub const SHADOW_SCHEMA_VERSION: u32 = 1;
pub const REQUIRED_SHADOW_BUNDLE_ID: &str = "com.heyimteee.glance.dev";
pub const SHADOW_HARNESS_NAME: &str = "glance-harness";
pub const DEFAULT_SHADOW_BADGE: &str = "hidden, not isolated";
pub const DEFAULT_HEARTBEAT_STALE_SECS: f64 = 15.0;
pub const SHADOW_HARNESS_TIMEOUT_SECS: u64 = 300;

pub const FORBIDDEN_SHADOW_ENV: [&str; 6] = [
    "GLANCE_STAGE",
    "GLANCE_SIMULATED_NOTCH",
    "DYLD_INSERT_LIBRARIES",
    "VSESSION_INJECT",
    "GLANCE_HIDDEN_APP",
    "GLANCE_VINJECT",
];

/// `kCGMinimumWindowLevel` on the measured panel (base + 0); the hidden band starts here.
pub const SHADOW_MIN_WINDOW_LEVEL: i64 = -2_147_483_643;
/// `kCGDesktopWindowLevel` on the measured panel (base + 20); Shadow windows sit one below it.
pub const DESKTOP_WINDOW_LEVEL: i64 = -2_147_483_623;
pub const SHADOW_WINDOW_LEVEL: i64 = DESKTOP_WINDOW_LEVEL - 1;

pub const SHADOW_PANEL_WIDTH: u32 = 1_800;
pub const SHADOW_PANEL_HEIGHT: u32 = 1_169;
pub const SHADOW_PANEL_MIN_HZ: f64 = 120.0;
pub const SHADOW_PANEL_SAFE_AREA_TOP: u32 = 38;
pub const SHADOW_PANEL_AUX_LEFT: u32 = 790;
pub const SHADOW_PANEL_AUX_RIGHT: u32 = 790;
pub const SHADOW_PANEL_VISIBLE_HEIGHT: u32 = 1_130;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowError {
    message: String,
}

impl ShadowError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ShadowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ShadowError {}

// ---------------------------------------------------------------------------
// Dynamic release.toml ceilings

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShadowMemoryCeilings {
    pub open_mb: f64,
    pub open_floor_mb: f64,
    pub closed_mb: f64,
    pub closed_floor_mb: f64,
    pub graphics_mb: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShadowLatencyCeilings {
    pub first_switch_ms: f64,
    pub first_switch_drops: u32,
    pub preview_ms: f64,
    pub preview_drops: u32,
    pub first_switch_commit_ms: f64,
    pub standard_switch_ms: f64,
    pub standard_switch_commit_ms: f64,
    pub standard_switch_drops: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShadowCeilings {
    pub memory: ShadowMemoryCeilings,
    pub latency: ShadowLatencyCeilings,
}

impl ShadowCeilings {
    /// Load the required Shadow ceilings from `release.toml` at runtime.
    ///
    /// Uses a minimal strict section/key parser with zero new dependencies. Missing or
    /// unparseable keys fail closed by full key name; no default is ever substituted.
    pub fn load(path: &Path) -> Result<Self, ShadowError> {
        let text = fs::read_to_string(path).map_err(|error| {
            ShadowError::new(format!("read release ceilings {}: {error}", path.display()))
        })?;
        let values = parse_release_toml(&text)?;
        let number = |section: &str, key: &str| -> Result<f64, ShadowError> {
            let full = format!("{section}.{key}");
            let raw = values
                .get(&(section.to_owned(), key.to_owned()))
                .ok_or_else(|| {
                    ShadowError::new(format!("release.toml: missing required key {full}"))
                })?;
            let parsed = raw.parse::<f64>().ok().filter(|value| value.is_finite());
            parsed.ok_or_else(|| {
                ShadowError::new(format!(
                    "release.toml: unparseable key {full}={raw} (expected a number)"
                ))
            })
        };
        let count = |section: &str, key: &str| -> Result<u32, ShadowError> {
            let full = format!("{section}.{key}");
            let raw = values
                .get(&(section.to_owned(), key.to_owned()))
                .ok_or_else(|| {
                    ShadowError::new(format!("release.toml: missing required key {full}"))
                })?;
            raw.parse::<u32>().map_err(|_| {
                ShadowError::new(format!(
                    "release.toml: unparseable key {full}={raw} (expected a non-negative integer)"
                ))
            })
        };
        Ok(Self {
            memory: ShadowMemoryCeilings {
                open_mb: number("settings.memory", "open_mb")?,
                open_floor_mb: number("settings.memory", "open_floor_mb")?,
                closed_mb: number("settings.memory", "closed_mb")?,
                closed_floor_mb: number("settings.memory", "closed_floor_mb")?,
                graphics_mb: number("settings.memory", "graphics_mb")?,
            },
            latency: ShadowLatencyCeilings {
                first_switch_ms: number("settings.latency", "first_switch_ms")?,
                first_switch_drops: count("settings.latency", "first_switch_drops")?,
                preview_ms: number("settings.latency", "preview_ms")?,
                preview_drops: count("settings.latency", "preview_drops")?,
                first_switch_commit_ms: number("settings.latency", "first_switch_commit_ms")?,
                standard_switch_ms: number("settings.latency", "standard_switch_ms")?,
                standard_switch_commit_ms: number("settings.latency", "standard_switch_commit_ms")?,
                standard_switch_drops: count("settings.latency", "standard_switch_drops")?,
            },
        })
    }

    pub fn json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

fn strip_toml_comment(line: &str) -> &str {
    let mut quote = false;
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if quote => escaped = true,
            '"' => quote = !quote,
            '#' if !quote => return &line[..index],
            _ => {}
        }
    }
    line
}

fn parse_release_toml(text: &str) -> Result<BTreeMap<(String, String), String>, ShadowError> {
    let mut section = String::new();
    let mut values = BTreeMap::new();
    for (line_index, raw) in text.lines().enumerate() {
        let line = strip_toml_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let Some(name) = rest.strip_suffix(']') else {
                return Err(ShadowError::new(format!(
                    "release.toml: malformed section at line {}: {raw}",
                    line_index + 1
                )));
            };
            let name = name.trim();
            if name.is_empty() {
                return Err(ShadowError::new(format!(
                    "release.toml: empty section at line {}: {raw}",
                    line_index + 1
                )));
            }
            section = name.to_owned();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(ShadowError::new(format!(
                "release.toml: malformed line {}: {raw}",
                line_index + 1
            )));
        };
        let key = key.trim();
        let value = value.trim();
        if key.is_empty() || value.is_empty() {
            return Err(ShadowError::new(format!(
                "release.toml: malformed key/value at line {}: {raw}",
                line_index + 1
            )));
        }
        values.insert((section.clone(), key.to_owned()), value.to_owned());
    }
    Ok(values)
}

// ---------------------------------------------------------------------------
// Fail-closed preflight

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowApp {
    pub path: PathBuf,
    pub bundle_id: String,
}

/// Validate the Shadow target app and caller environment. Any violation fails closed.
pub fn validate_shadow_preflight(app: &Path) -> Result<ShadowApp, ShadowError> {
    let env: BTreeMap<String, String> = std::env::vars().collect();
    validate_shadow_preflight_with_env(app, &env)
}

/// Environment-injectable form of [`validate_shadow_preflight`], for deterministic tests.
pub fn validate_shadow_preflight_with_env(
    app: &Path,
    env: &BTreeMap<String, String>,
) -> Result<ShadowApp, ShadowError> {
    let applications = Path::new("/Applications");
    let canonical = fs::canonicalize(app).ok();
    if app.starts_with(applications)
        || canonical
            .as_deref()
            .is_some_and(|resolved| resolved.starts_with(applications))
    {
        return Err(ShadowError::new(format!(
            "shadow preflight: app {} is under /Applications (production path refused)",
            app.display()
        )));
    }
    if build_kind(app) == BuildKind::Quick {
        return Err(ShadowError::new(format!(
            "preflight.app.not-quick: {} is marked {}; shadow mode refuses quick builds",
            app.display(),
            crate::quick::BUILD_MARKER_VALUE
        )));
    }
    let plist_path = app.join("Contents/Info.plist");
    let plist = fs::read_to_string(&plist_path).map_err(|error| {
        ShadowError::new(format!(
            "shadow preflight: cannot read {}: {error}",
            plist_path.display()
        ))
    })?;
    let bundle_id = plist_bundle_id(&plist).ok_or_else(|| {
        ShadowError::new(format!(
            "shadow preflight: {} has no CFBundleIdentifier",
            plist_path.display()
        ))
    })?;
    if bundle_id != REQUIRED_SHADOW_BUNDLE_ID {
        return Err(ShadowError::new(format!(
            "shadow preflight: bundle id {bundle_id} is not the dev shadow target \
             {REQUIRED_SHADOW_BUNDLE_ID}"
        )));
    }
    for name in FORBIDDEN_SHADOW_ENV {
        if env.contains_key(name) {
            return Err(ShadowError::new(format!(
                "shadow preflight: forbidden caller environment variable {name} is set"
            )));
        }
    }
    Ok(ShadowApp {
        path: app.to_path_buf(),
        bundle_id,
    })
}

fn plist_bundle_id(text: &str) -> Option<String> {
    let marker = "<key>CFBundleIdentifier</key>";
    let start = text.find(marker)? + marker.len();
    let rest = text[start..].trim_start();
    let value = rest.strip_prefix("<string>")?;
    let end = value.find("</string>")?;
    let id = value[..end].trim();
    (!id.is_empty()).then(|| id.to_owned())
}

// ---------------------------------------------------------------------------
// Process seam

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowLaunch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub out_dir: PathBuf,
    pub heartbeat_path: PathBuf,
    pub run_id: String,
    pub gate_out_path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowExit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub lingering: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShadowRunObservation {
    pub pid: u32,
    pub exit: ShadowExit,
    pub gate_output: String,
    /// Age of the last heartbeat in seconds; `None` means the heartbeat was missing.
    pub heartbeat_age_secs: Option<f64>,
    pub loaded_images: Vec<String>,
}

/// Injectable process operations for the Shadow runner. Tests provide fake observations;
/// production uses [`SystemShadowProcessOps`].
pub trait ShadowProcessOps {
    fn run_shadow(&mut self, launch: &ShadowLaunch) -> Result<ShadowRunObservation, ShadowError>;
}

#[derive(Clone, Debug)]
pub struct ShadowConfig {
    pub root: PathBuf,
    pub app: PathBuf,
    pub out_dir: PathBuf,
    pub run_id: String,
    pub heartbeat_path: Option<PathBuf>,
    pub badge: String,
    pub band_top: Option<String>,
    pub harness_override: Option<PathBuf>,
    pub heartbeat_stale_after_secs: f64,
    pub base_env: Option<BTreeMap<String, String>>,
}

impl ShadowConfig {
    pub fn new(
        root: impl Into<PathBuf>,
        app: impl Into<PathBuf>,
        out_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            root: root.into(),
            app: app.into(),
            out_dir: out_dir.into(),
            run_id: format!("shadow-{}", std::process::id()),
            heartbeat_path: None,
            badge: DEFAULT_SHADOW_BADGE.to_owned(),
            band_top: None,
            harness_override: None,
            heartbeat_stale_after_secs: DEFAULT_HEARTBEAT_STALE_SECS,
            base_env: None,
        }
    }

    pub fn heartbeat_path(&self) -> PathBuf {
        self.heartbeat_path
            .clone()
            .unwrap_or_else(|| self.out_dir.join("shadow.heartbeat"))
    }
}

/// Build the child environment: strip all virtual-session/DYLD/GLANCE and stale STAGE_SHADOW
/// variables, then set only the Shadow contract variables.
pub fn shadow_child_env(
    base_env: &BTreeMap<String, String>,
    run_id: &str,
    heartbeat_path: &Path,
    badge: &str,
    band_top: Option<&str>,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for (key, value) in base_env {
        let forbidden = key.starts_with("VSESSION_")
            || key.starts_with("DYLD_")
            || key.starts_with("GLANCE_")
            || key.starts_with("STAGE_SHADOW")
            || FORBIDDEN_SHADOW_ENV.contains(&key.as_str());
        if !forbidden {
            env.insert(key.clone(), value.clone());
        }
    }
    env.insert("STAGE_SHADOW".to_owned(), "1".to_owned());
    env.insert("STAGE_SHADOW_RUN_ID".to_owned(), run_id.to_owned());
    env.insert(
        "STAGE_SHADOW_HEARTBEAT".to_owned(),
        heartbeat_path.to_string_lossy().into_owned(),
    );
    env.insert("STAGE_SHADOW_BADGE".to_owned(), badge.to_owned());
    if let Some(top) = band_top {
        env.insert("STAGE_SHADOW_BAND_TOP".to_owned(), top.to_owned());
    }
    env
}

pub struct ShadowRunner {
    pub config: ShadowConfig,
    pub ceilings: ShadowCeilings,
    pub app: ShadowApp,
    pub harness: PathBuf,
    pub harness_sha256: String,
}

impl ShadowRunner {
    pub fn new(config: ShadowConfig) -> Result<Self, ShadowError> {
        let ceilings = ShadowCeilings::load(&config.root.join("release.toml"))?;
        let env = config
            .base_env
            .clone()
            .unwrap_or_else(|| std::env::vars().collect());
        let app = validate_shadow_preflight_with_env(&config.app, &env)?;
        let _ = parse_shadow_band_top(config.band_top.as_deref())?;
        let harness = config
            .harness_override
            .clone()
            .unwrap_or_else(|| config.app.join("Contents/MacOS").join(SHADOW_HARNESS_NAME));
        if !harness.is_file() {
            return Err(ShadowError::new(format!(
                "shadow harness binary missing: {}",
                harness.display()
            )));
        }
        let harness_sha256 = digest::file(&harness).ok_or_else(|| {
            ShadowError::new(format!(
                "shadow harness binary unreadable: {}",
                harness.display()
            ))
        })?;
        Ok(Self {
            config,
            ceilings,
            app,
            harness,
            harness_sha256,
        })
    }

    pub fn launch(&self) -> ShadowLaunch {
        let heartbeat_path = self.config.heartbeat_path();
        let base_env = self
            .config
            .base_env
            .clone()
            .unwrap_or_else(|| std::env::vars().collect());
        let env = shadow_child_env(
            &base_env,
            &self.config.run_id,
            &heartbeat_path,
            &self.config.badge,
            self.config.band_top.as_deref(),
        );
        let gate_out_path = self.config.out_dir.join("gate-settings.log");
        ShadowLaunch {
            program: self.harness.clone(),
            args: vec![
                "--glance-harness=gate-settings".to_owned(),
                "--gate-out".to_owned(),
                gate_out_path.to_string_lossy().into_owned(),
                format!("--gate-out={}", gate_out_path.display()),
            ],
            env,
            out_dir: self.config.out_dir.clone(),
            heartbeat_path,
            run_id: self.config.run_id.clone(),
            gate_out_path,
        }
    }

    pub fn run(&self, ops: &mut dyn ShadowProcessOps) -> ShadowReport {
        let launch = self.launch();
        let mut checks: Vec<ShadowCheck> = Vec::new();
        let mut measurements = ShadowMeasurements::default();
        let mut panel = ShadowPanelMeasurement::default();
        let mut pid = 0_u32;
        let mut harness_failed = false;

        match ops.run_shadow(&launch) {
            Err(error) => {
                harness_failed = true;
                checks.push(ShadowCheck::new(
                    "harness.process",
                    false,
                    format!("shadow harness failed to run: {error}"),
                ));
            }
            Ok(observed) => {
                pid = observed.pid;
                let heartbeat_ok = observed.heartbeat_age_secs.is_some_and(|age| {
                    age.is_finite() && age <= self.config.heartbeat_stale_after_secs
                });
                let heartbeat_detail = match observed.heartbeat_age_secs {
                    Some(age) => format!(
                        "age {age:.3}s <= {}s",
                        self.config.heartbeat_stale_after_secs
                    ),
                    None => "heartbeat file missing or unparseable".to_owned(),
                };
                checks.push(ShadowCheck::new(
                    "heartbeat.fresh",
                    heartbeat_ok,
                    heartbeat_detail,
                ));

                let injected: Vec<String> = observed
                    .loaded_images
                    .iter()
                    .filter(|image| {
                        image.contains("libvsession.dylib") || image.contains("vpointer.dylib")
                    })
                    .cloned()
                    .collect();
                let images_ok = injected.is_empty();
                checks.push(ShadowCheck::new(
                    "images.no_injection",
                    images_ok,
                    if images_ok {
                        format!(
                            "{} loaded images; no libvsession.dylib or vpointer.dylib",
                            observed.loaded_images.len()
                        )
                    } else {
                        format!("injected dylib loaded: {}", injected.join(", "))
                    },
                ));

                let clean_exit = observed.exit.code == Some(0)
                    && observed.exit.signal.is_none()
                    && !observed.exit.lingering;
                checks.push(ShadowCheck::new(
                    "process.clean_exit",
                    clean_exit,
                    format!(
                        "exit code={:?} signal={:?} lingering={}",
                        observed.exit.code, observed.exit.signal, observed.exit.lingering
                    ),
                ));

                let parsed = parse_gate_output(&observed.gate_output);
                measurements = parsed.measurements;
                panel = parsed.panel;
                let measurements_present = parsed.saw_measurement;
                checks.push(ShadowCheck::new(
                    "gate.measurements",
                    measurements_present,
                    if measurements_present {
                        "GATE measurement lines parsed".to_owned()
                    } else {
                        "no GATE measurement lines in harness output".to_owned()
                    },
                ));
                harness_failed |=
                    !heartbeat_ok || !images_ok || !clean_exit || !measurements_present;
                checks.extend(self.measurement_checks(&measurements, &panel));
            }
        }
        if checks.is_empty() {
            checks.push(ShadowCheck::new(
                "harness.process",
                false,
                "no shadow observations",
            ));
            harness_failed = true;
        }
        let failed = checks.iter().any(|check| !check.ok);
        let overall = if failed { "fail" } else { "pass" };
        let exit_code = if !failed {
            0
        } else if harness_failed {
            2
        } else {
            1
        };
        let reason = if failed {
            checks
                .iter()
                .filter(|check| !check.ok)
                .map(|check| format!("{}: {}", check.id, check.detail))
                .collect::<Vec<_>>()
                .join("; ")
        } else {
            "all shadow checks passed".to_owned()
        };
        let verdict = ShadowVerdict {
            schema_version: SHADOW_SCHEMA_VERSION,
            overall: overall.to_owned(),
            checks,
            measurements: measurements.json(),
            ceilings: self.ceilings.json(),
            panel: panel.json(),
            app: ShadowAppEvidence {
                path: self.app.path.to_string_lossy().into_owned(),
                bundle_id: self.app.bundle_id.clone(),
                sha256: self.harness_sha256.clone(),
                pid,
            },
            reason,
        };
        let gate_lines = render_gate_lines(&measurements, &panel, &self.ceilings, overall);
        let mut gate_lines = gate_lines;
        if failed {
            let failed_ids = verdict
                .checks
                .iter()
                .filter(|check| !check.ok)
                .map(|check| check.id.as_str())
                .collect::<Vec<_>>()
                .join(",");
            let final_index = gate_lines.len().saturating_sub(1);
            gate_lines.insert(final_index, format!("GATE fail={failed_ids}"));
        }
        let mut report = ShadowReport {
            exit_code,
            verdict,
            gate_lines,
        };
        if let Err(error) = write_shadow_verdict(&self.config.out_dir, &report.verdict) {
            report.exit_code = 2;
            report.verdict.overall = "fail".to_owned();
            let detail = format!("cannot write shadow-verdict.json: {error}");
            report
                .verdict
                .checks
                .push(ShadowCheck::new("verdict.write", false, detail.clone()));
            report.verdict.reason = detail;
            if let Some(last) = report.gate_lines.last_mut() {
                *last = "GATE SHADOW FAIL".to_owned();
            }
        }
        report
    }

    fn measurement_checks(
        &self,
        measurements: &ShadowMeasurements,
        panel: &ShadowPanelMeasurement,
    ) -> Vec<ShadowCheck> {
        let mut checks = Vec::new();
        let memory = &self.ceilings.memory;
        upper_f64(
            &mut checks,
            "memory.open_mb",
            measurements.open_mb,
            memory.open_mb,
            &format!("open_floor_mb={}", memory.open_floor_mb),
        );
        upper_f64(
            &mut checks,
            "memory.closed_mb",
            measurements.closed_mb,
            memory.closed_mb,
            &format!("closed_floor_mb={}", memory.closed_floor_mb),
        );
        upper_f64(
            &mut checks,
            "memory.graphics_mb",
            measurements.graphics_mb,
            memory.graphics_mb,
            "",
        );
        let latency = &self.ceilings.latency;
        upper_f64(
            &mut checks,
            "latency.first_switch_ms",
            measurements.first_switch_ms,
            latency.first_switch_ms,
            "",
        );
        upper_u64(
            &mut checks,
            "latency.first_switch_drops",
            measurements.first_switch_drops,
            u64::from(latency.first_switch_drops),
        );
        upper_f64(
            &mut checks,
            "latency.first_switch_commit_ms",
            measurements.first_switch_commit_ms,
            latency.first_switch_commit_ms,
            "",
        );
        upper_f64(
            &mut checks,
            "latency.preview_ms",
            measurements.preview_ms,
            latency.preview_ms,
            "",
        );
        upper_u64(
            &mut checks,
            "latency.preview_drops",
            measurements.preview_drops,
            u64::from(latency.preview_drops),
        );
        upper_f64(
            &mut checks,
            "latency.standard_switch_ms",
            measurements.standard_switch_ms,
            latency.standard_switch_ms,
            "",
        );
        upper_f64(
            &mut checks,
            "latency.standard_switch_commit_ms",
            measurements.standard_switch_commit_ms,
            latency.standard_switch_commit_ms,
            "",
        );
        upper_u64(
            &mut checks,
            "latency.standard_switch_drops",
            measurements.standard_switch_drops,
            u64::from(latency.standard_switch_drops),
        );

        let upper = shadow_window_level_upper(self.config.band_top.as_deref());
        let window_level_ok = measurements
            .window_level
            .is_some_and(|level| (SHADOW_MIN_WINDOW_LEVEL..=upper).contains(&level));
        checks.push(ShadowCheck::new(
            "window.level",
            window_level_ok,
            format!(
                "measured={:?} allowed={SHADOW_MIN_WINDOW_LEVEL}..={upper}",
                measurements.window_level
            ),
        ));
        checks.push(exact_bool("window.key", measurements.key, false));
        checks.push(exact_bool("window.main", measurements.main, false));
        let frontmost_ok = match (measurements.frontmost_unchanged, &measurements.frontmost) {
            (Some(unchanged), _) => unchanged,
            (None, Some(frontmost)) => {
                !frontmost.contains("com.heyimteee.glance") && !frontmost.contains("Glance Dev")
            }
            (None, None) => false,
        };
        checks.push(ShadowCheck::new(
            "frontmost.unchanged",
            frontmost_ok,
            format!(
                "unchanged={:?} frontmost={:?}",
                measurements.frontmost_unchanged, measurements.frontmost
            ),
        ));

        exact_u32("panel.width", panel.width, SHADOW_PANEL_WIDTH, &mut checks);
        exact_u32(
            "panel.height",
            panel.height,
            SHADOW_PANEL_HEIGHT,
            &mut checks,
        );
        let hz_ok = panel.hz.is_some_and(|hz| hz >= SHADOW_PANEL_MIN_HZ);
        checks.push(ShadowCheck::new(
            "panel.hz",
            hz_ok,
            format!("hz={:?} min={SHADOW_PANEL_MIN_HZ}", panel.hz),
        ));
        exact_u32(
            "panel.safe_area_top",
            panel.safe_area_top,
            SHADOW_PANEL_SAFE_AREA_TOP,
            &mut checks,
        );
        exact_u32(
            "panel.aux_left",
            panel.aux_left,
            SHADOW_PANEL_AUX_LEFT,
            &mut checks,
        );
        exact_u32(
            "panel.aux_right",
            panel.aux_right,
            SHADOW_PANEL_AUX_RIGHT,
            &mut checks,
        );
        exact_u32(
            "panel.visible_height",
            panel.visible_height,
            SHADOW_PANEL_VISIBLE_HEIGHT,
            &mut checks,
        );
        checks
    }
}

fn upper_f64(
    checks: &mut Vec<ShadowCheck>,
    id: &str,
    measured: Option<f64>,
    ceiling: f64,
    extra: &str,
) {
    let (ok, detail) = match measured {
        Some(value) if value.is_finite() => (
            value <= ceiling,
            format!("measured={value} ceiling={ceiling} {extra}")
                .trim_end()
                .to_owned(),
        ),
        Some(value) => (false, format!("measured={value} is not finite")),
        None => (false, format!("measurement missing; ceiling={ceiling}")),
    };
    checks.push(ShadowCheck::new(id, ok, detail));
}

fn upper_u64(checks: &mut Vec<ShadowCheck>, id: &str, measured: Option<u64>, ceiling: u64) {
    let (ok, detail) = match measured {
        Some(value) => (
            value <= ceiling,
            format!("measured={value} ceiling={ceiling}"),
        ),
        None => (false, format!("measurement missing; ceiling={ceiling}")),
    };
    checks.push(ShadowCheck::new(id, ok, detail));
}

fn parse_shadow_band_top(raw: Option<&str>) -> Result<Option<i64>, ShadowError> {
    let Some(value) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let parsed = value.parse::<i64>().map_err(|_| {
        ShadowError::new(format!(
            "shadow preflight: STAGE_SHADOW_BAND_TOP={value} is not an integer"
        ))
    })?;
    if parsed < SHADOW_MIN_WINDOW_LEVEL {
        return Err(ShadowError::new(format!(
            "shadow preflight: STAGE_SHADOW_BAND_TOP={parsed} is below \
             SHADOW_MIN_WINDOW_LEVEL {SHADOW_MIN_WINDOW_LEVEL}"
        )));
    }
    Ok(Some(parsed))
}

fn shadow_window_level_upper(raw: Option<&str>) -> i64 {
    parse_shadow_band_top(raw)
        .ok()
        .flatten()
        .map_or(SHADOW_WINDOW_LEVEL, |parsed| {
            parsed.min(SHADOW_WINDOW_LEVEL)
        })
}

fn exact_bool(id: &str, measured: Option<bool>, expected: bool) -> ShadowCheck {
    match measured {
        Some(value) => ShadowCheck::new(
            id,
            value == expected,
            format!("measured={value} expected={expected}"),
        ),
        None => ShadowCheck::new(
            id,
            false,
            format!("measurement missing; expected={expected}"),
        ),
    }
}

fn exact_u32(id: &str, measured: Option<u32>, expected: u32, checks: &mut Vec<ShadowCheck>) {
    let (ok, detail) = match measured {
        Some(value) => (
            value == expected,
            format!("measured={value} expected={expected}"),
        ),
        None => (false, format!("measurement missing; expected={expected}")),
    };
    checks.push(ShadowCheck::new(id, ok, detail));
}

// ---------------------------------------------------------------------------
// Measurements, parser and verdict

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShadowMeasurements {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_mb: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_mb: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graphics_mb: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_switch_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_switch_drops: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_switch_commit_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_drops: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub standard_switch_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub standard_switch_drops: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub standard_switch_commit_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_level: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frontmost: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frontmost_unchanged: Option<bool>,
}

impl ShadowMeasurements {
    pub fn json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShadowPanelMeasurement {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hz: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub safe_area_top: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aux_left: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aux_right: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visible_height: Option<u32>,
}

impl ShadowPanelMeasurement {
    pub fn json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShadowGateData {
    pub measurements: ShadowMeasurements,
    pub panel: ShadowPanelMeasurement,
    pub saw_measurement: bool,
}

/// Parse `GATE key=value ...` measurement lines from the harness gate log.
///
/// Canonical lines use:
/// `GATE memory_open_mb=..`, `GATE close10_mb=..`, `GATE graphics_mb=..`,
/// `GATE first_switch visible_ms=.. drops=.. commit_ms=..`,
/// `GATE preview visible_ms=.. drops=..`,
/// `GATE standard_switch visible_ms=.. drops=.. commit_ms=..`,
/// `GATE window level=.. key=.. main=.. frontmost=..`,
/// `GATE panel width=.. height=.. hz=.. safe_area_top=.. aux_left=.. aux_right=.. visible_height=..`.
/// Common existing gate-settings aliases and slash/comma encodings are accepted too.
pub fn parse_gate_output(text: &str) -> ShadowGateData {
    let mut data = ShadowGateData::default();
    for raw in text.lines() {
        let line = raw.trim();
        let Some(body) = line.strip_prefix("GATE ") else {
            continue;
        };
        let lower = body.to_ascii_lowercase();
        let words: Vec<&str> = body.split_whitespace().collect();
        let mut keyed: BTreeMap<&str, &str> = BTreeMap::new();
        for word in &words {
            if let Some((key, value)) = word.split_once('=') {
                keyed.insert(key, value);
            }
        }
        let first = words.first().copied().unwrap_or("");

        if let Some(value) = keyed_f64(&keyed, &["memory_open_mb", "open_first_mb", "open_mb"]) {
            data.measurements.open_mb = Some(value);
            data.saw_measurement = true;
        }
        if let Some(value) = keyed_f64(
            &keyed,
            &[
                "close10_mb",
                "memory_closed_mb",
                "close_first_mb",
                "close_mb",
            ],
        ) {
            data.measurements.closed_mb = Some(value);
            data.saw_measurement = true;
        } else if let Some(value) = keyed_f64(&keyed, &["closed_mb"])
            && data.measurements.closed_mb.is_none()
        {
            data.measurements.closed_mb = Some(value);
            data.saw_measurement = true;
        }
        if let Some(value) = keyed_f64(
            &keyed,
            &[
                "open_first_graphics_mb",
                "graphics_max_mb",
                "open_graphics_mb",
                "graphics_mb",
            ],
        ) {
            data.measurements.graphics_mb = Some(value);
            data.saw_measurement = true;
        }

        if let Some(value) = keyed_f64(&keyed, &["first_switch_ms"]) {
            data.measurements.first_switch_ms = Some(value);
            data.saw_measurement = true;
        }
        if let Some(value) = keyed_u64(&keyed, &["first_switch_drops"]) {
            data.measurements.first_switch_drops = Some(value);
            data.saw_measurement = true;
        }
        if let Some(value) = keyed_f64(&keyed, &["first_switch_commit_ms"]) {
            data.measurements.first_switch_commit_ms = Some(value);
            data.saw_measurement = true;
        }
        if let Some(value) = keyed_f64(&keyed, &["preview_ms"]) {
            data.measurements.preview_ms = Some(value);
            data.saw_measurement = true;
        }
        if let Some(value) = keyed_u64(&keyed, &["preview_drops"]) {
            data.measurements.preview_drops = Some(value);
            data.saw_measurement = true;
        }
        if let Some(value) = keyed_f64(&keyed, &["standard_switch_ms"]) {
            data.measurements.standard_switch_ms = Some(value);
            data.saw_measurement = true;
        }
        if let Some(value) = keyed_f64(&keyed, &["standard_switch_commit_ms"]) {
            data.measurements.standard_switch_commit_ms = Some(value);
            data.saw_measurement = true;
        }
        if let Some(value) = keyed_u64(&keyed, &["standard_switch_drops"]) {
            data.measurements.standard_switch_drops = Some(value);
            data.saw_measurement = true;
        }

        let visible = keyed_f64(&keyed, &["visible_ms", "elapsed_ms", "latency_ms", "ms"]);
        let drops = keyed_u64(&keyed, &["drops", "dropped_frames", "frame_gaps", "gaps"]);
        let commit = keyed_f64(&keyed, &["commit_ms"]);
        let is_first = lower.starts_with("first_switch")
            || lower.starts_with("first-switch")
            || lower.contains("first_switch")
            || lower.contains("first-switch");
        let is_standard = lower.starts_with("standard_switch")
            || lower.starts_with("standard-switch")
            || lower.contains("standard_switch")
            || lower.starts_with("switch ");
        let is_preview = lower.starts_with("preview ")
            || lower.starts_with("preview_")
            || lower.starts_with("preview=")
            || lower.contains("preview_ca")
            || lower.contains(" preview=")
            || lower.contains("preview_visible");
        if is_first {
            if let Some(value) = visible {
                data.measurements.first_switch_ms = Some(value);
                data.saw_measurement = true;
            }
            if let Some(value) = drops {
                data.measurements.first_switch_drops = Some(value);
                data.saw_measurement = true;
            }
            if let Some(value) = commit {
                data.measurements.first_switch_commit_ms = Some(value);
                data.saw_measurement = true;
            }
        } else if is_standard {
            if let Some(value) = visible {
                data.measurements.standard_switch_ms = Some(value);
                data.saw_measurement = true;
            }
            if let Some(value) = drops {
                data.measurements.standard_switch_drops = Some(value);
                data.saw_measurement = true;
            }
            if let Some(value) = commit {
                data.measurements.standard_switch_commit_ms = Some(value);
                data.saw_measurement = true;
            }
        } else if is_preview {
            if let Some(value) = visible {
                data.measurements.preview_ms = Some(value);
                data.saw_measurement = true;
            }
            if let Some(value) = drops {
                data.measurements.preview_drops = Some(value);
                data.saw_measurement = true;
            }
        }

        if let Some(value) = keyed_i64(&keyed, &["window_level", "panel_level", "level"]) {
            data.measurements.window_level = Some(value);
            data.saw_measurement = true;
        }
        if let Some(value) = keyed_bool(&keyed, &["key", "is_key"]) {
            data.measurements.key = Some(value);
            data.saw_measurement = true;
        }
        if let Some(value) = keyed_bool(&keyed, &["main", "is_main"]) {
            data.measurements.main = Some(value);
            data.saw_measurement = true;
        }
        if let Some(value) = keyed
            .get("frontmost")
            .or_else(|| keyed.get("frontmost_bundle"))
            .or_else(|| keyed.get("frontmost_app"))
        {
            data.measurements.frontmost = Some((*value).to_owned());
            data.saw_measurement = true;
        }
        if let Some(value) = keyed_bool(&keyed, &["frontmost_unchanged"]) {
            data.measurements.frontmost_unchanged = Some(value);
            data.saw_measurement = true;
        }

        let is_panel = first == "panel"
            || first == "notch"
            || lower.contains("panel")
            || [
                "width",
                "panel_width",
                "height",
                "panel_height",
                "safe_area_top",
                "safe_top",
                "notch_height",
                "panel_safe_area_top",
                "hz",
                "panel_hz",
                "refresh_hz",
                "max_fps",
                "aux_left",
                "aux_top_left",
                "aux_width_left",
                "panel_aux_left",
                "aux_right",
                "aux_top_right",
                "aux_width_right",
                "panel_aux_right",
                "visible_height",
                "panel_visible_height",
                "visible_frame_height",
                "visible_frame",
                "notch",
                "panel_notch",
            ]
            .iter()
            .any(|key| keyed.contains_key(key));
        if is_panel {
            if let Some(value) = keyed_u32(&keyed, &["panel_width", "width"]) {
                data.panel.width = Some(value);
                data.saw_measurement = true;
            }
            if let Some(value) = keyed_u32(&keyed, &["panel_height", "height"]) {
                data.panel.height = Some(value);
                data.saw_measurement = true;
            }
            if let Some(value) = keyed_f64(&keyed, &["panel_hz", "hz", "refresh_hz", "max_fps"]) {
                data.panel.hz = Some(value);
                data.saw_measurement = true;
            }
            if let Some(value) = keyed_u32(
                &keyed,
                &[
                    "safe_area_top",
                    "safe_top",
                    "notch_height",
                    "panel_safe_area_top",
                ],
            ) {
                data.panel.safe_area_top = Some(value);
                data.saw_measurement = true;
            }
            if let Some(value) = keyed_u32(
                &keyed,
                &[
                    "aux_left",
                    "aux_top_left",
                    "aux_width_left",
                    "panel_aux_left",
                ],
            ) {
                data.panel.aux_left = Some(value);
                data.saw_measurement = true;
            }
            if let Some(value) = keyed_u32(
                &keyed,
                &[
                    "aux_right",
                    "aux_top_right",
                    "aux_width_right",
                    "panel_aux_right",
                ],
            ) {
                data.panel.aux_right = Some(value);
                data.saw_measurement = true;
            }
            if let Some(value) = keyed_u32(
                &keyed,
                &[
                    "visible_height",
                    "panel_visible_height",
                    "visible_frame_height",
                ],
            ) {
                data.panel.visible_height = Some(value);
                data.saw_measurement = true;
            }
            if let Some(raw) = keyed.get("notch").or_else(|| keyed.get("panel_notch")) {
                let parts: Vec<&str> = raw.split('/').collect();
                if parts.len() == 3 {
                    if let Ok(top) = parts[0].parse::<u32>() {
                        data.panel.safe_area_top = Some(top);
                        data.saw_measurement = true;
                    }
                    if let Ok(left) = parts[1].parse::<u32>() {
                        data.panel.aux_left = Some(left);
                        data.saw_measurement = true;
                    }
                    if let Ok(right) = parts[2].parse::<u32>() {
                        data.panel.aux_right = Some(right);
                        data.saw_measurement = true;
                    }
                }
            }
            if let Some(raw) = keyed.get("panel")
                && let Some((size, hz)) = raw.split_once('@')
                && let Some((width, height)) = size.split_once('x')
                && let (Ok(width), Ok(height)) = (width.parse::<u32>(), height.parse::<u32>())
            {
                data.panel.width = Some(width);
                data.panel.height = Some(height);
                data.saw_measurement = true;
                if let Ok(hz) = hz.parse::<f64>() {
                    data.panel.hz = Some(hz);
                    data.saw_measurement = true;
                }
            }
            if let Some(raw) = keyed.get("visible_frame") {
                let parts: Vec<&str> = raw.split(',').collect();
                if parts.len() == 4
                    && let Ok(height) = parts[3].parse::<u32>()
                {
                    data.panel.visible_height = Some(height);
                    data.saw_measurement = true;
                }
            }
        }
    }
    data
}

fn keyed_f64(kv: &BTreeMap<&str, &str>, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|key| {
        kv.get(key)
            .and_then(|raw| raw.parse::<f64>().ok())
            .filter(|value| value.is_finite())
    })
}

fn keyed_u64(kv: &BTreeMap<&str, &str>, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .find_map(|key| kv.get(key).and_then(|raw| raw.parse::<u64>().ok()))
}

fn keyed_i64(kv: &BTreeMap<&str, &str>, keys: &[&str]) -> Option<i64> {
    keys.iter()
        .find_map(|key| kv.get(key).and_then(|raw| raw.parse::<i64>().ok()))
}

fn keyed_u32(kv: &BTreeMap<&str, &str>, keys: &[&str]) -> Option<u32> {
    keys.iter().find_map(|key| {
        kv.get(key).and_then(|raw| {
            raw.parse::<u32>().ok().or_else(|| {
                raw.parse::<f64>()
                    .ok()
                    .filter(|v| v.fract() == 0.0)
                    .map(|v| v as u32)
            })
        })
    })
}

fn keyed_bool(kv: &BTreeMap<&str, &str>, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|key| {
        kv.get(key)
            .and_then(|raw| match raw.to_ascii_lowercase().as_str() {
                "true" | "yes" | "1" => Some(true),
                "false" | "no" | "0" => Some(false),
                _ => None,
            })
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowCheck {
    pub id: String,
    pub ok: bool,
    pub detail: String,
}

impl ShadowCheck {
    pub fn new(id: impl Into<String>, ok: bool, detail: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            ok,
            detail: detail.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowAppEvidence {
    pub path: String,
    pub bundle_id: String,
    pub sha256: String,
    pub pid: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShadowVerdict {
    pub schema_version: u32,
    pub overall: String,
    pub checks: Vec<ShadowCheck>,
    pub measurements: Value,
    pub ceilings: Value,
    pub panel: Value,
    pub app: ShadowAppEvidence,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShadowReport {
    pub exit_code: i32,
    pub verdict: ShadowVerdict,
    pub gate_lines: Vec<String>,
}

pub fn verdict_path(out_dir: &Path) -> PathBuf {
    out_dir.join("shadow-verdict.json")
}

pub fn write_shadow_verdict(
    out_dir: &Path,
    verdict: &ShadowVerdict,
) -> Result<PathBuf, ShadowError> {
    fs::create_dir_all(out_dir).map_err(|error| {
        ShadowError::new(format!(
            "create shadow output {}: {error}",
            out_dir.display()
        ))
    })?;
    let path = verdict_path(out_dir);
    let text = serde_json::to_string_pretty(verdict)
        .map_err(|error| ShadowError::new(format!("serialise shadow verdict: {error}")))?;
    fs::write(&path, format!("{text}\n")).map_err(|error| {
        ShadowError::new(format!("write shadow verdict {}: {error}", path.display()))
    })?;
    Ok(path)
}

/// Write a fail-closed preflight/configuration refusal verdict (exit 2).
pub fn preflight_failure_report(out_dir: &Path, app: &Path, reason: &str) -> ShadowReport {
    let verdict = ShadowVerdict {
        schema_version: SHADOW_SCHEMA_VERSION,
        overall: "fail".to_owned(),
        checks: vec![ShadowCheck::new("shadow.preflight", false, reason)],
        measurements: json!({}),
        ceilings: json!({}),
        panel: json!({}),
        app: ShadowAppEvidence {
            path: app.to_string_lossy().into_owned(),
            bundle_id: String::new(),
            sha256: String::new(),
            pid: 0,
        },
        reason: reason.to_owned(),
    };
    let _ignored = write_shadow_verdict(out_dir, &verdict);
    ShadowReport {
        exit_code: 2,
        verdict,
        gate_lines: vec![
            format!("GATE reason=shadow_preflight detail={reason}"),
            "GATE fail=shadow_preflight".to_owned(),
            "GATE SHADOW FAIL".to_owned(),
        ],
    }
}

fn render_gate_lines(
    measurements: &ShadowMeasurements,
    panel: &ShadowPanelMeasurement,
    ceilings: &ShadowCeilings,
    overall: &str,
) -> Vec<String> {
    let num = |value: Option<f64>| value.map_or_else(|| "-".to_owned(), |v| format!("{v}"));
    let count = |value: Option<u64>| value.map_or_else(|| "-".to_owned(), |v| v.to_string());
    let uint = |value: Option<u32>| value.map_or_else(|| "-".to_owned(), |v| v.to_string());
    let mut lines = vec![
        format!(
            "GATE memory_open_mb={} ceiling_mb={} floor_mb={}",
            num(measurements.open_mb),
            ceilings.memory.open_mb,
            ceilings.memory.open_floor_mb
        ),
        format!(
            "GATE close10_mb={} ceiling_mb={} floor_mb={}",
            num(measurements.closed_mb),
            ceilings.memory.closed_mb,
            ceilings.memory.closed_floor_mb
        ),
        format!(
            "GATE graphics_mb={} ceiling_mb={}",
            num(measurements.graphics_mb),
            ceilings.memory.graphics_mb
        ),
        format!(
            "GATE first_switch visible_ms={} drops={} commit_ms={}",
            num(measurements.first_switch_ms),
            count(measurements.first_switch_drops),
            num(measurements.first_switch_commit_ms)
        ),
        format!(
            "GATE preview visible_ms={} drops={}",
            num(measurements.preview_ms),
            count(measurements.preview_drops)
        ),
        format!(
            "GATE standard_switch visible_ms={} drops={} commit_ms={}",
            num(measurements.standard_switch_ms),
            count(measurements.standard_switch_drops),
            num(measurements.standard_switch_commit_ms)
        ),
        format!(
            "GATE window level={} expected_level={} key={:?} main={:?} frontmost={}",
            measurements
                .window_level
                .map_or_else(|| "-".to_owned(), |v| v.to_string()),
            SHADOW_WINDOW_LEVEL,
            measurements.key,
            measurements.main,
            measurements.frontmost.as_deref().unwrap_or("-")
        ),
        format!(
            "GATE panel width={} height={} hz={} safe_area_top={} aux_left={} aux_right={} visible_height={}",
            uint(panel.width),
            uint(panel.height),
            num(panel.hz),
            uint(panel.safe_area_top),
            uint(panel.aux_left),
            uint(panel.aux_right),
            uint(panel.visible_height)
        ),
    ];
    lines.push(if overall == "pass" {
        "GATE SHADOW PASS".to_owned()
    } else {
        "GATE SHADOW FAIL".to_owned()
    });
    lines
}

// ---------------------------------------------------------------------------
// Plan stage representation for Mode::Shadow

pub fn shadow_table(_host: &Host) -> StageTable {
    StageTable {
        preflight: Vec::new(),
        stages: vec![Stage {
            id: "shadow.harness".to_owned(),
            name: "Shadow native glance-harness on the real panel".to_owned(),
            tier: Tier::Headless,
            group: StageGroup::HiddenGate,
            phase: Phase::Normal,
            order: None,
            inputs: vec![Input::App(AppRole::Fixed)],
            resources: Resources::NONE,
            cost_ms: 60_000,
            likelihood: 5,
            exclusivity: Exclusivity::HIDDEN,
            timeout_ms: SHADOW_HARNESS_TIMEOUT_SECS * 1_000,
            repeats: 1,
            starts_session: false,
            proves: "native Shadow mode runs the dev glance-harness on the real panel with no \
                     virtual session or dylib injection, against dynamic release.toml ceilings"
                .to_owned(),
            failure_class: FailureClass::Product,
            exit_classes: Vec::new(),
            covers: Vec::new(),
            optional: false,
            evidence_only: false,
            storable: Storable::Unstorable {
                reason: "Shadow mode is a live real-panel run; it is not stored".to_owned(),
            },
            warn_only: false,
            certification: false,
            allowed_exit_codes: Vec::new(),
            stdout_path: None,
            evidence: vec!["shadow-verdict.json".to_owned()],
            action: Action::Command {
                command: CommandSpec::new(SHADOW_HARNESS_NAME)
                    .arg("--glance-harness=gate-settings"),
            },
        }],
        deferred: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Real process adapter

pub struct SystemShadowProcessOps;

impl ShadowProcessOps for SystemShadowProcessOps {
    fn run_shadow(&mut self, launch: &ShadowLaunch) -> Result<ShadowRunObservation, ShadowError> {
        if std::env::consts::OS != "macos" {
            return Err(ShadowError::new(
                "shadow mode needs the macOS real panel; this host is not macOS",
            ));
        }
        fs::create_dir_all(&launch.out_dir).map_err(|error| {
            ShadowError::new(format!(
                "create shadow output {}: {error}",
                launch.out_dir.display()
            ))
        })?;
        let _ignored = fs::remove_file(&launch.gate_out_path);
        let mut command = Command::new(&launch.program);
        command
            .args(&launch.args)
            .env_clear()
            .envs(&launch.env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = command.spawn().map_err(|error| {
            ShadowError::new(format!(
                "launch shadow harness {}: {error}",
                launch.program.display()
            ))
        })?;
        let pid = child.id();
        let mut loaded_images = Vec::new();
        let mut vmmap_error: Option<String> = None;
        let mut attempt = 0;
        while loaded_images.is_empty() && attempt < 10 {
            match Command::new("/usr/bin/vmmap").arg(pid.to_string()).output() {
                Ok(output) if output.status.success() => {
                    loaded_images = String::from_utf8_lossy(&output.stdout)
                        .lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .map(str::to_owned)
                        .collect();
                    if loaded_images.is_empty() {
                        vmmap_error = Some("vmmap returned an empty image list".to_owned());
                    }
                }
                Ok(output) => {
                    vmmap_error = Some(format!(
                        "vmmap failed: {}",
                        String::from_utf8_lossy(&output.stderr).trim()
                    ));
                }
                Err(error) => vmmap_error = Some(format!("vmmap: {error}")),
            }
            if let Ok(Some(_status)) = child.try_wait() {
                break;
            }
            attempt += 1;
            std::thread::sleep(Duration::from_millis(100));
        }
        let deadline = Instant::now() + Duration::from_secs(SHADOW_HARNESS_TIMEOUT_SECS);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _killed = child.kill();
                        let _waited = child.wait();
                        return Err(ShadowError::new(format!(
                            "shadow harness timed out after {SHADOW_HARNESS_TIMEOUT_SECS}s"
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(error) => {
                    return Err(ShadowError::new(format!("wait shadow harness: {error}")));
                }
            }
        };
        if loaded_images.is_empty() {
            return Err(ShadowError::new(format!(
                "shadow harness image list unavailable: {}",
                vmmap_error.unwrap_or_else(|| "vmmap returned no images".to_owned())
            )));
        }
        let gate_output = fs::read_to_string(&launch.gate_out_path).unwrap_or_default();
        let heartbeat_age_secs = heartbeat_age(&launch.heartbeat_path);
        let lingering = process_alive(pid)?;
        #[cfg(unix)]
        let signal = std::os::unix::process::ExitStatusExt::signal(&status);
        #[cfg(not(unix))]
        let signal = None;
        Ok(ShadowRunObservation {
            pid,
            exit: ShadowExit {
                code: status.code(),
                signal,
                lingering,
            },
            gate_output,
            heartbeat_age_secs,
            loaded_images,
        })
    }
}

fn heartbeat_age(path: &Path) -> Option<f64> {
    let text = fs::read_to_string(path).ok()?;
    let stamp = text.trim().parse::<u64>().ok()?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    Some(now.saturating_sub(stamp) as f64)
}

fn process_alive(pid: u32) -> Result<bool, ShadowError> {
    let output = Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "pid="])
        .output()
        .map_err(|error| ShadowError::new(format!("check lingering pid {pid}: {error}")))?;
    Ok(output.status.success() && !String::from_utf8_lossy(&output.stdout).trim().is_empty())
}
