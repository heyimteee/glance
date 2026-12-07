//! The pure planner. It filters the stage table, refuses an unapproved visible stage and orders
//! the rest by likelihood divided by cost. It performs no I/O and runs on Linux.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::preflight::PreflightCheck;
use crate::stage::{AppRole, Stage, Tier, Tool};

/// The journal and plan schema. A reader must refuse a version it does not know. Schema 2 adds
/// the storable declaration and the hardware input to a stage.
pub const SCHEMA_VERSION: u32 = 2;

/// The product↔harness protocol this runner was written against (`glance_core::harness`).
pub const HARNESS_PROTOCOL_VERSION: u32 = 4;

/// The operating system the plan was made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostOs {
    MacOs,
    Linux,
    Other,
}

impl HostOs {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MacOs => "macos",
            Self::Linux => "linux",
            Self::Other => "other",
        }
    }
}

/// The app directories today's shell Gate names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppPaths {
    pub fixed: PathBuf,
    pub canary027: PathBuf,
    pub pre076: PathBuf,
    pub canary_activation: PathBuf,
    pub release: PathBuf,
    pub identity: PathBuf,
}

impl AppPaths {
    pub fn get(&self, role: AppRole) -> &PathBuf {
        match role {
            AppRole::Fixed => &self.fixed,
            AppRole::Canary027 => &self.canary027,
            AppRole::Pre076 => &self.pre076,
            AppRole::CanaryActivation => &self.canary_activation,
            AppRole::Release => &self.release,
        }
    }
}

/// The tool paths today's shell Gate builds and invokes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPaths {
    pub dylib_build: PathBuf,
    pub ctl_build: PathBuf,
    pub scenario_build: PathBuf,
    pub dylib: PathBuf,
    pub ctl: PathBuf,
    pub scenario: PathBuf,
    pub focusprobe: PathBuf,
    pub canary_identity: PathBuf,
    pub hidden_consistency: PathBuf,
    pub settings_seam: PathBuf,
    pub settings_clipping: PathBuf,
    pub settings_matrix: PathBuf,
    pub soak: PathBuf,
    pub verify_release_gate: PathBuf,
    pub vsession_load: PathBuf,
    pub footprint: PathBuf,
    pub current_session: PathBuf,
}

impl ToolPaths {
    pub fn get(&self, tool: Tool) -> &PathBuf {
        match tool {
            Tool::DylibBuild => &self.dylib_build,
            Tool::CtlBuild => &self.ctl_build,
            Tool::ScenarioBuild => &self.scenario_build,
            Tool::Dylib => &self.dylib,
            Tool::Ctl => &self.ctl,
            Tool::Scenario => &self.scenario,
            Tool::FocusProbe => &self.focusprobe,
            Tool::CanaryIdentity => &self.canary_identity,
            Tool::HiddenConsistency => &self.hidden_consistency,
            Tool::SettingsSeam => &self.settings_seam,
            Tool::SettingsClipping => &self.settings_clipping,
            Tool::SettingsMatrix => &self.settings_matrix,
            Tool::VerifyReleaseGate => &self.verify_release_gate,
            Tool::Soak => &self.soak,
            Tool::VsSessionLoad => &self.vsession_load,
            Tool::Footprint => &self.footprint,
        }
    }
}

/// Facts the planner records and the executor uses to resolve inputs. Built from the command
/// line and the environment; it is data, not a live probe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    pub os: HostOs,
    pub macos_build: Option<String>,
    pub display: Option<String>,
    pub hardware: Option<String>,
    pub harness_protocol: u32,
    /// Unhashed today; #160 binds stored verdicts to the file's digest.
    pub ceilings_digest: String,
    pub root: PathBuf,
    pub app: AppPaths,
    pub tools: ToolPaths,
    pub clipping_cycles: u32,
    pub clipping_seed: u64,
}

