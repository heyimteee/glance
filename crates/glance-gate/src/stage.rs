//! Stage data and the values a stage uses. A stage is data; the planner only orders and
//! validates it, and the runner only executes it through the [`crate::executor::Executor`]
//! seam.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::verdict::FailureClass;

/// The environment a check runs in (GLOSSARY: Test Tier).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Headless,
    Hidden,
    Visible,
    RealCursor,
    RealDisplayPerf,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Headless => "headless",
            Self::Hidden => "hidden",
            Self::Visible => "visible",
            Self::RealCursor => "real-cursor",
            Self::RealDisplayPerf => "real-display-perf",
        }
    }
}

/// Where a stage came from in today's Gate. The groups let the dry run show the hidden Gate,
/// its soak and the evidence-only memory stage separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageGroup {
    Preflight,
    HiddenGate,
    HiddenSettings,
    Soak,
    HiddenMemory,
    Probe,
    AwayQuiet,
    AwaySettings,
    AwayVisible,
    AwayRealCursor,
    AwayRecord,
    AwayMemory,
}

/// The execution phase. Prepare stages run before the app is touched, evidence stages last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Prepare,
    Normal,
    Epilogue,
    Evidence,
}

/// An app role named by the Gate scripts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppRole {
    Fixed,
    Canary027,
    Pre076,
    CanaryActivation,
    Release,
}

impl AppRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Canary027 => "canary027",
            Self::Pre076 => "pre076",
            Self::CanaryActivation => "canary_activation",
            Self::Release => "release",
        }
    }
}

/// A tool or script whose identity can change a stage's verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    DylibBuild,
    CtlBuild,
    ScenarioBuild,
    Dylib,
    Ctl,
    Scenario,
    FocusProbe,
    VsSessionLoad,
    Footprint,
    CanaryIdentity,
    HiddenConsistency,
    SettingsSeam,
    SettingsClipping,
    SettingsMatrix,
    VerifyReleaseGate,
    Soak,
}

impl Tool {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DylibBuild => "dylib.build",
            Self::CtlBuild => "ctl.build",
            Self::ScenarioBuild => "scenario.build",
            Self::Dylib => "vpointer.dylib",
            Self::Ctl => "vsessionctl",
            Self::Scenario => "vsession-scenario",
            Self::FocusProbe => "focusprobe",
            Self::VsSessionLoad => "vsession-load",
            Self::Footprint => "footprint",
            Self::CanaryIdentity => "canary-identity",
            Self::HiddenConsistency => "hidden-consistency",
            Self::SettingsSeam => "settings-seam",
            Self::SettingsClipping => "settings-clipping",
            Self::SettingsMatrix => "settings-matrix",
            Self::VerifyReleaseGate => "verify-release-gate",
            Self::Soak => "soak",
        }
    }
}

/// Everything that can change a stage's verdict. #160 keys a stored verdict on the resolved
/// values; this ticket only records the typed inputs.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
pub enum Input {
    App(AppRole),
    Tool(Tool),
    Script(String),
    Scenario(String),
    HostOs,
    MacosBuild,
    Display,
    Hardware,
    HarnessProtocol,
    Ceilings,
    /// A named file or bundle outside the source tree: a built peer app, a matrix binary, a
    /// Python helper. The key is stable; the value is its content digest.
    Path {
        key: String,
        path: String,
    },
    /// The whole source tree (tracked plus untracked non-ignored files) for stages that build
    /// their own app or binary from it.
    SourceTree,
    /// rustc, cargo, Swift, Xcode/SDK and python3 versions.
    Toolchain,
    Constant(String),
}

/// One resolved input, recorded in the journal beside the stage verdict.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputValue {
    pub key: String,
    pub value: String,
}

/// A process invocation. A program without a slash is looked up on `PATH`; a program with a
/// slash is relative to the repository root unless absolute.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<String>,
}

impl CommandSpec {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
        }
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(key.into(), value.into());
        self
    }
}

/// What a scenario run must prove. `Pass` is today's fixed build; `Canary` is a known-broken
/// build or configuration whose named checks must fail and whose every other check must pass.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ScenarioExpectation {
    Pass,
    Canary { must_fail: Vec<String> },
}

/// The work a stage performs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Action {
    Command {
        command: CommandSpec,
    },
    Scenario {
        command: CommandSpec,
        scenario: String,
        expectation: ScenarioExpectation,
    },
    /// A pure check over documents the real tools wrote. It starts no process, so it can never
    /// stand in for a tool run; it only reads and judges the tool's own output.
    Check {
        check: ArtifactCheck,
    },
}

