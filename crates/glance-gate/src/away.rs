//! Away mode: the visible/real-cursor path as typed stages, in the order the user approved.
//!
//! Every stage calls an existing script or tool unchanged. The few steps that exist only inside
//! `vsession-away-bundle.sh` are either pure document checks (the bundle's inline `python3`
//! blocks) or typed deferred entries that name the exact shared-file change needed. Nothing
//! here certifies a measurement or invents an invocation the release path does not make.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::clock::Clock;
use crate::executor::Executor;
use crate::guard::Guard;
use crate::journal::{JOURNAL_SCHEMA_VERSION, Journal, JournalEvent, JournalHost};
use crate::plan::{
    AwayApproval, DeferredStage, Host, Mode, Plan, PlanError, Request, StageTable,
    check_approval_time, plan,
};
use crate::run::{Report, RunOptions};
use crate::stage::CheckFinding;
use crate::stage::{
    Action, AppRole, ArtifactCheck, CommandSpec, Exclusivity, ExitClass, Input, Phase, Resources,
    Stage, StageGroup, Storable, Tier, Tool,
};
use crate::user_app::{
    UserGlance, UserGlanceGuard, UserGlancePlan, UserGlanceState, plan_user_glance,
};
use crate::verdict::{FailureClass, StageOutcome, Verdict};

/// The approved floor the away bundle enforces; a shorter window needs the gate-settings change
/// named in the deferred list.
pub const QUIET_FLOOR_SECONDS: u64 = 180;
/// The default from `scripts/vsession-away-bundle.sh`.
pub const DEFAULT_QUIET_SECONDS: u64 = 600;
/// The measured cost of one real-cursor round (238 s / 10).
pub const REAL_CURSOR_ROUND_MS: u64 = 23_800;
/// The measured cost of one old-build REG-154 round (210 s / 6).
pub const REG154_ROUND_MS: u64 = 35_000;
/// The old-build confirmation still uses six rounds in today's bundle.
pub const REG154_ROUNDS: u32 = 6;

const SETTINGS_VISIBLE_MS: u64 = 374_000;
const ORACLE_MS: u64 = 171_000;
const PEER_BUILD_MS: u64 = 3_000;
const PEER_TIE_MS: u64 = 30_000;
const FIDELITY_MS: u64 = 30_000;
const HIDDEN_CHAIN_MS: u64 = 17_000;
const REAL_BUILD_MS: u64 = 10_000;
const HIDDEN_SETTINGS_MS: u64 = 196_000;
const FOCUS_MS: u64 = 1_000;
const CHECK_MS: u64 = 100;
const RECORD_MS: u64 = 1_000;

/// The away switches. Every field defaults to today's behaviour.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwaySettings {
    /// One quiet window per run; today's 600 s.
    pub quiet_seconds: u64,
    /// Today's 10 real-cursor rounds. The spec's proposed value is 3; it is never silent.
    pub real_cursor_rounds: u32,
    /// The proposed removal of the old-build REG-154 rounds; off means run them (today).
    pub remove_old_build_reg154: bool,
    /// The proposed removal of the hidden Settings gate; off means run it (today).
    pub remove_hidden_settings_gate: bool,
    /// Where the bundle's evidence documents are written.
    pub out_dir: PathBuf,
    /// The optional `GLANCE_AB_EVIDENCE` file the compare and record steps accept.
    pub ab_evidence: Option<PathBuf>,
}

impl Default for AwaySettings {
    fn default() -> Self {
        Self {
            quiet_seconds: DEFAULT_QUIET_SECONDS,
            real_cursor_rounds: 10,
            remove_old_build_reg154: false,
            remove_hidden_settings_gate: false,
            out_dir: std::env::temp_dir().join("glance-gate-away"),
            ab_evidence: None,
        }
    }
}

impl AwaySettings {
    pub fn validate(&self) -> Result<(), PlanError> {
        if self.quiet_seconds < QUIET_FLOOR_SECONDS {
            return Err(PlanError::QuietWindowTooShort {
                seconds: self.quiet_seconds,
                minimum: QUIET_FLOOR_SECONDS,
            });
        }
        if self.real_cursor_rounds == 0 {
            return Err(PlanError::RealCursorRoundsZero);
        }
        Ok(())
    }
}

/// The few facts the existing tools need. They are resolved by the caller before the plan, not
/// guessed inside a stage. A dry run may omit them; a real run may not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwayFacts {
    /// The fixed test app's `Contents/Resources/GlanceCommit` (or `unknown`).
    pub app_commit: String,
    /// SHA-256 of the fixed test app's executable.
    pub app_code_sha256: String,
    /// The fixed test app's bundle id.
    pub app_bundle_id: String,
    /// The prebuilt 453e07b app, or None when the bundle would clone/build it.
    pub old_app: Option<PathBuf>,
    pub old_app_bundle_id: String,
    /// SHA-256 of the old app's executable.
    pub old_app_code_sha256: Option<String>,
    /// `release.toml` `settings.memory.open_mb`, as text so the facts stay Eq.
    pub settings_open_mb: String,
    /// `release.toml` `settings.memory.closed_mb`.
    pub settings_closed_mb: String,
}

impl Default for AwayFacts {
    fn default() -> Self {
        Self {
            app_commit: "unknown".to_owned(),
            app_code_sha256: String::new(),
            app_bundle_id: "com.heyimteee.glance.dev".to_owned(),
            old_app: None,
            old_app_bundle_id: "com.heyimteee.glance.dev.e2epre".to_owned(),
            old_app_code_sha256: None,
            settings_open_mb: String::new(),
            settings_closed_mb: String::new(),
        }
    }
}

/// One away request. `require_facts` is false only for a dry run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AwayRequest {
    pub approval: AwayApproval,
    pub settings: AwaySettings,
    pub facts: AwayFacts,
    pub run_id: String,
    pub require_facts: bool,
    /// Injected wall-clock time, Unix milliseconds, for approval freshness.
    pub now_ms: u64,
}

/// One switch as the dry run and the report show it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchState {
    pub id: String,
    /// The check name a reader sees, e.g. `old-build REG-154 rounds`.
    pub check: String,
    /// Today's value.
    pub today: String,
    /// This run's value.
    pub now: String,
    pub switched_off: bool,
    pub reduced: bool,
}

/// The away plan plus the metadata the report needs. The inner [`Plan`] is what `run` executes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwayPlan {
    pub plan: Plan,
    pub approval: AwayApproval,
    pub settings: AwaySettings,
    pub switches: Vec<SwitchState>,
    pub estimate_ms: u64,
    /// The estimated cost of the deferred entries, shown separately; they are not run.
    pub deferred_ms: u64,
}

impl AwayPlan {
    pub fn deferred(&self) -> &[DeferredStage] {
        &self.plan.deferred
    }

    pub fn render_switches(&self) -> String {
        render_switches(&self.switches)
    }
}

/// The switches, in the order the report names them.
pub fn switch_states(settings: &AwaySettings) -> Vec<SwitchState> {
    vec![
        SwitchState {
            id: "old-build-reg154".to_owned(),
            check: "old-build REG-154 rounds".to_owned(),
            today: format!("run {REG154_ROUNDS}"),
            now: if settings.remove_old_build_reg154 {
                "off".to_owned()
            } else {
                format!("run {REG154_ROUNDS}")
            },
            switched_off: settings.remove_old_build_reg154,
            reduced: false,
        },
        SwitchState {
            id: "hidden-settings-gate".to_owned(),
            check: "hidden Settings gate".to_owned(),
            today: "run".to_owned(),
            now: if settings.remove_hidden_settings_gate {
                "off".to_owned()
            } else {
                "run".to_owned()
            },
            switched_off: settings.remove_hidden_settings_gate,
            reduced: false,
        },
        SwitchState {
            id: "real-cursor-rounds".to_owned(),
            check: "real-cursor rounds".to_owned(),
            today: "10".to_owned(),
            now: settings.real_cursor_rounds.to_string(),
            switched_off: false,
            reduced: settings.real_cursor_rounds != 10,
        },
        SwitchState {
            id: "quiet-window".to_owned(),
            check: "quiet window".to_owned(),
            today: format!("{DEFAULT_QUIET_SECONDS} s"),
            now: format!("{} s", settings.quiet_seconds),
            switched_off: false,
            reduced: settings.quiet_seconds < DEFAULT_QUIET_SECONDS,
        },
    ]
}

pub fn switched_off_checks(switches: &[SwitchState]) -> Vec<String> {
    switches
        .iter()
        .filter(|switch| switch.switched_off)
        .map(|switch| switch.check.clone())
        .collect()
}