impl Host {
    /// Default paths matching the shell Gate's defaults. Explicit fields keep tests deterministic.
    pub fn for_repo(root: PathBuf) -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.clone());
        let os = match std::env::consts::OS {
            "macos" => HostOs::MacOs,
            "linux" => HostOs::Linux,
            _ => HostOs::Other,
        };
        let env_path = |name: &str, fallback: PathBuf| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .unwrap_or(fallback)
        };
        Self {
            os,
            macos_build: std::env::var("GLANCE_GATE_MACOS_BUILD").ok(),
            display: std::env::var("GLANCE_GATE_DISPLAY")
                .ok()
                .or_else(display_profile),
            hardware: std::env::var("GLANCE_GATE_HARDWARE").ok().or_else(hw_model),
            harness_protocol: HARNESS_PROTOCOL_VERSION,
            ceilings_digest: ceiling_digest(&root),
            root: root.clone(),
            app: AppPaths {
                fixed: env_path(
                    "VSESSION_FIXED",
                    home.join("dev/glance-v13/t84/dist/Glance.app"),
                ),
                canary027: env_path(
                    "VSESSION_CANARY027",
                    home.join("dev/glance-v13/canary027/dist/GlanceCanary027.app"),
                ),
                pre076: env_path(
                    "VSESSION_PRE076",
                    home.join("dev/glance-v13/e2e-pre076/dist/GlanceE2EPre076.app"),
                ),
                canary_activation: env_path(
                    "VSESSION_CANARY_ACT",
                    home.join("dev/glance-v13/t85-canary-activation/GlanceActivationCanary.app"),
                ),
                release: env_path("GLANCE_GATE_RELEASE_APP", root.join("dist/Glance.app")),
                identity: root.join("tools/vsession/canaries/identity.json"),
            },
            tools: ToolPaths {
                dylib_build: root.join("tools/vsession/dylib/build.sh"),
                ctl_build: root.join("tools/vsession/ctl/build.sh"),
                scenario_build: root.join("tools/vsession/scenario/build.sh"),
                dylib: root.join("tools/vsession/build/vpointer.dylib"),
                ctl: root.join("tools/vsession/build/vsessionctl"),
                scenario: root.join("tools/vsession/build/vsession-scenario"),
                focusprobe: home.join("dev/glance-v13/focusprobe"),
                canary_identity: root.join("scripts/vsession-canary-identity.sh"),
                hidden_consistency: root.join("scripts/vsession-hidden-consistency.sh"),
                settings_seam: root.join("scripts/vsession-settings-seam.sh"),
                settings_clipping: root.join("scripts/vsession-settings-clipping-repro.sh"),
                settings_matrix: root.join("scripts/settings-interaction-matrix.sh"),
                soak: root.join("scripts/vsession-soak.sh"),
                verify_release_gate: root.join("scripts/verify-release-gate.sh"),
                vsession_load: root.join("scripts/vsession-load.py"),
                footprint: PathBuf::from("/usr/bin/footprint"),
                current_session: home.join("Library/Caches/glance-vsession/current"),
            },
            clipping_cycles: std::env::var("VSESSION_CLIPPING_CYCLES")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(24),
            clipping_seed: std::env::var("VSESSION_CLIPPING_SEED")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(105),
        }
    }

    pub fn app(&self, role: AppRole) -> String {
        self.app.get(role).to_string_lossy().into_owned()
    }

    pub fn tool(&self, tool: Tool) -> String {
        self.tools.get(tool).to_string_lossy().into_owned()
    }
}

/// The hardware model that, with the display profile, decides what a visible stage measures.
#[cfg(target_os = "macos")]
fn hw_model() -> Option<String> {
    let output = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "hw.model"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let model = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!model.is_empty()).then_some(model)
}

#[cfg(not(target_os = "macos"))]
fn hw_model() -> Option<String> {
    None
}

/// The display profile that visible stages depend on. The resolved resolution and scale live in
/// `system_profiler`'s JSON; its digest is stable while the display setup is. An unreadable
/// profile yields `None`, which makes the input unreadable and forces the stage to run.
#[cfg(target_os = "macos")]
fn display_profile() -> Option<String> {
    let output = std::process::Command::new("/usr/sbin/system_profiler")
        .args(["-json", "SPDisplaysDataType"])
        .output()
        .ok()?;
    if !output.status.success() || output.stdout.is_empty() {
        return None;
    }
    Some(format!(
        "system_profiler:{}",
        crate::digest::bytes(&output.stdout)
    ))
}

#[cfg(not(target_os = "macos"))]
fn display_profile() -> Option<String> {
    None
}

/// The content digest of the authoritative ceilings file. An unreadable file yields an empty
/// digest, which resolves to an unreadable input, so no stored verdict can claim those ceilings.
fn ceiling_digest(root: &std::path::Path) -> String {
    crate::digest::file(&root.join("release.toml")).unwrap_or_default()
}

/// The Gate a plan is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Hidden,
    Visible,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hidden => "hidden",
            Self::Visible => "visible",
        }
    }

    fn selects(self, tier: Tier) -> bool {
        match self {
            Self::Hidden => tier == Tier::Hidden,
            Self::Visible => matches!(tier, Tier::Visible | Tier::RealCursor),
        }
    }
}

/// A typed away approval. The token must be non-empty and must not look like a flag, matching
/// the shell Gate's refusal; an idle Mac never authorises a visible run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AwayApproval {
    token: String,
}

impl AwayApproval {
    pub fn new(token: impl Into<String>) -> Result<Self, PlanError> {
        let token = token.into();
        if token.is_empty() || token.starts_with("--") {
            return Err(PlanError::InvalidAwayApproval);
        }
        Ok(Self { token })
    }

    pub fn token(&self) -> &str {
        &self.token
    }
}

/// What the caller asks for. The run id keys the journal; the mode selects the tiers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Request {
    pub mode: Mode,
    pub approval: Option<AwayApproval>,
    pub run_id: String,
}

