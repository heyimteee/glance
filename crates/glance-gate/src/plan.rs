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

/// Where the Gate runs. `Console` is the user's own login session (the default). `Stage` is a
/// Stage host: a hidden macOS test session for agents (`GLANCE_STAGE=1`), whose virtual display
/// nobody looks at. A Stage host leaves out the stages that prove a console-only mechanism; see
/// [`crate::catalog::STAGE_HOST_NOT_APPLICABLE`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostProfile {
    Console,
    Stage,
}

fn console_profile() -> HostProfile {
    HostProfile::Console
}

impl HostProfile {
    /// The profile this process runs on: `Stage` only for `GLANCE_STAGE=1`.
    pub fn detect() -> Self {
        if std::env::var_os("GLANCE_STAGE").is_some_and(|value| value == "1") {
            Self::Stage
        } else {
            Self::Console
        }
    }
}

/// Facts the planner records and the executor uses to resolve inputs. Built from the command
/// line and the environment; it is data, not a live probe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    pub os: HostOs,
    /// Console or Stage host. Old journals have no field and are console runs.
    #[serde(default = "console_profile")]
    pub profile: HostProfile,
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
        // Paths are host inputs and may be set explicitly. They have no fallback app: a
        // missing fixed or canary app is an empty path, which the planner refuses.
        let env_path = |name: &str, fallback: PathBuf| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .unwrap_or(fallback)
        };
        Self {
            os,
            profile: HostProfile::detect(),
            // Facts the Gate measures itself. They are never read from an inherited
            // GLANCE_GATE_* variable: a stale override would make `proved` and a run disagree.
            macos_build: sw_vers(),
            display: display_profile(),
            hardware: hw_model(),
            harness_protocol: HARNESS_PROTOCOL_VERSION,
            ceilings_digest: ceiling_digest(&root),
            root: root.clone(),
            app: AppPaths {
                fixed: env_path("VSESSION_FIXED", PathBuf::new()),
                canary027: env_path("VSESSION_CANARY027", PathBuf::new()),
                pre076: env_path("VSESSION_PRE076", PathBuf::new()),
                canary_activation: env_path("VSESSION_CANARY_ACT", PathBuf::new()),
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
                // A Stage host has no hand-placed probe in its home; it uses the repo build
                // (tools/vsession/ctl/build.sh, from tools/vsession/prototype/focusprobe.swift).
                focusprobe: if HostProfile::detect() == HostProfile::Stage {
                    root.join("tools/vsession/build/focusprobe")
                } else {
                    home.join("dev/glance-v13/focusprobe")
                },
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

/// The macOS build, measured here so every command sees the same fact.
#[cfg(target_os = "macos")]
fn sw_vers() -> Option<String> {
    let output = std::process::Command::new("/usr/bin/sw_vers")
        .arg("-buildVersion")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let build = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!build.is_empty()).then_some(build)
}

#[cfg(not(target_os = "macos"))]
fn sw_vers() -> Option<String> {
    None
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
    Away,
    Shadow,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hidden => "hidden",
            Self::Visible => "visible",
            Self::Away => "away",
            Self::Shadow => "shadow",
        }
    }

    fn selects(self, tier: Tier) -> bool {
        match self {
            Self::Hidden => tier == Tier::Hidden,
            Self::Visible => matches!(tier, Tier::Visible | Tier::RealCursor),
            // The away table is built only from away stages; selecting every tier keeps the
            // hidden chain and the real-cursor stages in one prescribed order.
            Self::Away => matches!(
                tier,
                Tier::Headless | Tier::Hidden | Tier::Visible | Tier::RealCursor
            ),
            // The shadow table is a single headless stage that runs the dev harness on the real
            // panel; it selects nothing from the hidden/away tables.
            Self::Shadow => tier == Tier::Headless,
        }
    }
}

/// A typed away approval. It carries the user's own words, the time they said them, and
/// whether they explicitly allowed quitting a running production Glance. The legacy [`new`]
/// constructor exists for the hidden/visible tests of #158; an away plan refuses it because it
/// has no time.
///
/// [`new`]: AwayApproval::new
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwayApproval {
    words: String,
    approved_at_ms: Option<u64>,
    allow_quit_user_glance: bool,
}

impl AwayApproval {
    /// A token-only approval, kept for the hidden/visible planner tests and for callers that
    /// never start an away stage. An away plan refuses it with [`PlanError::ApprovalNeedsTime`].
    pub fn new(words: impl Into<String>) -> Result<Self, PlanError> {
        Self::build(words.into(), None)
    }

    /// The away-mode constructor: the user's words and the time they approved the run.
    pub fn new_at(words: impl Into<String>, approved_at_ms: u64) -> Result<Self, PlanError> {
        if approved_at_ms == 0 {
            return Err(PlanError::ApprovalNeedsTime);
        }
        Self::build(words.into(), Some(approved_at_ms))
    }

    fn build(words: String, approved_at_ms: Option<u64>) -> Result<Self, PlanError> {
        if words.is_empty() || words.starts_with("--") {
            return Err(PlanError::InvalidAwayApproval);
        }
        Ok(Self {
            words,
            approved_at_ms,
            allow_quit_user_glance: false,
        })
    }

    /// The user explicitly allowed quitting a production Glance that is running from
    /// `/Applications`; the runner still quits politely and reopens it afterwards.
    pub fn allowing_quitting_user_glance(mut self) -> Self {
        self.allow_quit_user_glance = true;
        self
    }