/// The report and dry-run rendering. A switched-off check is always named, never omitted.
pub fn render_switches(switches: &[SwitchState]) -> String {
    let mut lines = Vec::new();
    for switch in switches {
        let marker = if switch.switched_off {
            "SWITCHED OFF"
        } else if switch.reduced {
            "REDUCED"
        } else {
            "run"
        };
        if switch.switched_off {
            lines.push(format!(
                "SWITCHED OFF: {} (today: {})",
                switch.check, switch.today
            ));
        } else if switch.reduced {
            lines.push(format!(
                "REDUCED: {} {} (today: {})",
                switch.check, switch.now, switch.today
            ));
        } else {
            lines.push(format!("run: {} ({}, today)", switch.check, switch.now));
        }
        let _ = marker;
    }
    if switched_off_checks(switches).is_empty() {
        lines.push("switched off: none (all of today's checks run)".to_owned());
    }
    lines.join("\n")
}

/// Create the shared out directory and every artifact directory the plan declared. The real
/// bundle's own `mkdir -p` lines are the source of this list; a resumed run calls this again,
/// which is idempotent.
pub fn create_artifact_dirs(plan: &Plan) -> std::io::Result<()> {
    if let Some(out) = &plan.out_dir {
        std::fs::create_dir_all(out)?;
    }
    for directory in &plan.artifact_dirs {
        std::fs::create_dir_all(directory)?;
    }
    Ok(())
}

/// Build the away plan. The order is prescribed, not likelihood-first.
pub fn plan_away(host: &Host, request: &AwayRequest) -> Result<AwayPlan, PlanError> {
    request.settings.validate()?;
    if request.require_facts {
        check_approval_time(&request.approval, request.now_ms)?;
    }
    let out = request.settings.out_dir.to_string_lossy().into_owned();
    let mut deferred = Vec::new();

    let mut facts = request.facts.clone();
    let missing = missing_facts(&facts, &request.settings);
    if request.require_facts {
        if missing.contains(&"old app") {
            return Err(PlanError::Reg154AppRequired);
        }
        if let Some(name) = missing.first() {
            return Err(PlanError::MissingFact(name));
        }
    } else {
        for name in &missing {
            let id = format!("away.fact.{}", name.to_lowercase().replace(' ', "-"));
            let stage = synthetic_stage(
                &id,
                &format!("missing fact: {name}"),
                Tier::Visible,
                StageGroup::AwayRecord,
                90,
                0,
                "the dry run names the fact a real away run must resolve",
                Action::Command {
                    command: CommandSpec::new("/bin/true"),
                },
            );
            deferred.push(DeferredStage {
                stage,
                reason: format!("the dry run has no {name}; a real run must resolve it"),
                change: fact_change(name),
                after: None,
            });
        }
        if facts.app_code_sha256.is_empty() {
            facts.app_code_sha256 = "<unset>".to_owned();
        }
        if facts.app_commit.is_empty() {
            facts.app_commit = "<unset>".to_owned();
        }
        if facts.old_app.is_none() {
            facts.old_app = Some(PathBuf::from("<unset>"));
        }
        if facts
            .old_app_code_sha256
            .as_deref()
            .unwrap_or_default()
            .is_empty()
        {
            facts.old_app_code_sha256 = Some("<unset>".to_owned());
        }
    }

    deferred.extend(shared_deferred(&request.settings, &host.root, &out));
    if !request.settings.remove_old_build_reg154 && request.facts.old_app.is_none() {
        deferred.push(DeferredStage {
            stage: synthetic_stage(
                "away.reg154.clone-build",
                "clone and build 453e07b",
                Tier::Visible,
                StageGroup::AwayRealCursor,
                97,
                0,
                "the bundle clones 453e07b and builds the old app when GLANCE_453E07B_APP is unset",
                Action::Command {
                    command: CommandSpec::new("git").args(["clone", "--filter=blob:none"]),
                },
            ),
            reason: "scripts/vsession-away-bundle.sh lines 174-185 clone and build the pre-fix app only when GLANCE_453E07B_APP is empty; the typed runner refuses a real run without the app instead of guessing".to_owned(),
            change: "after v1.3.5, extract the conditional clone/build to scripts/vsession-reg154-build.sh and call it before the REG-154 stage; until then pass --old-app (or GLANCE_453E07B_APP) and --old-app-sha".to_owned(),
            after: Some("away.real.check".to_owned()),
        });
    }
    let stages = away_stages(host, request, &facts, &out);
    let table = StageTable {
        preflight: preflight(host),
        stages,
        deferred,
    };
    let mut plan = plan(
        &table,
        &Request {
            mode: Mode::Away,
            approval: Some(request.approval.clone()),
            run_id: request.run_id.clone(),
        },
        host,
    )?;
    plan.out_dir = Some(request.settings.out_dir.clone());
    // The real bundle's own mkdir -p lines: tools/vsession/build (line 140), current-data
    // (line 142), reg154-data (line 204) and settings-hidden (line 298). A resumed run reuses
    // the out directory, so the directories must exist before the first stage writes there.
    let mut artifact_dirs = vec![
        host.root
            .join("tools/vsession/build")
            .to_string_lossy()
            .into_owned(),
        format!("{out}/current-data"),
        format!("{out}/settings-hidden"),
    ];
    if !request.settings.remove_old_build_reg154 {
        artifact_dirs.push(format!("{out}/reg154-data"));
    }
    plan.artifact_dirs = artifact_dirs;
    let estimate_ms = plan
        .stages
        .iter()
        .map(|planned| planned.stage.cost_ms)
        .sum();
    let deferred_ms = plan.deferred.iter().map(|entry| entry.stage.cost_ms).sum();
    Ok(AwayPlan {
        plan,
        approval: request.approval.clone(),
        settings: request.settings.clone(),
        switches: switch_states(&request.settings),
        estimate_ms,
        deferred_ms,
    })
}

fn missing_facts(facts: &AwayFacts, settings: &AwaySettings) -> Vec<&'static str> {
    let mut missing = Vec::new();
    if facts.app_commit.is_empty() {
        missing.push("app commit");
    }
    if facts.app_code_sha256.is_empty() {
        missing.push("app code sha256");
    }
    if facts.app_bundle_id.is_empty() {
        missing.push("app bundle id");
    }
    if facts.settings_open_mb.is_empty() {
        missing.push("Settings open ceiling");
    }
    if facts.settings_closed_mb.is_empty() {
        missing.push("Settings closed ceiling");
    }
    if !settings.remove_old_build_reg154 {
        if facts.old_app.is_none() {
            missing.push("old app");
        }
        if facts
            .old_app_code_sha256
            .as_deref()
            .unwrap_or_default()
            .is_empty()
        {
            missing.push("old app code sha256");
        }
        if facts.old_app_bundle_id.is_empty() {
            missing.push("old app bundle id");
        }
    }
    missing
}

fn preflight(host: &Host) -> Vec<crate::preflight::PreflightCheck> {
    use crate::preflight::{PreflightFailure, PreflightSpec};
    vec![
        crate::preflight::PreflightCheck {
            id: "away.preflight.current-session".to_owned(),
            description: "refuse an away run with a current virtual session".to_owned(),
            failure: PreflightFailure::Environment,
            spec: PreflightSpec::CurrentSessionAbsent {
                marker: host.tools.current_session.to_string_lossy().into_owned(),
            },
        },
        crate::preflight::PreflightCheck {
            id: "away.preflight.fixed-app".to_owned(),
            description: "the fixed test app exists".to_owned(),
            failure: PreflightFailure::Environment,
            spec: PreflightSpec::PathExists {
                path: host.app.fixed.to_string_lossy().into_owned(),
            },
        },
        crate::preflight::PreflightCheck {
            id: "away.preflight.production-path".to_owned(),
            description: "refuse a fixed app under /Applications".to_owned(),
            failure: PreflightFailure::Environment,
            spec: PreflightSpec::PathPrefixRefused {
                path: host.app.fixed.to_string_lossy().into_owned(),
                prefix: "/Applications/".to_owned(),
            },
        },
        crate::preflight::command_if_missing_check(
            "away.preflight.user-input",
            "build the listen-only user-input detector only when it is absent",
            PreflightFailure::Harness,
            &host
                .root
                .join("tools/vsession/user-input/build/user-input-detect")
                .to_string_lossy(),
            crate::preflight::command(
                &host
                    .root
                    .join("tools/vsession/user-input/build.sh")
                    .to_string_lossy(),
                &[],
            ),
        ),
        crate::preflight::PreflightCheck {
            id: "away.preflight.production-bundle".to_owned(),
            description: "refuse the production bundle id".to_owned(),
            failure: PreflightFailure::Environment,
            spec: PreflightSpec::BundleIdNot {
                app: host.app.fixed.to_string_lossy().into_owned(),
                forbidden: "com.heyimteee.glance".to_owned(),
            },
        },
    ]
}

