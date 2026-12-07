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
    Soak,
    HiddenMemory,
    Probe,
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
    /// Must not share the pasteboard, hotkeys or WindowServer focus with another stage.
    pub serial: bool,
}

impl Exclusivity {
    pub const HIDDEN_SERIAL: Self = Self {
        visible: false,
        real_cursor: false,
        serial: true,
    };

    pub const VISIBLE_SERIAL: Self = Self {
        visible: true,
        real_cursor: false,
        serial: true,
    };

    pub const REAL_CURSOR_SERIAL: Self = Self {
        visible: true,
        real_cursor: true,
        serial: true,
    };

    pub fn requires_away_approval(self) -> bool {
        self.visible || self.real_cursor
    }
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
    pub inputs: Vec<Input>,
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
    /// Regression ids this stage covers.
    pub covers: Vec<String>,
    /// A stage that may be absent on the host (the focus probe) is skipped, never passed.
    pub optional: bool,
    /// Hidden memory evidence only: it never certifies and never turns a run into a pass.
    pub evidence_only: bool,
    /// Whether a pass can be reused for the same resolved inputs. Scripts that build their own
    /// bundles or run helpers declare why their input closure is not enumerated.
    pub storable: Storable,
    pub action: Action,
}

impl Stage {
    /// A stage that needs the user away cannot be planned without an approval, whatever its
    /// tier label says.
    pub fn requires_away_approval(&self) -> bool {
        self.exclusivity.requires_away_approval()
            || matches!(self.tier, Tier::Visible | Tier::RealCursor)
    }
}