impl Action {
    /// The invocation, for a dry run or a coverage comparison. A check has no invocation.
    pub fn command(&self) -> Option<&CommandSpec> {
        match self {
            Self::Command { command } => Some(command),
            Self::Scenario { command, .. } => Some(command),
            Self::Check { .. } => None,
        }
    }

    pub fn command_args(&self) -> &[String] {
        self.command()
            .map(|command| command.args.as_slice())
            .unwrap_or(&[])
    }
}

/// A document check with no side effects. The variants mirror the away bundle's inline checks;
/// each one reads only the file named by the plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ArtifactCheck {
    /// `REAL restored ... cursor_now ... user_windows_unchanged ... user_ok ...`
    RealCursorReport { path: String },
    /// `REAL_SUMMARY runs=... click=... switch=...` from the REG-154 confirmation.
    Reg154Report { path: String },
    /// The front app recorded before the away work is the front app at the end.
    FrontRestored { start: String, end: String },
    /// ADR 0006 §5: hidden Settings memory is deferred to the visible tier.
    HiddenMemoryDeferred { compare: String },
    /// The hidden Settings gate's structural failures are not hidden by a timing warning.
    HiddenSettingsSummary { summary: String, gate_log: String },
    /// The visible Settings gate may report timing as inconclusive when its memory is within
    /// the committed ceilings; that is today's bundle behaviour.
    VisibleSettingsOutcome {
        log: String,
        open_ceiling_mb: String,
        closed_ceiling_mb: String,
    },
    /// `GATE done` is present and every `GATE fail=` is one of the two known from v1.3.4.
    /// Anything else stops the run after this stage.
    SettingsVerdict {
        log: String,
        /// A Stage Host (ADR 0014): timing and absolute-memory failures are evidence there, the
        /// paired A/B (`away.settings.ab`) judges them; structural failures still block. Omitted
        /// from the serialized plan when false, so console plans and keys are unchanged.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        relative_timing: bool,
    },
    /// The visible-vs-hidden comparison keeps hidden memory explicitly deferred to the visible
    /// tier (ADR 0006 section 5).
    SettingsCompareDeferred { path: String },
    /// Every needle is present in the document (the bundle's `grep -q` checks).
    Contains { path: String, needles: Vec<String> },
}

/// One observation from a pure artifact check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckFinding {
    pub id: String,
    pub ok: bool,
    /// The check passed but today's script prints INCONCLUSIVE and continues. The runner
    /// records Warn, never Pass.
    #[serde(default)]
    pub warn: bool,
    pub detail: String,
}

/// What a stage needs to itself while it runs. The session slot is separate: it comes from
/// [`Stage::starts_session`] and the host's slot count, so one slot is the default and a second
/// session stage cannot start until the first stops. A stage with no declaration runs beside any
/// stage that does not share a declared resource.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resources {
    /// Stages a private pasteboard item (the named `vsession` pasteboard is shared by name).
    #[serde(default)]
    pub pasteboard: bool,
    /// Registers or delivers a global hotkey (emulated per process, real at the Carbon tier).
    #[serde(default)]
    pub hotkeys: bool,
    /// Observes or changes the real WindowServer focus, front app or real cursor.
    #[serde(default)]
    pub focus: bool,
    /// Writes the repository's shared `dist/` output.
    #[serde(default)]
    pub dist_output: bool,
    /// Builds through the one shared `CARGO_TARGET_DIR`.
    #[serde(default)]
    pub cargo_build: bool,
    /// Reads the tools' single `current` session pointer or stops by name, so it needs every
    /// session slot until `ScheduleOptions::session_pointers` says the scripts take a run dir.
    #[serde(default)]
    pub single_session: bool,
    /// The repo-owned peer app must be the only one running.
    #[serde(default)]
    pub peer: bool,
}

impl Resources {
    /// A stage that shares nothing exclusive.
    pub const NONE: Self = Self {
        pasteboard: false,
        hotkeys: false,
        focus: false,
        dist_output: false,
        cargo_build: false,
        single_session: false,
        peer: false,
    };

    pub const fn pasteboard(mut self) -> Self {
        self.pasteboard = true;
        self
    }

    pub const fn hotkeys(mut self) -> Self {
        self.hotkeys = true;
        self
    }

    pub const fn focus(mut self) -> Self {
        self.focus = true;
        self
    }

    pub const fn dist_output(mut self) -> Self {
        self.dist_output = true;
        self
    }

    pub const fn cargo_build(mut self) -> Self {
        self.cargo_build = true;
        self
    }

    pub const fn single_session(mut self) -> Self {
        self.single_session = true;
        self
    }

    pub const fn peer(mut self) -> Self {
        self.peer = true;
        self
    }
}