fn shared_deferred(
    settings: &AwaySettings,
    root: &std::path::Path,
    out: &str,
) -> Vec<DeferredStage> {
    let mut deferred = vec![
        DeferredStage {
            stage: synthetic_stage(
                "away.gate-settings-quiet",
                "gate-settings still waits its own 180 s",
                Tier::Visible,
                StageGroup::AwaySettings,
                91,
                0,
                "gate-settings.sh's own quiet wait is today's behaviour and is not removable here",
                Action::Command {
                    command: CommandSpec::new(root.join("scripts/gate-settings.sh").to_string_lossy().into_owned())
                        .args([
                            "--user-approved-away",
                            "<approval>",
                            "--idle-floor",
                            "180",
                        ]),
                },
            ),
            reason: "scripts/gate-settings.sh lines 39-55 wait for a quiet window before the visible Settings gate, in addition to the runner's one quiet window".to_owned(),
            change: "after v1.3.5, add a `--previously-quiet` / token option to scripts/gate-settings.sh so the runner's quiet window is accepted instead of a second 180 s wait".to_owned(),
            after: Some("away.settings.visible".to_owned()),
        },
        DeferredStage {
            stage: synthetic_stage(
                "away.gate-settings-app-pid",
                "visible gate app pid on a stop",
                Tier::Visible,
                StageGroup::AwaySettings,
                98,
                0,
                "gate-settings.sh launches the test app through `open -W`; a guard stop kills the script, not necessarily the app",
                Action::Command {
                    command: CommandSpec::new(
                        root.join("scripts/gate-settings.sh").to_string_lossy().into_owned(),
                    )
                    .args(["--user-approved-away", "<approval>"]),
                },
            ),
            reason: "scripts/gate-settings.sh lines 249-257 launch the visible test app through LaunchServices and wait; a TERM to the script can leave the test app running, so 'our processes are gone' is not fully true for that one stage".to_owned(),
            change: "after v1.3.5, write the launched app pid to $GLANCE_GATE_APP_PID and trap TERM in scripts/gate-settings.sh so the runner can ask that exact pid to quit; never use a pattern kill".to_owned(),
            after: Some("away.settings.visible".to_owned()),
        },
        DeferredStage {
            stage: synthetic_stage(
                "away.resume-provenance",
                "record cannot name a kept stage's attempt",
                Tier::Hidden,
                StageGroup::AwayRecord,
                101,
                0,
                "a resumed run can keep a measurement from an earlier attempt; the calibration JSON has no field for that",
                Action::Command {
                    command: CommandSpec::new(
                        root.join("scripts/vsession-calibration.py")
                            .to_string_lossy()
                            .into_owned(),
                    )
                    .args(["write"]),
                },
            ),
            reason: "scripts/vsession-calibration.py writes a fixed recorded_by and provenance; it cannot say that a kept Settings or real-cursor measurement came from an earlier attempt".to_owned(),
            change: "after v1.3.5, add `--earlier-attempt RUN_ID` (repeatable) to scripts/vsession-calibration.py write and store it in the record provenance; the typed report already names each kept stage".to_owned(),
            after: Some("away.record.calibration".to_owned()),
        },
        DeferredStage {
            stage: synthetic_stage(
                "away.visible-memory",
                "visible memory stages",
                Tier::Visible,
                StageGroup::AwayMemory,
                92,
                170_000,
                "the visible memory stages need a verify-release-gate.sh entry point that does not repeat the hidden gate and soak",
                Action::Command {
                    command: CommandSpec::new(root.join("scripts/verify-release-gate.sh").to_string_lossy().into_owned())
                        .args(["--final", "--user-approved-away", "<approval>"]),
                },
            ),
            reason: "scripts/verify-release-gate.sh has no memory-only or visible-only entry point; its only visible invocation re-runs the hidden gate and the 10-run soak first".to_owned(),
            change: "after v1.3.5, add `--memory-only --visible` (or a stage selector) to scripts/verify-release-gate.sh and call it here after the calibration record".to_owned(),
            after: Some("away.record.calibration".to_owned()),
        },
        DeferredStage {
            stage: synthetic_stage(
                "away.calibration-evidence",
                "calibration evidence JSON",
                Tier::Hidden,
                StageGroup::AwayRecord,
                99,
                0,
                "the bundle writes calibration-evidence.json from an inline block; the record writer re-parses the raw evidence independently",
                Action::Check {
                    check: ArtifactCheck::Contains {
                        path: format!("{out}/calibration-evidence.json"),
                        needles: vec!["calibration".to_owned()],
                    },
                },
            ),
            reason: "scripts/vsession-away-bundle.sh lines 381-427 build the evidence flags inline; the typed checks are journaled, but the bundle's own JSON artifact is not produced".to_owned(),
            change: "after v1.3.5, extract the inline block to scripts/vsession-calibration-evidence.py and write the JSON from the typed check results; the record writer remains the certifier".to_owned(),
            after: Some("away.record.calibration".to_owned()),
        },
        DeferredStage {
            stage: synthetic_stage(
                "away.real-report-copy",
                "real-input report copy",
                Tier::RealCursor,
                StageGroup::AwayRealCursor,
                100,
                0,
                "the bundle copies /tmp/opencode/glance-real-input-report.txt; the calibration record does not require it",
                Action::Command {
                    command: CommandSpec::new("/bin/cp").args([
                        "/tmp/opencode/glance-real-input-report.txt",
                        &format!("{out}/real-current-report.txt"),
                    ]),
                },
            ),
            reason: "scripts/vsession-away-bundle.sh lines 147 and 209 copy a fixed /tmp path into the evidence directory; a stale or missing file is silently tolerated".to_owned(),
            change: "after v1.3.5, add a --report-out path to scripts/real_input_gate.swift (no new Swift orchestration) and copy that exact file in the typed stage; until then the gate's summary is the evidence".to_owned(),
            after: Some("away.real.current".to_owned()),
        },
        DeferredStage {
            stage: synthetic_stage(
                "away.reg154-identity",
                "REG-154 app identity document",
                Tier::RealCursor,
                StageGroup::AwayRealCursor,
                94,
                0,
                "the bundle writes reg154-app.json and appends REG154_APP to the gate output; the record parser reads the appended line, not the JSON",
                Action::Check {
                    check: ArtifactCheck::Contains {
                        path: format!("{out}/real-reg154.txt"),
                        needles: vec!["REAL_SUMMARY".to_owned()],
                    },
                },
            ),
            reason: "the identity block is inline in scripts/vsession-away-bundle.sh lines 186-201; the typed runner's REG-154 check only reads the gate's own summary".to_owned(),
            change: "after v1.3.5, extract the inline identity block to scripts/vsession-reg154-identity.py and append its REG154_APP line in the typed REG-154 stage".to_owned(),
            after: Some("away.reg154.rounds".to_owned()),
        },
    ];
    if settings.remove_old_build_reg154 {
        deferred.push(DeferredStage {
            stage: synthetic_stage(
                "away.remove.reg154-record",
                "calibration record still expects REG-154 evidence",
                Tier::Hidden,
                StageGroup::AwayRecord,
                95,
                0,
                "a switched-off REG-154 check is named, and the record writer still requires its evidence",
                Action::Command {
                    command: CommandSpec::new(
                        root.join("scripts/vsession-calibration.py")
                            .to_string_lossy()
                            .into_owned(),
                    )
                    .args(["write"]),
                },
            ),
            reason: "scripts/vsession-calibration.py EVIDENCE requires real-reg154.txt and parse_real_reg154; the record write will refuse a run that switched REG-154 off".to_owned(),
            change: "after v1.3.5, add a typed REG-154 switch to scripts/vsession-calibration.py (drop real-reg154.txt from EVIDENCE when the user removes it) before the removal switch can be used for a record".to_owned(),
            after: Some("away.record.calibration".to_owned()),
        });
    }
    if settings.remove_hidden_settings_gate {
        deferred.push(DeferredStage {
            stage: synthetic_stage(
                "away.remove.hidden-settings-record",
                "calibration record still expects hidden Settings evidence",
                Tier::Hidden,
                StageGroup::AwayRecord,
                96,
                0,
                "a switched-off hidden Settings gate is named, and the record writer still requires its evidence",
                Action::Command {
                    command: CommandSpec::new(
                        root.join("scripts/vsession-calibration.py")
                            .to_string_lossy()
                            .into_owned(),
                    )
                    .args(["write"]),
                },
            ),
            reason: "scripts/vsession-calibration.py EVIDENCE requires settings-hidden/gate.log, load.log and summary.json; the record write will refuse a run that switched the hidden gate off".to_owned(),
            change: "after v1.3.5, add a typed hidden-Settings switch to scripts/vsession-calibration.py (drop the settings-hidden evidence when the user removes it) before the removal switch can be used for a record".to_owned(),
            after: Some("away.record.calibration".to_owned()),
        });
    }
    deferred
}