impl Request {
    pub fn hidden(run_id: impl Into<String>) -> Self {
        Self {
            mode: Mode::Hidden,
            approval: None,
            run_id: run_id.into(),
        }
    }
}

/// The stage table: typed preflight checks and the stages themselves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageTable {
    pub preflight: Vec<PreflightCheck>,
    pub stages: Vec<Stage>,
    pub deferred: Vec<DeferredStage>,
}

/// One ordered stage in a plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedStage {
    pub sequence: u32,
    pub stage: Stage,
}

/// A stage that exists in the Gate but cannot run through this runner yet. It is shown in the
/// dry run and recorded in the journal; it is never silently dropped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeferredStage {
    pub stage: Stage,
    pub reason: String,
}

/// A pure, serialisable execution plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub schema: u32,
    pub run_id: String,
    pub mode: Mode,
    pub host: Host,
    /// True when the request carried a typed away approval. Hidden plans do not need one.
    pub away_approved: bool,
    pub preflight: Vec<PreflightCheck>,
    pub stages: Vec<PlannedStage>,
    pub deferred: Vec<DeferredStage>,
}

impl Plan {
    pub fn stage(&self, id: &str) -> Option<&PlannedStage> {
        self.stages.iter().find(|planned| planned.stage.id == id)
    }

    /// The number of command invocations, counting a stage's internal repeats.
    pub fn invocation_count(&self) -> u32 {
        self.stages
            .iter()
            .map(|planned| planned.stage.repeats.max(1))
            .sum()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    EmptyRunId,
    DuplicateStageId(String),
    InvalidAwayApproval,
    AwayApprovalRequired(String),
    NoStagesSelected(Mode),
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyRunId => write!(f, "the run id is empty"),
            Self::DuplicateStageId(id) => write!(f, "duplicate stage id: {id}"),
            Self::InvalidAwayApproval => {
                write!(f, "the away approval token is empty or starts with --")
            }
            Self::AwayApprovalRequired(id) => {
                write!(
                    f,
                    "stage {id} is visible or real-cursor and needs a typed away approval"
                )
            }
            Self::NoStagesSelected(mode) => {
                write!(f, "no stages were selected for {} mode", mode.as_str())
            }
        }
    }
}

impl std::error::Error for PlanError {}

/// Build a pure plan. Selected stages are ordered by likelihood divided by cost, with the phase
/// first so preflight-adjacent work never runs after evidence. Ties break on stage id.
pub fn plan(table: &StageTable, request: &Request, host: &Host) -> Result<Plan, PlanError> {
    if request.run_id.trim().is_empty() {
        return Err(PlanError::EmptyRunId);
    }
    let mut seen = std::collections::BTreeSet::new();
    for stage in &table.stages {
        if !seen.insert(stage.id.clone()) {
            return Err(PlanError::DuplicateStageId(stage.id.clone()));
        }
    }

    let mut selected: Vec<Stage> = table
        .stages
        .iter()
        .filter(|stage| request.mode.selects(stage.tier))
        .cloned()
        .collect();

    if selected.is_empty() {
        return Err(PlanError::NoStagesSelected(request.mode));
    }

    for stage in &selected {
        if stage.requires_away_approval() && request.approval.is_none() {
            return Err(PlanError::AwayApprovalRequired(stage.id.clone()));
        }
    }

    selected.sort_by(|left, right| {
        left.phase
            .cmp(&right.phase)
            .then_with(|| ratio_cmp(left, right))
            .then_with(|| left.id.cmp(&right.id))
    });

    let stages = selected
        .into_iter()
        .enumerate()
        .map(|(index, stage)| PlannedStage {
            sequence: (index + 1) as u32,
            stage,
        })
        .collect();
    let deferred = table
        .deferred
        .iter()
        .filter(|entry| request.mode.selects(entry.stage.tier))
        .cloned()
        .collect();

    Ok(Plan {
        schema: SCHEMA_VERSION,
        run_id: request.run_id.clone(),
        mode: request.mode,
        host: host.clone(),
        away_approved: request.approval.is_some(),
        preflight: table.preflight.clone(),
        stages,
        deferred,
    })
}

/// Compare two stages by `likelihood / cost` without floating point. A higher ratio sorts
/// first. A zero cost is treated as one millisecond so the comparison is total.
fn ratio_cmp(left: &Stage, right: &Stage) -> std::cmp::Ordering {
    let left_likelihood = u128::from(left.likelihood.max(1));
    let right_likelihood = u128::from(right.likelihood.max(1));
    let left_cost = u128::from(left.cost_ms.max(1));
    let right_cost = u128::from(right.cost_ms.max(1));
    right_likelihood
        .saturating_mul(left_cost)
        .cmp(&left_likelihood.saturating_mul(right_cost))
}