/// One exit code with a class of its own. A tool whose exit code carries the class (the quiet
/// detector's 1 is real user input, 2 is a missing event tap) uses these instead of guessing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitClass {
    pub code: i32,
    pub class: FailureClass,
}

/// One named step of the Gate: data, not code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stage {
    /// Stable id, unique in a stage table.
    pub id: String,
    /// The name printed in the result table.
    pub name: String,
    pub tier: Tier,
    pub group: StageGroup,
    pub phase: Phase,
    /// An explicit sequence for modes whose order is prescribed rather than likelihood-first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<u32>,
    pub inputs: Vec<Input>,
    /// Exclusive resources beyond the session slot. Defaults to none for an old table.
    #[serde(default)]
    pub resources: Resources,
    /// Estimated wall-clock cost in milliseconds. Used only for ordering and display.
    pub cost_ms: u64,
    /// Expected failure likelihood, 1 (unlikely) to 5 (likely). Used only for ordering.
    pub likelihood: u8,
    pub exclusivity: Exclusivity,
    /// How long the stage may run before the runner stops it.
    pub timeout_ms: u64,
    /// How many times the command itself repeats. The soak script owns its own loop.
    pub repeats: u32,
    /// True when the stage may start or stop a virtual-session app.
    pub starts_session: bool,
    /// What running this stage proves.
    pub proves: String,
    /// Which class a non-zero command exit gets. Scenario stages use their typed checks.
    pub failure_class: FailureClass,
    /// Exit codes whose class differs from `failure_class`. Empty means one class for the stage.
    #[serde(default)]
    pub exit_classes: Vec<ExitClass>,
    /// Regression ids this stage covers.
    pub covers: Vec<String>,
    /// A stage that may be absent on the host (the focus probe) is skipped, never passed.
    pub optional: bool,
    /// Hidden memory evidence only: it never certifies and never turns a run into a pass.
    pub evidence_only: bool,
    /// Whether a pass can be reused for the same resolved inputs.
    pub storable: Storable,
    /// Files this stage produced that a later stage or the record reads. A kept pass is only
    /// valid while these still exist with the recorded digest.
    #[serde(default)]
    pub evidence: Vec<String>,
    /// A finding is reported but does not stop the run. Used where today's script warns.
    #[serde(default)]
    pub warn_only: bool,
    /// A stage that writes or verifies the release certification. It is skipped, never passed,
    /// once an earlier stage warned: a warning never ends in a certified pass.
    #[serde(default)]
    pub certification: bool,
    /// Non-zero exits that still count as a completed stage (the comparison's 75 is
    /// "inconclusive", not a failure).
    #[serde(default)]
    pub allowed_exit_codes: Vec<i32>,
    /// The stage's captured stdout is written here before it is judged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout_path: Option<String>,
    pub action: Action,
}

/// Whether a passing run may be reused. Defaults to storable; a stage whose inputs cannot be
/// enumerated says why, so it always runs. An unreadable resolved input also means no stored
/// verdict, but that decision belongs to the resolver, not to the stage table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum Storable {
    Storable,
    Unstorable { reason: String },
}

impl Storable {
    pub fn is_storable(&self) -> bool {
        matches!(self, Self::Storable)
    }
}

/// Which conditions a stage requires exclusively.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exclusivity {
    /// Draws on the real display or moves the real pointer; only with an away approval.
    pub visible: bool,
    /// Uses real HID input; only with an away approval.
    pub real_cursor: bool,
}

impl Exclusivity {
    pub const HIDDEN: Self = Self {
        visible: false,
        real_cursor: false,
    };

    pub const VISIBLE: Self = Self {
        visible: true,
        real_cursor: false,
    };

    pub fn requires_away_approval(self) -> bool {
        self.visible || self.real_cursor
    }
}

/// One named step of the Gate: data, not code.
impl Stage {
    /// A stage that needs the user away cannot be planned without an approval, whatever its
    /// tier label says.
    pub fn requires_away_approval(&self) -> bool {
        self.exclusivity.requires_away_approval()
            || matches!(self.tier, Tier::Visible | Tier::RealCursor)
    }

    /// A stage that must run beside nothing else, decided by type: the visible, real-cursor and
    /// real-display tiers, any stage with an away approval, and the memory groups. Timing and
    /// memory stages are added to this list by their group, never by an id.
    pub fn solo(&self) -> bool {
        self.requires_away_approval()
            || matches!(
                self.tier,
                Tier::Visible | Tier::RealCursor | Tier::RealDisplayPerf
            )
            || matches!(
                self.group,
                StageGroup::HiddenMemory | StageGroup::AwayMemory
            )
    }
}