fn away_stages(host: &Host, request: &AwayRequest, facts: &AwayFacts, out: &str) -> Vec<Stage> {
    let settings = &request.settings;
    let words = request.approval.words();
    let fixed = host.app(AppRole::Fixed);
    let peer = host
        .root
        .join("tools/vsession/peer/dist/GlancePeer.app")
        .to_string_lossy()
        .into_owned();
    let ctl = host.tool(Tool::Ctl);
    let scenario = host.tool(Tool::Scenario);
    let exported = exported_env(host, words);
    let mut stages = Vec::new();

    stages.push(
        draft(
            "away.quiet",
            "quiet window (one per run)",
            Tier::Hidden,
            StageGroup::AwayQuiet,
            1,
            settings.quiet_seconds * 1_000,
            5,
            "user HID input is absent for the approved quiet window",
            &[],
            false,
            command_with_env(
                &host
                    .root
                    .join("tools/vsession/user-input/build/user-input-detect")
                    .to_string_lossy(),
                &["--seconds", &settings.quiet_seconds.to_string()],
                &exported,
            ),
        )
        .stdout(Some(format!("{out}/quiet.log")))
        .unstorable("one quiet window per attempt")
        .failure_class(FailureClass::Harness)
        // user_input.swift: 1 is real user input, 2 is a missing event tap.
        .exit_class(1, FailureClass::Environment)
        .timeout(settings.quiet_seconds * 1_000 + 60_000)
        .build(),
    );

    stages.push(
        draft(
            "away.settings.visible",
            "visible Settings gate (latency first)",
            Tier::Visible,
            StageGroup::AwaySettings,
            2,
            SETTINGS_VISIBLE_MS,
            5,
            "the first page switch and every Settings latency check pass on the visible display",
            &[],
            true,
            command_with_env(
                &host.root.join("scripts/gate-settings.sh").to_string_lossy(),
                &["--user-approved-away", words, "--idle-floor", "180"],
                &merged(
                    &exported,
                    &[
                        ("GLANCE_GATE_APP", fixed.clone()),
                        ("GLANCE_GATE_OUT", format!("{out}/settings-visible.log")),
                    ],
                ),
            ),
        )
        .warn_only()
        .timeout(900_000)
        .build(),
    );

    stages.push(check_stage(
        "away.settings.visible.check",
        "visible Settings gate outcome",
        Tier::Visible,
        StageGroup::AwaySettings,
        3,
        "the visible Settings gate either passed timing or its memory is inside the approved ceilings (today's bundle tolerance)",
        ArtifactCheck::VisibleSettingsOutcome {
            log: format!("{out}/settings-visible.log"),
            open_ceiling_mb: facts.settings_open_mb.clone(),
            closed_ceiling_mb: facts.settings_closed_mb.clone(),
        },
        FailureClass::Product,
    ));

    stages.push(focus_stage(
        "away.focus.start",
        "record the front app baseline",
        4,
        &ctl,
        &format!("{out}/focus-start.json"),
        &exported,
        "the front app before any away work is recorded",
    ));
    stages.push(focusprobe_stage(
        "away.focusprobe.start",
        "focus probe before the away stages",
        5,
        &host.tool(Tool::FocusProbe),
        &format!("{out}/focusprobe-start.txt"),
        &exported,
        "the real cursor and front app were left as found before the run",
    ));
    stages.push(
        draft(
            "away.oracle",
            "visible routing oracle",
            Tier::Visible,
            StageGroup::AwayVisible,
            6,
            ORACLE_MS,
            4,
            "the visible routing model agrees with WindowServer on every point",
            &[],
            false,
            command_with_env(
                "python3",
                &[
                    &host
                        .root
                        .join("scripts/vsession-visible-oracle.py")
                        .to_string_lossy(),
                    "--user-approved-away",
                    words,
                ],
                &exported,
            ),
        )
        .stdout(Some(format!("{out}/oracle.txt")))
        .timeout(600_000)
        .build(),
    );

    stages.push(
        draft(
            "away.peer.build",
            "build the repo peer",
            Tier::Hidden,
            StageGroup::AwayVisible,
            7,
            PEER_BUILD_MS,
            2,
            "the repo-owned peer used by the tie and real-cursor steps is current",
            &[],
            false,
            command_with_env(
                &host
                    .root
                    .join("tools/vsession/peer/build.sh")
                    .to_string_lossy(),
                &[],
                &exported,
            ),
        )
        .failure_class(FailureClass::Harness)
        .timeout(120_000)
        .build(),
    );

    stages.push(
        draft(
            "away.peer.tie",
            "peer otherFront tie model",
            Tier::Visible,
            StageGroup::AwayVisible,
            8,
            PEER_TIE_MS,
            3,
            "a real peer activation makes the virtual otherFront tie model true",
            &[],
            false,
            command_with_env(
                "python3",
                &[
                    &host
                        .root
                        .join("scripts/vsession-peer-tie.py")
                        .to_string_lossy(),
                    "--user-approved-away",
                    words,
                ],
                &merged(
                    &exported,
                    &[
                        ("GLANCE_PEER_APP", peer.clone()),
                        ("VSESSION_CTL", ctl.clone()),
                        ("VSESSION_FIXED", fixed.clone()),
                    ],
                ),
            ),
        )
        .stdout(Some(format!("{out}/peer-tie.txt")))
        .warn_only()
        .failure_class(FailureClass::Harness)
        .timeout(600_000)
        .build(),
    );

    stages.push(
        draft(
            "away.fidelity",
            "visible reference vs hidden fidelity",
            Tier::Visible,
            StageGroup::AwayVisible,
            9,
            FIDELITY_MS,
            4,
            "the hidden path matches the visible reference on decisions, regions and geometry",
            &["REG-156", "REG-157"],
            true,
            command_with_env(
                &host
                    .root
                    .join("scripts/vsession-fidelity.sh")
                    .to_string_lossy(),
                &["--user-approved-away", words],
                &exported,
            ),
        )
        .stdout(Some(format!("{out}/fidelity.txt")))
        .timeout(600_000)
        .build(),
    );

    stages.push(
        draft(
            "away.hidden.chain",
            "hidden chained matrix",
            Tier::Hidden,
            StageGroup::AwayVisible,
            10,
            HIDDEN_CHAIN_MS,
            2,
            "the hidden matrix is the functional reference for the real-cursor comparison",
            &[],
            true,
            command_with_env(
                &scenario,
                &[
                    "chain",
                    "--app",
                    &fixed,
                    "--activation-debug",
                    "immediate",
                    "--id",
                    "away-hidden-chain",
                ],
                &exported,
            ),
        )
        .stdout(Some(format!("{out}/hidden-chain.json")))
        .warn_only()
        .timeout(300_000)
        .build(),
    );

    stages.push(
        draft(
            "away.real.build",
            "build the real-input gate",
            Tier::Hidden,
            StageGroup::AwayRealCursor,
            11,
            REAL_BUILD_MS,
            2,
            "the real-input gate is compiled from this checkout",
            &[],
            false,
            command_with_env(
                "/usr/bin/xcrun",
                &[
                    "swiftc",
                    "-O",
                    &host
                        .root
                        .join("scripts/real_input_gate.swift")
                        .to_string_lossy(),
                    "-o",
                    &format!("{out}/real-input-gate"),
                ],
                &exported,
            ),
        )
        .failure_class(FailureClass::Harness)
        .timeout(300_000)
        .build(),
    );

    stages.push(
        draft(
            "away.real.install",
            "install the real-input gate for the calibration key",
            Tier::Hidden,
            StageGroup::AwayRealCursor,
            12,
            1_000,
            2,
            "the calibration key hashes the same real-input gate binary this run used",
            &[],
            false,
            command_with_env(
                "/bin/cp",
                &[
                    &format!("{out}/real-input-gate"),
                    &host
                        .root
                        .join("tools/vsession/build/real-input-gate")
                        .to_string_lossy(),
                ],
                &exported,
            ),
        )
        .failure_class(FailureClass::Harness)
        .build(),
    );

    let rounds = settings.real_cursor_rounds.to_string();
    stages.push(draft(
        "away.real.current",
        &format!("real-cursor current build ({rounds} runs)"),
        Tier::RealCursor,
        StageGroup::AwayRealCursor,
        13,
        u64::from(settings.real_cursor_rounds) * REAL_CURSOR_ROUND_MS,
        5,
        "the real HID path matches the hidden matrix on every compared step and restores the cursor",
        &["REG-159"],
        false,
        command_with_env(
            &format!("{out}/real-input-gate"),
            &["--user-approved-away", words, &rounds],
            &merged(
                &exported,
                &[
                    ("GLANCE_DATA_DIR", format!("{out}/current-data")),
                    ("GLANCE_REAL_INPUT_APP", fixed.clone()),
                    ("GLANCE_REAL_INPUT_PEER_APP", peer.clone()),
                    (
                        "GLANCE_REAL_INPUT_BUNDLE_ID",
                        facts.app_bundle_id.clone(),
                    ),
                    (
                        "GLANCE_REAL_INPUT_BUILD_ID",
                        facts.app_code_sha256.clone(),
                    ),
                ],
            ),
        ),
    )
    .stdout(Some(format!("{out}/real-current.txt")))
    .timeout(120_000 + u64::from(settings.real_cursor_rounds) * 60_000)
    .build());

    stages.push(check_stage(
        "away.real.check",
        "real-cursor cursor and user-window check",
        Tier::RealCursor,
        StageGroup::AwayRealCursor,
        14,
        "the real gate restored the cursor within one pixel and changed no user window",
        ArtifactCheck::RealCursorReport {
            path: format!("{out}/real-current.txt"),
        },
        FailureClass::Harness,
    ));

    if !settings.remove_old_build_reg154 {
        let old_app = facts
            .old_app
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|| "<unset>".to_owned());
        let old_sha = facts
            .old_app_code_sha256
            .clone()
            .unwrap_or_else(|| "<unset>".to_owned());
        stages.push(draft(
            "away.reg154.rounds",
            &format!("old-build REG-154 rounds ({REG154_ROUNDS})"),
            Tier::RealCursor,
            StageGroup::AwayRealCursor,
            15,
            u64::from(REG154_ROUNDS) * REG154_ROUND_MS,
            3,
            "the real-HID cold click is observed on the pre-fix build (confirmation, not expected red)",
            &["REG-154"],
            false,
            command_with_env(
                &format!("{out}/real-input-gate"),
                &[
                    "--user-approved-away",
                    words,
                    &REG154_ROUNDS.to_string(),
                ],
                &merged(
                    &exported,
                    &[
                        ("GLANCE_DATA_DIR", format!("{out}/reg154-data")),
                        ("GLANCE_REAL_INPUT_APP", old_app),
                        ("GLANCE_REAL_INPUT_PEER_APP", peer.clone()),
                        (
                            "GLANCE_REAL_INPUT_BUNDLE_ID",
                            facts.old_app_bundle_id.clone(),
                        ),
                        ("GLANCE_REAL_INPUT_BUILD_ID", old_sha),
                    ],
                ),
            ),
        )
        .stdout(Some(format!("{out}/real-reg154.txt")))
        .timeout(120_000 + u64::from(REG154_ROUNDS) * 60_000)
        .build());

        stages.push(check_stage(
            "away.reg154.check",
            "REG-154 real-HID confirmation",
            Tier::RealCursor,
            StageGroup::AwayRealCursor,
            16,
            "the old-build gate observed at least one real-HID run",
            ArtifactCheck::Reg154Report {
                path: format!("{out}/real-reg154.txt"),
            },
            FailureClass::Product,
        ));
    }

    if !settings.remove_hidden_settings_gate {
        stages.push(draft(
            "away.settings.hidden",
            "hidden Settings gate",
            Tier::Hidden,
            StageGroup::AwaySettings,
            17,
            HIDDEN_SETTINGS_MS,
            3,
            "hidden Settings measures the same build; its memory stays deferred to the visible tier",
            &["REG-187"],
            true,
            command_with_env(
                &host.root.join("scripts/gate-settings.sh").to_string_lossy(),
                &["--hidden"],
                &merged(
                    &exported,
                    &[
                        ("GLANCE_GATE_APP", fixed.clone()),
                        ("GLANCE_HIDDEN_APP", fixed.clone()),
                        ("GLANCE_GATE_ARTIFACTS", format!("{out}/settings-hidden")),
                        ("GLANCE_GATE_OUT", format!("{out}/settings-hidden/gate.log")),
                    ],
                ),
            ),
        )
        .warn_only()
        .timeout(900_000)
        .build());

        stages.push(check_stage(
            "away.settings.hidden.check",
            "hidden Settings structural result",
            Tier::Hidden,
            StageGroup::AwaySettings,
            18,
            "a hidden Settings structural failure is never swallowed by the timing warning",
            ArtifactCheck::HiddenSettingsSummary {
                summary: format!("{out}/settings-hidden/summary.json"),
                gate_log: format!("{out}/settings-hidden/gate.log"),
            },
            FailureClass::Harness,
        ));
    }

    stages.push(
        draft(
            "away.settings.compare",
            "visible vs hidden Settings comparison",
            Tier::Hidden,
            StageGroup::AwaySettings,
            if settings.remove_hidden_settings_gate {
                17
            } else {
                19
            },
            1_000,
            4,
            "every deterministic Settings row agrees between the visible and hidden measurements",
            &[],
            false,
            command_with_env(
                "python3",
                &[
                    &host
                        .root
                        .join("scripts/vsession-settings-compare.py")
                        .to_string_lossy(),
                    "--visible",
                    &format!("{out}/settings-visible.log"),
                    "--hidden",
                    &format!("{out}/settings-hidden/gate.log"),
                    "--hidden-load",
                    &format!("{out}/settings-hidden/load.log"),
                    "--hidden-summary",
                    &format!("{out}/settings-hidden/summary.json"),
                    "--out",
                    &format!("{out}/settings-compare.json"),
                ],
                &exported,
            ),
        )
        .allowed_exit_codes(vec![75])
        .timeout(120_000)
        .build(),
    );

    stages.push(check_stage(
        "away.settings.memory",
        "hidden memory stays deferred to visible",
        Tier::Hidden,
        StageGroup::AwaySettings,
        if settings.remove_hidden_settings_gate {
            18
        } else {
            20
        },
        "ADR 0006 §5: hidden Settings memory is reported as deferred, never certified",
        ArtifactCheck::HiddenMemoryDeferred {
            compare: format!("{out}/settings-compare.json"),
        },
        FailureClass::Harness,
    ));

    let after_compare = if settings.remove_hidden_settings_gate {
        17
    } else {
        19
    };
    stages.push(focusprobe_stage(
        "away.focusprobe.mid",
        "focus probe after the Settings comparison",
        after_compare + 2,
        &host.tool(Tool::FocusProbe),
        &format!("{out}/focusprobe-mid.txt"),
        &exported,
        "the real cursor and front app were left as found after the compare",
    ));
    stages.push(focus_stage(
        "away.focus.end",
        "record the end front app",
        after_compare + 3,
        &ctl,
        &format!("{out}/focus-end.json"),
        &exported,
        "the front app at the end is recorded for the baseline check",
    ));
    stages.push(focusprobe_stage(
        "away.focusprobe.end",
        "focus probe after the away stages",
        after_compare + 4,
        &host.tool(Tool::FocusProbe),
        &format!("{out}/focusprobe-end.txt"),
        &exported,
        "the real cursor and front app were left as found after the run",
    ));
    stages.push(check_stage(
        "away.front.check",
        "front app baseline restored",
        Tier::Hidden,
        StageGroup::AwayVisible,
        after_compare + 5,
        "the front app recorded at the start is the front app at the end",
        ArtifactCheck::FrontRestored {
            start: format!("{out}/focus-start.json"),
            end: format!("{out}/focus-end.json"),
        },
        FailureClass::Harness,
    ));

    stages.push(check_stage(
        "away.current.check",
        "current real-cursor report is present",
        Tier::Hidden,
        StageGroup::AwayRealCursor,
        after_compare + 6,
        "the current real-cursor report has a summary and the recorded front app",
        ArtifactCheck::Contains {
            path: format!("{out}/real-current.txt"),
            needles: vec!["REAL_SUMMARY".to_owned(), "front=".to_owned()],
        },
        FailureClass::Harness,
    ));

    stages.push(
        draft(
            "away.record.calibration",
            "one-time calibration record",
            Tier::Hidden,
            StageGroup::AwayRecord,
            after_compare + 7,
            RECORD_MS,
            3,
            "the environment-bound calibration record is written from this run's evidence",
            &[],
            false,
            command_with_env(
                "python3",
                &[
                    &host
                        .root
                        .join("scripts/vsession-calibration.py")
                        .to_string_lossy(),
                    "write",
                    "--root",
                    &host.root.to_string_lossy(),
                    "--run-dir",
                    out,
                    "--app-commit",
                    &facts.app_commit,
                    "--app-code-sha256",
                    &facts.app_code_sha256,
                ],
                &exported,
            ),
        )
        .unstorable("writes the release record; always re-run")
        .timeout(120_000)
        .build(),
    );

    for stage in &mut stages {
        match stage.id.as_str() {
            "away.peer.build" => {
                stage.inputs.push(Input::SourceTree);
                stage.inputs.push(Input::Toolchain);
            }
            "away.real.build" => {
                stage.inputs.push(Input::SourceTree);
                stage.inputs.push(Input::Toolchain);
                stage
                    .inputs
                    .push(Input::Script("scripts/real_input_gate.swift".to_owned()));
            }
            "away.real.current" | "away.reg154.rounds" => {
                stage
                    .inputs
                    .push(Input::Script("scripts/real_input_gate.swift".to_owned()));
                stage.inputs.push(Input::Toolchain);
            }
            "away.real.install" => {
                stage.storable = Storable::Unstorable {
                    reason: "copies the freshly built gate; cheap to rerun".to_owned(),
                };
            }
            _ => {}
        }
        if let Some(path) = &stage.stdout_path {
            stage.evidence.push(path.clone());
        }
        match stage.id.as_str() {
            "away.settings.visible" => {
                stage.evidence.push(format!("{out}/settings-visible.log"));
            }
            "away.settings.hidden" => {
                stage
                    .evidence
                    .push(format!("{out}/settings-hidden/gate.log"));
                stage
                    .evidence
                    .push(format!("{out}/settings-hidden/summary.json"));
                stage
                    .evidence
                    .push(format!("{out}/settings-hidden/load.log"));
            }
            "away.settings.compare" => {
                stage.evidence.push(format!("{out}/settings-compare.json"));
            }
            "away.real.build" => {
                stage.evidence.push(format!("{out}/real-input-gate"));
            }
            "away.real.install" => {
                stage.evidence.push(
                    host.root
                        .join("tools/vsession/build/real-input-gate")
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            _ => {}
        }
        stage.evidence.sort();
        stage.evidence.dedup();
    }

    if let Some(ab) = &settings.ab_evidence {
        if let Some(stage) = stages
            .iter_mut()
            .find(|stage| stage.id == "away.settings.hidden")
            && let Action::Command { command } = &mut stage.action
        {
            command.env.insert(
                "GLANCE_AB_EVIDENCE".to_owned(),
                ab.to_string_lossy().into_owned(),
            );
        }
        for id in ["away.settings.compare", "away.record.calibration"] {
            if let Some(stage) = stages.iter_mut().find(|stage| stage.id == id)
                && let Action::Command { command } = &mut stage.action
            {
                command.args.push("--ab-evidence".to_owned());
                command.args.push(ab.to_string_lossy().into_owned());
            }
        }
    }

    let setting_inputs = vec![
        Input::Constant(format!("away.quiet_seconds={}", settings.quiet_seconds)),
        Input::Constant(format!(
            "away.real_cursor_rounds={}",
            settings.real_cursor_rounds
        )),
        Input::Constant(format!(
            "away.remove_old_build_reg154={}",
            settings.remove_old_build_reg154
        )),
        Input::Constant(format!(
            "away.remove_hidden_settings_gate={}",
            settings.remove_hidden_settings_gate
        )),
        Input::Constant(format!("away.settings_open_mb={}", facts.settings_open_mb)),
        Input::Constant(format!(
            "away.settings_closed_mb={}",
            facts.settings_closed_mb
        )),
        Input::Constant(format!("away.app_code_sha256={}", facts.app_code_sha256)),
        Input::Constant(format!("away.app_commit={}", facts.app_commit)),
        Input::Constant(format!(
            "away.old_app_code_sha256={}",
            facts.old_app_code_sha256.clone().unwrap_or_default()
        )),
        Input::Constant(format!(
            "away.old_app_bundle_id={}",
            facts.old_app_bundle_id
        )),
        Input::Constant(format!(
            "away.ab_evidence={}",
            settings
                .ab_evidence
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default()
        )),
    ];
    for stage in &mut stages {
        stage.inputs.extend(setting_inputs.clone());
    }
    stages
}

fn exported_env(host: &Host, words: &str) -> Vec<(&'static str, String)> {
    vec![
        ("GLANCE_USER_APPROVED_AWAY", words.to_owned()),
        ("GLANCE_SETTINGS_ABOVE_DISCORD", "1".to_owned()),
        ("GLANCE_PEER_LEVEL", "4".to_owned()),
        ("GLANCE_PEER_ORIGIN", "40,40".to_owned()),
        ("GLANCE_REAL_INPUT_ABOVE_USER", "1".to_owned()),
        (
            "GLANCE_REAL_INPUT_DYLIB",
            host.root
                .join("tools/vsession/build/vpointer.dylib")
                .to_string_lossy()
                .into_owned(),
        ),
        ("VSESSION_FIXED", host.app(AppRole::Fixed)),
    ]
}

fn merged(
    exported: &[(&'static str, String)],
    specific: &[(&'static str, String)],
) -> Vec<(&'static str, String)> {
    let mut env = exported.to_vec();
    env.extend(specific.iter().cloned());
    env
}

fn command_with_env(program: &str, args: &[&str], env: &[(&str, String)]) -> CommandSpec {
    let mut command = CommandSpec::new(program).args(args.iter().map(|arg| (*arg).to_owned()));
    for (key, value) in env {
        command = command.env(*key, value.clone());
    }
    command
}

#[allow(clippy::too_many_arguments)]
fn synthetic_stage(
    id: &str,
    name: &str,
    tier: Tier,
    group: StageGroup,
    order: u32,
    cost_ms: u64,
    proves: &str,
    action: Action,
) -> Stage {
    Stage {
        id: id.to_owned(),
        name: name.to_owned(),
        tier,
        group,
        phase: Phase::Normal,
        order: Some(order),
        inputs: vec![
            Input::Constant("glance-gate.stage/v1".to_owned()),
            Input::HostOs,
            Input::MacosBuild,
            Input::Display,
            Input::Hardware,
            Input::HarnessProtocol,
            Input::Ceilings,
        ],
        resources: Resources::NONE,
        cost_ms,
        likelihood: 1,
        exclusivity: if matches!(tier, Tier::Visible | Tier::RealCursor) {
            Exclusivity::VISIBLE_SERIAL
        } else {
            Exclusivity::HIDDEN_SERIAL
        },
        timeout_ms: 60_000,
        repeats: 1,
        starts_session: false,
        proves: proves.to_owned(),
        failure_class: FailureClass::Harness,
        exit_classes: Vec::new(),
        covers: Vec::new(),
        optional: false,
        evidence_only: true,
        storable: Storable::Storable,
        evidence: Vec::new(),
        warn_only: false,
        allowed_exit_codes: Vec::new(),
        stdout_path: None,
        action,
    }
}

#[allow(clippy::too_many_arguments)]
fn check_stage(
    id: &str,
    name: &str,
    tier: Tier,
    group: StageGroup,
    order: u32,
    proves: &str,
    check: ArtifactCheck,
    failure_class: FailureClass,
) -> Stage {
    let mut stage = synthetic_stage(
        id,
        name,
        tier,
        group,
        order,
        CHECK_MS,
        proves,
        Action::Check { check },
    );
    stage.evidence_only = false;
    stage.failure_class = failure_class;
    stage.storable = Storable::Unstorable {
        reason: "typed document check; rerun is cheap".to_owned(),
    };
    stage
}

#[allow(clippy::too_many_arguments)]
fn focus_stage(
    id: &str,
    name: &str,
    order: u32,
    ctl: &str,
    out: &str,
    exported: &[(&'static str, String)],
    proves: &str,
) -> Stage {
    draft(
        id,
        name,
        Tier::Hidden,
        StageGroup::AwayVisible,
        order,
        FOCUS_MS,
        1,
        proves,
        &[],
        false,
        command_with_env(ctl, &["focus"], exported),
    )
    .stdout(Some(out.to_owned()))
    .unstorable("live focus state; sampled in this attempt")
    .failure_class(FailureClass::Harness)
    .build()
}

#[allow(clippy::too_many_arguments)]
fn focusprobe_stage(
    id: &str,
    name: &str,
    order: u32,
    probe: &str,
    out: &str,
    exported: &[(&'static str, String)],
    proves: &str,
) -> Stage {
    draft(
        id,
        name,
        Tier::Hidden,
        StageGroup::AwayVisible,
        order,
        FOCUS_MS,
        1,
        proves,
        &[],
        false,
        command_with_env(probe, &[], exported),
    )
    .stdout(Some(out.to_owned()))
    .unstorable("live focus state; sampled in this attempt")
    .failure_class(FailureClass::Harness)
    .build()
}

struct Draft {
    stage: Stage,
}

impl Draft {
    fn timeout(mut self, timeout_ms: u64) -> Self {
        self.stage.timeout_ms = timeout_ms;
        self
    }

    fn stdout(mut self, path: Option<String>) -> Self {
        self.stage.stdout_path = path;
        self
    }

    fn warn_only(mut self) -> Self {
        self.stage.warn_only = true;
        self
    }

    fn failure_class(mut self, class: FailureClass) -> Self {
        self.stage.failure_class = class;
        self
    }

    fn exit_class(mut self, code: i32, class: FailureClass) -> Self {
        self.stage.exit_classes.push(ExitClass { code, class });
        self
    }

    fn unstorable(mut self, reason: &str) -> Self {
        self.stage.storable = Storable::Unstorable {
            reason: reason.to_owned(),
        };
        self
    }

    fn allowed_exit_codes(mut self, codes: Vec<i32>) -> Self {
        self.stage.allowed_exit_codes = codes;
        self
    }

    fn build(self) -> Stage {
        self.stage
    }
}

#[allow(clippy::too_many_arguments)]
fn draft(
    id: &str,
    name: &str,
    tier: Tier,
    group: StageGroup,
    order: u32,
    cost_ms: u64,
    likelihood: u8,
    proves: &str,
    covers: &[&str],
    starts_session: bool,
    command: CommandSpec,
) -> Draft {
    let mut inputs = vec![
        Input::Constant("glance-gate.stage/v1".to_owned()),
        Input::HostOs,
        Input::MacosBuild,
        Input::Display,
        Input::Hardware,
        Input::HarnessProtocol,
        Input::Ceilings,
        Input::App(AppRole::Fixed),
        Input::Constant(format!("away.order={order}")),
    ];
    if let Some(index) = command.program.find("/scripts/") {
        inputs.push(Input::Script(command.program[index + 1..].to_owned()));
    }
    for arg in &command.args {
        if let Some(index) = arg.find("/scripts/") {
            inputs.push(Input::Script(arg[index + 1..].to_owned()));
            break;
        }
    }
    if command.program.ends_with("user-input-detect") {
        inputs.push(Input::Constant(
            "tool.user-input-detect=tools/vsession/user-input/build/user-input-detect".to_owned(),
        ));
    }
    if command.program == "/usr/bin/xcrun" {
        inputs.push(Input::Constant("tool.xcrun=/usr/bin/xcrun".to_owned()));
    }
    if command.program.ends_with("vsessionctl") {
        inputs.push(Input::Tool(Tool::Ctl));
    }
    if command.program.ends_with("vsession-scenario") {
        inputs.push(Input::Tool(Tool::Scenario));
    }
    if command.program.ends_with("focusprobe") {
        inputs.push(Input::Tool(Tool::FocusProbe));
    }
    Draft {
        stage: Stage {
            id: id.to_owned(),
            name: name.to_owned(),
            tier,
            group,
            phase: Phase::Normal,
            order: Some(order),
            inputs,
            resources: Resources::NONE,
            cost_ms,
            likelihood,
            exclusivity: if matches!(tier, Tier::Visible | Tier::RealCursor) {
                Exclusivity::VISIBLE_SERIAL
            } else {
                Exclusivity::HIDDEN_SERIAL
            },
            timeout_ms: 120_000,
            repeats: 1,
            starts_session,
            proves: proves.to_owned(),
            failure_class: FailureClass::Product,
            exit_classes: Vec::new(),
            covers: covers.iter().map(|cover| (*cover).to_owned()).collect(),
            optional: false,
            evidence_only: false,
            storable: Storable::Storable,
            evidence: Vec::new(),
            warn_only: false,
            allowed_exit_codes: Vec::new(),
            stdout_path: None,
            action: Action::Command { command },
        },
    }
}

/// A scheduled away run of the inner plan. The switches and estimate are report metadata.
pub struct AwayRun<'a> {
    pub plan: &'a Plan,
    pub approval: &'a AwayApproval,
    pub switches: Vec<SwitchState>,
    pub estimate_ms: u64,
    /// Injected wall-clock time, Unix milliseconds, for approval freshness.
    pub now_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AwayReport {
    pub report: Report,
    pub approval: AwayApproval,
    pub switches: Vec<SwitchState>,
    pub estimate_ms: u64,
    /// What happened to the user's own Glance, in the report's own words.
    pub user_glance: Vec<String>,
    /// Set when the reopen or its verification failed, even if the run already failed.
    pub restore_failure: Option<String>,
}

impl AwayReport {
    pub fn render_switches(&self) -> String {
        render_switches(&self.switches)
    }

    pub fn switched_off_checks(&self) -> Vec<String> {
        switched_off_checks(&self.switches)
    }
}

/// Run the away plan. The user's Glance is inspected before anything else, quit only with the
/// typed permission, and reopened on every exit path, including a guard stop and a signal.
pub fn run_away(
    request: AwayRun<'_>,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    journal: &mut dyn Journal,
    user_app: &mut dyn UserGlance,
) -> AwayReport {
    run_away_with(
        request,
        executor,
        clock,
        guard,
        journal,
        user_app,
        RunOptions::default(),
    )
}

/// Run with an explicit stored-verdict policy. A resumed run supplies the journal reader and
/// `StoredPolicy::On`; the default path never reads the cross-run store.
pub fn run_away_with(
    request: AwayRun<'_>,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    journal: &mut dyn Journal,
    user_app: &mut dyn UserGlance,
    options: RunOptions<'_>,
) -> AwayReport {
    let started_at = clock.now_ms();
    let mut notes = Vec::new();

    if request.plan.mode != Mode::Away {
        let report = refused_report(
            request.plan,
            clock,
            journal,
            Verdict::environment("run_away needs an away plan".to_owned()),
        );
        return finish_away(
            request.plan,
            request.approval,
            request.switches,
            request.estimate_ms,
            report,
            notes,
            None,
            started_at,
            clock,
            journal,
        );
    }
    if let Err(error) = check_approval_time(request.approval, request.now_ms) {
        let report = refused_report(
            request.plan,
            clock,
            journal,
            Verdict::environment(error.to_string()),
        );
        return finish_away(
            request.plan,
            request.approval,
            request.switches,
            request.estimate_ms,
            report,
            notes,
            None,
            started_at,
            clock,
            journal,
        );
    }

    // Preflight, and one full visible guard sample, run before the user's Glance is inspected
    // or quit. Discord, a call, a locked screen or real input refuses here with the app intact.
    let prepared = crate::run::prepare(request.plan, executor, clock, guard, journal);
    if !prepared.ready() {
        let report =
            crate::run::run_prepared(request.plan, prepared, executor, clock, guard, journal);
        return finish_away(
            request.plan,
            request.approval,
            request.switches,
            request.estimate_ms,
            report,
            notes,
            None,
            started_at,
            clock,
            journal,
        );
    }

    let state = match user_app.inspect() {
        Ok(state) => state,
        Err(error) => {
            let verdict = if error.environment {
                Verdict::environment(error.message)
            } else {
                Verdict::harness(error.message)
            };
            let report = crate::run::finish_prepared(prepared, executor, clock, journal, verdict);
            return finish_away(
                request.plan,
                request.approval,
                request.switches,
                request.estimate_ms,
                report,
                notes,
                None,
                started_at,
                clock,
                journal,
            );
        }
    };
    let user_plan = match plan_user_glance(&state, request.approval) {
        Ok(plan) => plan,
        Err(error) => {
            notes.push(error.message.clone());
            let report = crate::run::finish_prepared(
                prepared,
                executor,
                clock,
                journal,
                Verdict::environment(error.message),
            );
            return finish_away(
                request.plan,
                request.approval,
                request.switches,
                request.estimate_ms,
                report,
                notes,
                None,
                started_at,
                clock,
                journal,
            );
        }
    };

    let running = match &state {
        UserGlanceState::Running(running) => Some(running.clone()),
        UserGlanceState::NotRunning => None,
    };
    let mut user_guard = if user_plan == UserGlancePlan::QuitAndReopen {
        running
            .clone()
            .map(|running| UserGlanceGuard::new(user_app, running))
    } else {
        None
    };
    if user_plan == UserGlancePlan::QuitAndReopen {
        let Some(user_guard) = user_guard.as_mut() else {
            unreachable!("QuitAndReopen requires a running app");
        };
        let running = running.as_ref().expect("QuitAndReopen has a running app");
        match user_guard.quit() {
            Ok(()) => notes.push(format!(
                "quit the user's Glance from {} (pid {}) politely; it will be reopened in the background",
                running.executable.display(),
                running.pid
            )),
            Err(error) => {
                notes.push(error.message.clone());
                if let Err(stop_error) = stop_session(request.plan, executor) {
                    notes.push(format!("session cleanup: {stop_error}"));
                }
                let restore = user_guard.restore();
                user_guard.disarm();
                let restore_failure = (!restore.ok).then(|| restore.note.clone());
                notes.push(restore.note);
                let verdict = if restore_failure.is_some() {
                    Verdict::harness(format!(
                        "the quit request failed and the user's Glance is not confirmed back: {}; {}",
                        error.message,
                        restore_failure.as_deref().unwrap_or_default()
                    ))
                } else {
                    Verdict::environment(error.message)
                };
                let report =
                    crate::run::finish_prepared(prepared, executor, clock, journal, verdict);
                return finish_away(
                    request.plan,
                    request.approval,
                    request.switches,
                    request.estimate_ms,
                    report,
                    notes,
                    restore_failure,
                    started_at,
                    clock,
                    journal,
                );
            }
        }
    } else if let Some(running) = &running {
        notes.push(format!(
            "left the running Glance at {} (pid {}) untouched: it is not the production app",
            running.executable.display(),
            running.pid
        ));
    } else {
        notes.push("the user's Glance was not running; it is not opened".to_owned());
    }

    let mut report = crate::run::run_prepared_with(
        request.plan,
        prepared,
        executor,
        clock,
        guard,
        journal,
        options,
    );

    if let Err(error) = stop_session(request.plan, executor) {
        notes.push(format!("session cleanup: {error}"));
        if report.verdict.is_pass() {
            report.verdict = Verdict::harness(format!("session cleanup: {error}"));
            report.exit_code = report.verdict.exit_code();
        }
    } else {
        notes.push("vsessionctl stop: no virtual session left".to_owned());
    }

    let mut restore_failure = None;
    if let Some(user_guard) = user_guard.as_mut() {
        let restore = user_guard.restore();
        user_guard.disarm();
        notes.push(restore.note.clone());
        if !restore.ok {
            restore_failure = Some(restore.note);
            if report.verdict.is_pass() {
                report.verdict = Verdict::harness(format!(
                    "the user's Glance was not confirmed back: {}",
                    restore_failure.as_deref().unwrap_or_default()
                ));
                report.exit_code = report.verdict.exit_code();
            }
        }
    }

    finish_away(
        request.plan,
        request.approval,
        request.switches,
        request.estimate_ms,
        report,
        notes,
        restore_failure,
        started_at,
        clock,
        journal,
    )
}

#[allow(clippy::too_many_arguments)]
fn finish_away(
    plan: &Plan,
    approval: &AwayApproval,
    switches: Vec<SwitchState>,
    estimate_ms: u64,
    mut report: Report,
    mut notes: Vec<String>,
    restore_failure: Option<String>,
    started_at: u64,
    clock: &mut dyn Clock,
    journal: &mut dyn Journal,
) -> AwayReport {
    report.elapsed_ms = clock.now_ms().saturating_sub(started_at);
    let mut kept = Vec::new();
    for stage in &report.stages {
        if let Some(proof) = &stage.stored {
            kept.push(stage.stage_id.clone());
            if proof.recorded_unix_ms == 0 {
                notes.push(format!("kept {} from run {}", stage.stage_id, proof.run_id));
            } else {
                notes.push(format!(
                    "kept {} from run {} ({} ms into that run)",
                    stage.stage_id, proof.run_id, proof.recorded_unix_ms
                ));
            }
        }
    }
    if !kept.is_empty() {
        notes.push(format!(
            "calibration record draws on {} earlier attempt(s) for {}; the typed report and journal name them, the record writer's provenance does not yet (see deferred away.resume-provenance)",
            kept.len(),
            kept.join(", ")
        ));
    }
    for stage in &report.stages {
        if let StageOutcome::Warn { verdict } = &stage.status {
            let reason = match verdict {
                Verdict::Fail { reason, .. } | Verdict::Environment { reason } => reason.as_str(),
                Verdict::Pass => "warning",
            };
            notes.push(format!("WARN {}: {reason}", stage.stage_id));
        }
    }
    if let Some(last) = report.stages.last()
        && let StageOutcome::Fail { verdict } = &last.status
        && verdict.is_environment()
    {
        notes.push(format!(
            "stage {} stopped as an environment result; our processes were stopped and the user's Glance was restored",
            last.stage_id
        ));
    }
    if let Some(failure) = &restore_failure {
        notes.push(format!("USER GLANCE RESTORE FAILED: {failure}"));
    }
    notes.push(format!(
        "final verdict: {} (exit {})",
        report.verdict.class_name(),
        report.exit_code
    ));
    let note_text = notes.join("; ");
    drop(journal.record(JournalEvent::RunNote {
        schema: JOURNAL_SCHEMA_VERSION,
        run_id: plan.run_id.clone(),
        note: note_text,
        time_ms: clock.now_ms(),
    }));
    AwayReport {
        report,
        approval: approval.clone(),
        switches,
        estimate_ms,
        user_glance: notes,
        restore_failure,
    }
}

fn stop_session(plan: &Plan, executor: &mut dyn Executor) -> Result<(), String> {
    let command = CommandSpec::new(plan.host.tool(Tool::Ctl)).args(["stop"]);
    executor
        .session_stop(&command)
        .map_err(|error| error.to_string())
}

fn refused_report(
    plan: &Plan,
    clock: &mut dyn Clock,
    journal: &mut dyn Journal,
    verdict: Verdict,
) -> Report {
    let time_ms = clock.now_ms();
    drop(
        journal.record(JournalEvent::RunStarted {
            schema: JOURNAL_SCHEMA_VERSION,
            run_id: plan.run_id.clone(),
            mode: plan.mode.as_str().to_owned(),
            host: JournalHost::from_host(&plan.host),
            stage_ids: plan
                .stages
                .iter()
                .map(|planned| planned.stage.id.clone())
                .collect(),
            preflight_ids: plan
                .preflight
                .iter()
                .map(|check| check.id.clone())
                .collect(),
            deferred: plan.deferred.clone(),
            approval: plan.approval.clone(),
            out_dir: plan
                .out_dir
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            time_ms,
        }),
    );
    drop(journal.record(JournalEvent::RunFinished {
        schema: JOURNAL_SCHEMA_VERSION,
        run_id: plan.run_id.clone(),
        verdict: verdict.clone(),
        exit_code: verdict.exit_code(),
        duration_ms: 0,
        dropped_env: Vec::new(),
        time_ms,
    }));
    Report {
        schema: JOURNAL_SCHEMA_VERSION,
        run_id: plan.run_id.clone(),
        verdict: verdict.clone(),
        exit_code: verdict.exit_code(),
        preflight: Vec::new(),
        stages: Vec::new(),
        deferred: plan.deferred.clone(),
        ignored: Vec::new(),
        dropped_env: Vec::new(),
        lanes: 1,
        session_slots: 1,
        elapsed_ms: 0,
    }
}

/// A tiny helper for tests and reports that need to describe a check's findings without the
/// runner's report type.
pub fn finding_summary(findings: &[CheckFinding]) -> String {
    findings
        .iter()
        .map(|finding| format!("{}={}", finding.id, if finding.ok { "ok" } else { "FAIL" }))
        .collect::<Vec<_>>()
        .join(" ")
}

fn fact_change(name: &str) -> String {
    let flag = match name {
        "app commit" => "--app-commit or GLANCE_APP_COMMIT",
        "app code sha256" => "--app-sha or GLANCE_APP_SHA256",
        "app bundle id" => "--app-bundle-id or GLANCE_APP_BUNDLE_ID",
        "old app" => "--old-app or GLANCE_453E07B_APP",
        "old app code sha256" => "--old-app-sha or GLANCE_453E07B_SHA",
        "old app bundle id" => "--old-app-bundle-id or GLANCE_453E07B_BID",
        "Settings open ceiling" => "scripts/release_ceilings.py --get settings.memory.open_mb",
        "Settings closed ceiling" => "scripts/release_ceilings.py --get settings.memory.closed_mb",
        _ => "the corresponding --flag",
    };
    format!("set {name} with {flag} before `run --mode away` (no shared-file change)")
}