    pub fn words(&self) -> &str {
        &self.words
    }

    /// The legacy accessor used by the shell scripts' `--user-approved-away` value.
    pub fn token(&self) -> &str {
        &self.words
    }

    pub fn approved_at_ms(&self) -> Option<u64> {
        self.approved_at_ms
    }

    pub fn allows_quitting_user_glance(&self) -> bool {
        self.allow_quit_user_glance
    }
}

/// A typed approval is valid for 60 minutes from the user's message and may be at most one
/// minute in the future.
pub const APPROVAL_MAX_AGE_MS: u64 = 60 * 60 * 1_000;
pub const APPROVAL_MAX_FUTURE_MS: u64 = 60 * 1_000;

/// Check the approval against an injected wall-clock time. `now_ms` is Unix milliseconds, not
/// the monotonic run clock.
pub fn check_approval_time(approval: &AwayApproval, now_ms: u64) -> Result<(), PlanError> {
    let approved_at = approval
        .approved_at_ms()
        .ok_or(PlanError::ApprovalNeedsTime)?;
    if approved_at > now_ms {
        let ahead = approved_at - now_ms;
        if ahead > APPROVAL_MAX_FUTURE_MS {
            return Err(PlanError::ApprovalInFuture { ahead_ms: ahead });
        }
    } else {
        let age = now_ms - approved_at;
        if age > APPROVAL_MAX_AGE_MS {
            return Err(PlanError::ApprovalStale { age_ms: age });
        }
    }
    Ok(())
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
    /// The exact shared-file change that would remove the deferral. Empty for an old entry that
    /// predates this field.
    #[serde(default)]
    pub change: String,
    /// The stage id this deferred item follows in the prescribed order, when the order matters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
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
    /// The typed approval's words, time and user-app permission, for the journal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<AwayApproval>,
    /// The shared away evidence directory. A resumed run reuses it so the stage keys and the
    /// evidence files are the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_dir: Option<PathBuf>,
    /// Directories the real bundle creates before a stage writes there. The CLI creates every
    /// one before the first stage; the away coverage test compares this list with the real
    /// bundle's tree.
    #[serde(default)]
    pub artifact_dirs: Vec<String>,
    pub preflight: Vec<PreflightCheck>,
    pub stages: Vec<PlannedStage>,
    pub deferred: Vec<DeferredStage>,
    /// The lanes this run actually used. A proof needs one serial lane.
    #[serde(default)]
    pub lanes: u8,
    /// The tools' session-slot capability this run used. A proof needs one slot.
    #[serde(default)]
    pub session_slots: u8,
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
    ApprovalNeedsTime,
    ApprovalStale { age_ms: u64 },
    ApprovalInFuture { ahead_ms: u64 },
    QuietWindowTooShort { seconds: u64, minimum: u64 },
    RealCursorRoundsTooFew { rounds: u32, minimum: u32 },
    Reg154AppRequired,
    MissingApp(String),
    MissingFact(&'static str),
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
            Self::ApprovalNeedsTime => write!(
                f,
                "the away approval must carry non-empty user words and the time they approved"
            ),
            Self::ApprovalStale { age_ms } => write!(
                f,
                "the away approval is {age_ms} ms old; it is valid for at most 60 minutes"
            ),
            Self::ApprovalInFuture { ahead_ms } => write!(
                f,
                "the away approval is {ahead_ms} ms in the future; the clock tolerance is one minute"
            ),
            Self::QuietWindowTooShort { seconds, minimum } => write!(
                f,
                "the quiet window is {seconds} s; the approved floor is {minimum} s"
            ),
            Self::RealCursorRoundsTooFew { rounds, minimum } => write!(
                f,
                "the away run has {rounds} real-cursor rounds; the record needs at least {minimum}"
            ),
            Self::Reg154AppRequired => write!(
                f,
                "the old-build REG-154 rounds need an app: set GLANCE_453E07B_APP and its hash"
            ),
            Self::MissingApp(name) => write!(
                f,
                "the plan needs an app path for {name}; pass --app or set its VSESSION_* variable"
            ),
            Self::MissingFact(name) => write!(f, "the away plan needs {name}"),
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
    if request.mode == Mode::Away {
        match &request.approval {
            Some(approval) if approval.approved_at_ms.is_some() => {}
            _ => return Err(PlanError::ApprovalNeedsTime),
        }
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
        for input in &stage.inputs {
            if let crate::stage::Input::App(role) = input
                && host.app(*role).is_empty()
            {
                return Err(PlanError::MissingApp(role.as_str().to_owned()));
            }
        }
    }

    if request.mode == Mode::Away {
        // The away order is prescribed by the user's run, not by likelihood/cost: the likeliest
        // failure (Settings latency) is first by decision, and the record is written last.
        selected.sort_by(|left, right| {
            left.order
                .unwrap_or(u32::MAX)
                .cmp(&right.order.unwrap_or(u32::MAX))
                .then_with(|| left.id.cmp(&right.id))
        });
    } else {
        selected.sort_by(|left, right| {
            left.phase
                .cmp(&right.phase)
                .then_with(|| ratio_cmp(left, right))
                .then_with(|| left.id.cmp(&right.id))
        });
    }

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
        approval: request.approval.clone(),
        out_dir: None,
        artifact_dirs: Vec::new(),
        preflight: table.preflight.clone(),
        stages,
        deferred,
        lanes: 1,
        session_slots: 1,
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
