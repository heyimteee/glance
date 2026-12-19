//! Away mode: the visible/real-cursor path as typed stages, in the user-approved order.
//!
//! Everything that can be done while the user is still present lives in [`crate::prepare`]:
//! the hidden gate with its soak, the hidden chain, the hidden fidelity half, the compiled
//! tools and the rehearsal. This module is only the part that needs the display and the real
//! pointer, and it refuses to start without that preparation.
//!
//! The order is prescribed by FAST-135: one quiet window, the visible Settings gate, the
//! window-order stage, the real cursor, the visible oracle, the peer tie, the visible fidelity
//! half, the comparison/evidence and record, then `verify-release-gate.sh --final
//! --visible-only`. The old-build rounds and the duplicate hidden Settings gate are gone; both
//! live in the hidden run before the user leaves.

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
use crate::stage::{
    Action, AppRole, ArtifactCheck, CommandSpec, Exclusivity, ExitClass, Input, Phase, Resources,
    Stage, StageGroup, Storable, Tier, Tool,
};
use crate::user_app::{
    UserGlance, UserGlanceGuard, UserGlancePlan, UserGlanceState, plan_user_glance,
};
use crate::verdict::{FailureClass, StageOutcome, Verdict};

/// The approved quiet floor. The away run starts after this many quiet seconds.
pub const QUIET_FLOOR_SECONDS: u64 = 30;
/// The new default, replacing the old ten minutes.
pub const DEFAULT_QUIET_SECONDS: u64 = 30;
/// The real cursor keeps ten rounds by default: a 10 % failure is caught with 65 % probability
/// in ten rounds and only 27 % in three. Three rounds is an explicit switch (#164), never the
/// default, and fewer than three are refused everywhere.
pub const REAL_CURSOR_ROUNDS: u32 = 10;
/// The floor for the explicit `--real-cursor-rounds` switch. Below this is refused.
pub const REAL_CURSOR_MIN_ROUNDS: u32 = 3;
/// The measured cost of one real-cursor round (238 s / 10) on the reference Mac.
pub const REAL_CURSOR_ROUND_MS: u64 = 23_800;

const SETTINGS_VISIBLE_MS: u64 = 194_000;
const WINDOW_ORDER_MS: u64 = 10_000;
/// ADR 0014 A/B: 2 warm-up + 24 pairs of two ~25 s quick runs, plus the baseline build when it is
/// not cached. The timeout allows the one-time extension to 60 pairs.
const SETTINGS_AB_MS: u64 = 1_500_000;
const ORACLE_MS: u64 = 30_000;
const PEER_TIE_MS: u64 = 30_000;
const FIDELITY_MS: u64 = 30_000;
const EVIDENCE_MS: u64 = 1_000;
const RECORD_MS: u64 = 1_000;
const FINAL_MS: u64 = 170_000;
const FOCUS_MS: u64 = 1_000;
const CHECK_MS: u64 = 100;

/// The name of the preparation manifest. The prepare step writes it; the away run refuses to
/// start without a matching one.
pub const PREPARED_MANIFEST: &str = "prepared-away.json";

/// The away settings. Quiet seconds and real-cursor rounds remain explicit values because both
/// were user decisions; the old-build and hidden-Settings switches are deleted with their
/// stages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwaySettings {
    pub quiet_seconds: u64,
    pub real_cursor_rounds: u32,
    /// The away evidence directory.
    pub out_dir: PathBuf,
    /// Where `prepare --for away` wrote the compiled tools and the hidden halves.
    pub prepared_dir: PathBuf,
}

impl Default for AwaySettings {
    fn default() -> Self {
        Self {
            quiet_seconds: DEFAULT_QUIET_SECONDS,
            real_cursor_rounds: REAL_CURSOR_ROUNDS,
            out_dir: std::env::temp_dir().join("glance-gate-away"),
            prepared_dir: std::env::temp_dir().join("glance-gate-prepared-away"),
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
        if self.real_cursor_rounds < REAL_CURSOR_MIN_ROUNDS {
            return Err(PlanError::RealCursorRoundsTooFew {
                rounds: self.real_cursor_rounds,
                minimum: REAL_CURSOR_MIN_ROUNDS,
            });
        }
        Ok(())
    }
}

/// The facts the existing tools need, resolved before the plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwayFacts {
    pub app_commit: String,
    pub app_code_sha256: String,
    pub app_bundle_id: String,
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

/// The away plan plus the metadata the report needs. The inner [`Plan`] is what `run` executes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwayPlan {
    pub plan: Plan,
    pub approval: AwayApproval,
    pub settings: AwaySettings,
    pub facts: AwayFacts,
    pub estimate_ms: u64,
    /// The estimated cost of the missing-fact entries, shown separately; they are not run.
    pub deferred_ms: u64,
}

impl AwayPlan {
    pub fn deferred(&self) -> &[DeferredStage] {
        &self.plan.deferred
    }
}

/// Create the shared out directory and every artifact directory the plan declared.
pub fn create_artifact_dirs(plan: &Plan) -> std::io::Result<()> {
    if let Some(out) = &plan.out_dir {
        crate::journal::ensure_parent(&out.join("progress.log"))?;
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
    let missing = missing_facts(&facts);
    if request.require_facts {
        if let Some(name) = missing.first() {
            return Err(PlanError::MissingFact(name));
        }
    } else {
        for name in &missing {
            let id = format!("away.fact.{}", name.to_lowercase().replace(' ', "-"));
            deferred.push(DeferredStage {
                stage: synthetic_stage(
                    &id,
                    &format!("missing fact: {name}"),
                    Tier::Visible,
                    StageGroup::AwayRecord,
                    90,
                    0,
                    "the dry run names the fact a real away run must resolve",
                    Action::Command {
                        command: CommandSpec::new(portable_true_program()),
                    },
                ),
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
    }

    let mut stages = away_stages(host, request, &facts, &out);
    stages.retain(|stage| crate::catalog::not_applicable(host, &stage.id).is_none());
    let table = StageTable {
        preflight: preflight(host, &request.settings),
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
    plan.artifact_dirs = vec![
        host.root
            .join("tools/vsession/build")
            .to_string_lossy()
            .into_owned(),
        format!("{out}/current-data"),
        format!("{out}/settings-artifacts"),
    ];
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
        facts,
        estimate_ms,
        deferred_ms,
    })
}

fn missing_facts(facts: &AwayFacts) -> Vec<&'static str> {
    let mut missing = Vec::new();
    // "unknown" is a placeholder script output, not a commit: refuse it before the run starts.
    let commit = facts.app_commit.trim();
    if commit.is_empty() || commit.eq_ignore_ascii_case("unknown") {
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
    missing
}

fn preflight(host: &Host, settings: &AwaySettings) -> Vec<crate::preflight::PreflightCheck> {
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
        crate::preflight::PreflightCheck {
            id: "away.preflight.not-running".to_owned(),
            description: "refuse a dev Glance the gate did not start".to_owned(),
            failure: PreflightFailure::Environment,
            spec: PreflightSpec::NoRunningAppUnder {
                app: host.app.fixed.to_string_lossy().into_owned(),
            },
        },
        crate::preflight::PreflightCheck {
            id: "away.preflight.not-quick".to_owned(),
            description: "refuse a quick-marked bundle for the visible measurements".to_owned(),
            failure: PreflightFailure::Environment,
            spec: PreflightSpec::AppNotQuick {
                app: host.app.fixed.to_string_lossy().into_owned(),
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
        crate::preflight::PreflightCheck {
            id: "away.preflight.prepared".to_owned(),
            description: "the hidden gate, hidden halves and tools are prepared and fresh"
                .to_owned(),
            failure: PreflightFailure::Environment,
            spec: PreflightSpec::PreparedAway {
                manifest: settings
                    .prepared_dir
                    .join(PREPARED_MANIFEST)
                    .to_string_lossy()
                    .into_owned(),
            },
        },
    ]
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
    let prepared = settings.prepared_dir.to_string_lossy().into_owned();
    let real_gate = format!("{prepared}/real-input-gate");
    let level_order = format!("{prepared}/settings-level-order");
    let hidden_fidelity = format!("{prepared}/fidelity-hidden.json");
    let exported = exported_env(host, words);
    let mut stages = Vec::new();

    stages.push(
        draft(
            "away.quiet",
            "30 s quiet window (listen-only detector)",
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
        .inputs(vec![Input::Path {
            key: "user-input-detect".to_owned(),
            path: host
                .root
                .join("tools/vsession/user-input/build/user-input-detect")
                .to_string_lossy()
                .into_owned(),
        }])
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
            4,
            SETTINGS_VISIBLE_MS,
            5,
            "the first page switch and every Settings latency check pass on the visible display at the shipped window levels (no harness override)",
            &[],
            false,
            command_with_env(
                &host.root.join("scripts/gate-settings.sh").to_string_lossy(),
                &["--user-approved-away", words, "--quiet-done"],
                // The shipped window levels: the override would hold the panel at 4 in every
                // state, fail target4 and hide the real level change from the timing.
                &merged(
                    &without_level_override(&exported),
                    &[
                        ("GLANCE_GATE_APP", fixed.clone()),
                        ("GLANCE_GATE_OUT", format!("{out}/settings-visible.log")),
                        ("GLANCE_GATE_APP_PID", format!("{out}/settings-app-pid")),
                        ("GLANCE_GATE_ARTIFACTS", format!("{out}/settings-artifacts")),
                    ],
                ),
            ),
        )
        .inputs(vec![
            Input::Script("scripts/gate-settings.sh".to_owned()),
            Input::Path {
                key: "user-input-detect".to_owned(),
                path: host.root.join("tools/vsession/user-input/build/user-input-detect").to_string_lossy().into_owned(),
            },
        ])
        .warn_only()
        .evidence_only(true)
        .evidence(format!("{out}/settings-visible.log"))
        .evidence(format!("{out}/settings-app-pid"))
        .timeout(900_000)
        .build(),
    );

    stages.push(check_stage(
        "away.settings.check",
        "visible Settings verdict (GATE done, known failures only)",
        Tier::Visible,
        StageGroup::AwaySettings,
        5,
        "GATE done is present and every GATE fail is the two known from v1.3.4",
        ArtifactCheck::SettingsVerdict {
            log: format!("{out}/settings-visible.log"),
            relative_timing: host.profile == crate::plan::HostProfile::Stage,
        },
        FailureClass::Product,
    ));

    stages.push(
        draft(
            "away.settings.compare",
            "visible vs hidden Settings comparison",
            Tier::Hidden,
            StageGroup::AwaySettings,
            6,
            1_000,
            4,
            "every deterministic Settings row agrees between the visible run and the proving hidden run",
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
                    &format!("{prepared}/settings-hidden/gate.log"),
                    "--hidden-load",
                    &format!("{prepared}/settings-hidden/load.log"),
                    "--hidden-summary",
                    &format!("{prepared}/settings-hidden/summary.json"),
                    "--out",
                    &format!("{out}/settings-compare.json"),
                ],
                &exported,
            ),
        )
        .inputs(vec![
            Input::Script("scripts/vsession-settings-compare.py".to_owned()),
            Input::Path {
                key: "settings-compare.py".to_owned(),
                path: host.root.join("scripts/vsession-settings-compare.py").to_string_lossy().into_owned(),
            },
            Input::Constant(format!(
                "settings.hidden={prepared}/settings-hidden/gate.log"
            )),
        ])
        .stdout(Some(format!("{out}/settings-compare.txt")))
        .evidence(format!("{out}/settings-compare.json"))
        .allowed_exit_codes(vec![75])
        .timeout(120_000)
        .build(),
    );
    stages.push(check_stage(
        "away.settings.compare.check",
        "hidden memory is deferred to the visible tier",
        Tier::Hidden,
        StageGroup::AwaySettings,
        7,
        "the comparison reports hidden memory as deferred and not certified (ADR 0006 section 5)",
        ArtifactCheck::SettingsCompareDeferred {
            path: format!("{out}/settings-compare.json"),
        },
        FailureClass::Harness,
    ));

    if host.profile == crate::plan::HostProfile::Stage {
        // ADR 0014: a Stage Host's timing verdict is a paired A/B against the baseline build.
        stages.push(
            draft(
                "away.settings.ab",
                "Settings timing and memory vs the baseline (paired A/B)",
                Tier::Visible,
                StageGroup::AwaySettings,
                7,
                SETTINGS_AB_MS,
                4,
                "the candidate's Settings timings and open memory are not worse than the baseline \
                 build's beyond the ADR 0014 thresholds, measured interleaved in this session",
                &[],
                false,
                command_with_env(
                    &host.root.join("scripts/gate-ab-stage.sh").to_string_lossy(),
                    &[&fixed, "--out", &format!("{out}/settings-ab")],
                    &merged(
                        &exported,
                        // The baseline ref is part of the stage's key: a different baseline is a
                        // different comparison.
                        &[(
                            "GLANCE_GATE_AB_BASE_REF",
                            std::env::var("GLANCE_GATE_AB_BASE_REF")
                                .unwrap_or_else(|_| String::from("origin/main")),
                        )],
                    ),
                ),
            )
            .inputs(vec![
                Input::Script("scripts/gate-ab-stage.sh".to_owned()),
                Input::Script("scripts/gate-ab.sh".to_owned()),
                Input::Script("scripts/gate-ab-build.sh".to_owned()),
                Input::Script("scripts/gate_ab_stats.py".to_owned()),
                Input::App(AppRole::Fixed),
            ])
            .stdout(Some(format!("{out}/settings-ab.txt")))
            .evidence(format!("{out}/settings-ab/verdict.json"))
            .unstorable("a paired comparison measured in this session")
            .failure_class(FailureClass::Product)
            // 2: usage/harness, 4: too few valid pairs, 65: the baseline cannot measure itself.
            .exit_class(2, FailureClass::Harness)
            .exit_class(4, FailureClass::Harness)
            .exit_class(65, FailureClass::Harness)
            .timeout(SETTINGS_AB_MS * 3)
            .build(),
        );
    }
    stages.push(focus_stage(
        "away.focus.start",
        "record the front app baseline",
        2,
        &ctl,
        &format!("{out}/focus-start.json"),
        &exported,
        "the front app before any away work is recorded",
    ));
    stages.push(focusprobe_stage(
        "away.focusprobe.start",
        "focus probe before the away stages",
        3,
        &host.tool(Tool::FocusProbe),
        &format!("{out}/focusprobe-start.txt"),
        &exported,
        "the real cursor and front app were left as found before the run",
    ));

    stages.push(
        draft(
            "away.window-order",
            "window order (compiled beforehand)",
            Tier::Visible,
            StageGroup::AwayVisible,
            8,
            WINDOW_ORDER_MS,
            4,
            "Settings opens in front and goes behind on a click, with no app switch",
            &["REG-155"],
            false,
            command_with_env(
                &level_order,
                &["--user-approved-away", words, "--app", &fixed],
                &without_level_override(&exported),
            ),
        )
        .inputs(vec![
            Input::Script("scripts/settings-level-order.swift".to_owned()),
            Input::Constant(format!("tool.settings-level-order={level_order}")),
            Input::Path {
                key: "settings-level-order".to_owned(),
                path: level_order.clone(),
            },
            Input::App(AppRole::Fixed),
        ])
        .stdout(Some(format!("{out}/window-order.txt")))
        .timeout(300_000)
        .build(),
    );

    let rounds = settings.real_cursor_rounds.to_string();
    stages.push(
        draft(
            "away.real.current",
            &format!("real-cursor current build ({rounds} runs)"),
            Tier::RealCursor,
            StageGroup::AwayRealCursor,
            9,
            u64::from(settings.real_cursor_rounds) * REAL_CURSOR_ROUND_MS,
            5,
            "the real HID path matches the hidden matrix on every compared step and restores the cursor",
            &["REG-159"],
            false,
            command_with_env(
                &real_gate,
                &[
                    "--user-approved-away",
                    words,
                    "--runs",
                    &rounds,
                    "--report-out",
                    &format!("{out}/real-current-report.txt"),
                ],
                &merged(
                    &exported,
                    &[
                        ("GLANCE_DATA_DIR", format!("{out}/current-data")),
                        ("GLANCE_REAL_INPUT_APP", fixed.clone()),
                        ("GLANCE_REAL_INPUT_PEER_APP", peer.clone()),
                        ("GLANCE_REAL_INPUT_BUNDLE_ID", facts.app_bundle_id.clone()),
                        ("GLANCE_REAL_INPUT_BUILD_ID", facts.app_code_sha256.clone()),
                    ],
                ),
            ),
        )
        .stdout(Some(format!("{out}/real-current.txt")))
        .inputs(vec![
            Input::Script("scripts/real_input_gate.swift".to_owned()),
            Input::Constant(format!("tool.real-input-gate={real_gate}")),
            Input::Constant(format!("away.real_cursor_rounds={rounds}")),
            Input::Path {
                key: "real-input-gate".to_owned(),
                path: real_gate.clone(),
            },
            Input::Path {
                key: "peer-app".to_owned(),
                path: peer.clone(),
            },
            Input::Path {
                key: "user-input-detect".to_owned(),
                path: host.root.join("tools/vsession/user-input/build/user-input-detect").to_string_lossy().into_owned(),
            },
            Input::Toolchain,
        ])
        .timeout(120_000 + u64::from(settings.real_cursor_rounds) * 60_000)
        .build(),
    );

    stages.push(check_stage(
        "away.real.check",
        "real-cursor cursor and user-window check",
        Tier::RealCursor,
        StageGroup::AwayRealCursor,
        10,
        "the real gate restored the cursor within one pixel and changed no user window",
        ArtifactCheck::RealCursorReport {
            path: format!("{out}/real-current.txt"),
        },
        FailureClass::Harness,
    ));

    stages.push(
        draft(
            "away.oracle",
            "visible routing oracle (one process)",
            Tier::Visible,
            StageGroup::AwayVisible,
            11,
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
        .inputs(vec![
            Input::Script("scripts/vsession-visible-oracle.py".to_owned()),
            Input::Path {
                key: "visible-oracle.py".to_owned(),
                path: host
                    .root
                    .join("scripts/vsession-visible-oracle.py")
                    .to_string_lossy()
                    .into_owned(),
            },
        ])
        .stdout(Some(format!("{out}/oracle.txt")))
        .timeout(600_000)
        .build(),
    );

    stages.push(
        draft(
            "away.peer.tie",
            "peer otherFront tie model",
            Tier::Visible,
            StageGroup::AwayVisible,
            12,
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
        .inputs(vec![
            Input::Script("scripts/vsession-peer-tie.py".to_owned()),
            Input::Path {
                key: "peer-tie.py".to_owned(),
                path: host
                    .root
                    .join("scripts/vsession-peer-tie.py")
                    .to_string_lossy()
                    .into_owned(),
            },
            Input::Path {
                key: "peer-app".to_owned(),
                path: peer.clone(),
            },
        ])
        .stdout(Some(format!("{out}/peer-tie.txt")))
        .warn_only()
        .failure_class(FailureClass::Harness)
        .timeout(600_000)
        .build(),
    );

    stages.push(
        draft(
            "away.fidelity.visible",
            "visible reference vs the hidden fidelity half",
            Tier::Visible,
            StageGroup::AwayVisible,
            13,
            FIDELITY_MS,
            4,
            "the hidden path matches the visible reference on decisions, regions and geometry",
            &["REG-156", "REG-157"],
            false,
            command_with_env(
                "python3",
                &[
                    &host
                        .root
                        .join("scripts/vsession-fidelity.py")
                        .to_string_lossy(),
                    "--visible-only",
                    "--hidden-result",
                    &hidden_fidelity,
                    "--user-approved-away",
                    words,
                ],
                &exported,
            ),
        )
        .inputs(vec![
            Input::Script("scripts/vsession-fidelity.py".to_owned()),
            Input::Path {
                key: "fidelity.py".to_owned(),
                path: host
                    .root
                    .join("scripts/vsession-fidelity.py")
                    .to_string_lossy()
                    .into_owned(),
            },
            Input::Constant(format!("fidelity.hidden={hidden_fidelity}")),
        ])
        .stdout(Some(format!("{out}/fidelity.txt")))
        .timeout(600_000)
        .build(),
    );

    stages.push(
        draft(
            "away.hidden.copy",
            "copy the prepared hidden chain",
            Tier::Hidden,
            StageGroup::AwayVisible,
            14,
            1_000,
            1,
            "the calibration evidence reads the hidden chain this run proved",
            &[],
            false,
            CommandSpec::new("/bin/cp")
                .arg(format!("{prepared}/hidden-chain.json"))
                .arg(format!("{out}/hidden-chain.json")),
        )
        .evidence(format!("{out}/hidden-chain.json"))
        .unstorable("copies the prepared hidden chain; cheap to rerun")
        .timeout(30_000)
        .build(),
    );

    stages.push(focusprobe_stage(
        "away.focusprobe.mid",
        "focus probe after the visible measurements",
        15,
        &host.tool(Tool::FocusProbe),
        &format!("{out}/focusprobe-mid.txt"),
        &exported,
        "the real cursor and front app were left as found after the visible measurements",
    ));

    stages.push(
        draft(
            "away.evidence",
            "comparison and calibration evidence",
            Tier::Hidden,
            StageGroup::AwayRecord,
            16,
            EVIDENCE_MS,
            3,
            "the bundle's inline comparison is written from the current hidden and visible evidence",
            &[],
            false,
            command_with_env(
                "python3",
                &[
                    &host
                        .root
                        .join("scripts/vsession-calibration-evidence.py")
                        .to_string_lossy(),
                    "--out",
                    out,
                    "--build-id",
                    &facts.app_code_sha256,
                    "--real-cursor-rounds",
                    &rounds,
                ],
                &exported,
            ),
        )
        .inputs(vec![
            Input::Script("scripts/vsession-calibration-evidence.py".to_owned()),
            Input::Path {
                key: "calibration-evidence.py".to_owned(),
                path: host.root.join("scripts/vsession-calibration-evidence.py").to_string_lossy().into_owned(),
            },
        ])
        .allowed_exit_codes(vec![75])
        .evidence(format!("{out}/calibration-evidence.json"))
        .certification()
        .timeout(120_000)
        .build(),
    );

    stages.push(focus_stage(
        "away.focus.end",
        "record the end front app",
        17,
        &ctl,
        &format!("{out}/focus-end.json"),
        &exported,
        "the front app at the end is recorded for the baseline check",
    ));
    stages.push(focusprobe_stage(
        "away.focusprobe.end",
        "focus probe after the away stages",
        18,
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
        19,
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
        20,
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
            "one-time calibration record (schema 6)",
            Tier::Hidden,
            StageGroup::AwayRecord,
            21,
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
                    "--real-cursor-rounds",
                    &rounds,
                ],
                &exported,
            ),
        )
        .inputs(vec![
            Input::Script("scripts/vsession-calibration.py".to_owned()),
            Input::Path {
                key: "calibration.py".to_owned(),
                path: host
                    .root
                    .join("scripts/vsession-calibration.py")
                    .to_string_lossy()
                    .into_owned(),
            },
        ])
        .unstorable("writes the release record; always re-run")
        .certification()
        .timeout(120_000)
        .build(),
    );

    stages.push(
        draft(
            "away.final",
            "release gate --final --visible-only",
            Tier::Visible,
            StageGroup::AwayMemory,
            22,
            FINAL_MS,
            3,
            "the visible memory stages and the final verdict pass, and the hidden tier is proved from one complete run",
            &["REG-091", "REG-092", "REG-096", "REG-112"],
            true,
            command_with_env(
                &host
                    .root
                    .join("scripts/verify-release-gate.sh")
                    .to_string_lossy(),
                &["--final", "--visible-only", "--user-approved-away", words],
                &merged(
                    &final_stage_env(host, words),
                    &[("GLANCE_REAL_CURSOR_ROUNDS", rounds.clone())],
                ),
            ),
        )
        .inputs(vec![
            Input::Script("scripts/verify-release-gate.sh".to_owned()),
            Input::Tool(Tool::VerifyReleaseGate),
            Input::Tool(Tool::Ctl),
            Input::Tool(Tool::VsSessionLoad),
            Input::Tool(Tool::Footprint),
            Input::App(AppRole::Release),
            Input::App(AppRole::Fixed),
            Input::Path {
                key: "verify-release-gate.sh".to_owned(),
                path: host.root.join("scripts/verify-release-gate.sh").to_string_lossy().into_owned(),
            },
            Input::Path {
                key: "user-input-detect".to_owned(),
                path: host.root.join("tools/vsession/user-input/build/user-input-detect").to_string_lossy().into_owned(),
            },
            Input::Constant("verify-release-gate:--final --visible-only".to_owned()),
        ])
        .stdout(Some(format!("{out}/final.log")))
        .timeout(900_000)
        .certification()
        .build(),
    );

    for stage in &mut stages {
        stage.evidence.sort();
        stage.evidence.dedup();
    }

    let setting_inputs = vec![
        Input::Constant(format!("away.quiet_seconds={}", settings.quiet_seconds)),
        Input::Constant(format!(
            "away.real_cursor_rounds={}",
            settings.real_cursor_rounds
        )),
        Input::Constant(format!("away.settings_open_mb={}", facts.settings_open_mb)),
        Input::Constant(format!(
            "away.settings_closed_mb={}",
            facts.settings_closed_mb
        )),
        Input::Constant(format!("away.app_code_sha256={}", facts.app_code_sha256)),
        Input::Constant(format!("away.app_commit={}", facts.app_commit)),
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
        ("VSESSION_CTL", host.tool(Tool::Ctl)),
        ("VSESSION_DYLIB", host.tool(Tool::Dylib)),
        ("VSESSION_SCENARIO", host.tool(Tool::Scenario)),
        (
            "GLANCE_PEER_APP",
            host.root
                .join("tools/vsession/peer/dist/GlancePeer.app")
                .to_string_lossy()
                .into_owned(),
        ),
    ]
}

/// The exact environment of the `away.final` stage. `check-final` and the plan share it, so the
/// proof step can be run without starting anything visible.
pub fn final_stage_env(host: &Host, words: &str) -> Vec<(&'static str, String)> {
    let exported = exported_env(host, words);
    merged(
        &without_level_override(&exported),
        &[
            ("VSESSION_FIXED", host.app(AppRole::Fixed)),
            ("GLANCE_HIDDEN_DEV_APP", host.app(AppRole::Fixed)),
            ("VSESSION_CANARY027", host.app(AppRole::Canary027)),
            ("VSESSION_PRE076", host.app(AppRole::Pre076)),
            ("VSESSION_CANARY_ACT", host.app(AppRole::CanaryActivation)),
            ("GLANCE_GATE_RELEASE_APP", host.app(AppRole::Release)),
            ("VSESSION_CLIPPING_CYCLES", host.clipping_cycles.to_string()),
            ("VSESSION_CLIPPING_SEED", host.clipping_seed.to_string()),
            (
                "GLANCE_GATE_BIN",
                std::env::current_exe()
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| "glance-gate".to_owned()),
            ),
        ],
    )
}

fn without_level_override(exported: &[(&'static str, String)]) -> Vec<(&'static str, String)> {
    exported
        .iter()
        .filter(|(name, _)| !matches!(*name, "GLANCE_SETTINGS_ABOVE_DISCORD" | "GLANCE_PEER_LEVEL"))
        .cloned()
        .collect()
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

/// `/usr/bin/true` where it exists (macOS 27 has no `/bin/true`), else `/bin/true`. The
/// synthetic deferred stages below carry this program; they are never executed in a dry run,
/// but a real execution must still resolve on both hosts.
fn portable_true_program() -> &'static str {
    if std::path::Path::new("/usr/bin/true").exists() {
        "/usr/bin/true"
    } else {
        "/bin/true"
    }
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
            Exclusivity::VISIBLE
        } else {
            Exclusivity::HIDDEN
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
        certification: false,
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
        if let Some(path) = &path
            && !self.stage.evidence.contains(path)
        {
            self.stage.evidence.push(path.clone());
        }
        self.stage.stdout_path = path;
        self
    }

    fn evidence(mut self, path: impl Into<String>) -> Self {
        let path = path.into();
        if !self.stage.evidence.contains(&path) {
            self.stage.evidence.push(path);
        }
        self
    }

    fn inputs(mut self, inputs: Vec<Input>) -> Self {
        self.stage.inputs.extend(inputs);
        self
    }

    fn warn_only(mut self) -> Self {
        self.stage.warn_only = true;
        self
    }

    fn evidence_only(mut self, value: bool) -> Self {
        self.stage.evidence_only = value;
        self
    }

    fn certification(mut self) -> Self {
        self.stage.certification = true;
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
                Exclusivity::VISIBLE
            } else {
                Exclusivity::HIDDEN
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
            certification: false,
            allowed_exit_codes: Vec::new(),
            stdout_path: None,
            action: Action::Command { command },
        },
    }
}

/// A scheduled away run of the inner plan. The estimate and facts are report metadata.
pub struct AwayRun<'a> {
    pub plan: &'a Plan,
    pub approval: &'a AwayApproval,
    pub facts: AwayFacts,
    pub out_dir: PathBuf,
    pub estimate_ms: u64,
    /// Injected wall-clock time, Unix milliseconds, for approval freshness.
    pub now_ms: u64,
    /// A resumed run is diagnosis only: it never writes the record or the final verdict.
    pub diagnostic: bool,
    /// The detached helper's state. The CLI creates it before Glance is quit; tests pass None.
    pub watch: Option<&'a mut crate::watch::Watch>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AwayReport {
    pub report: Report,
    pub approval: AwayApproval,
    pub facts: AwayFacts,
    pub out_dir: PathBuf,
    pub estimate_ms: u64,
    /// What happened to the user's own Glance, in the report's own words.
    pub user_glance: Vec<String>,
    /// Set when the reopen or its verification failed, even if the run already failed.
    pub restore_failure: Option<String>,
    /// Milliseconds the user was away, from the start of the run to the final verdict.
    pub away_ms: u64,
    /// True only when the run passed and was not a diagnostic resume. Warnings are listed.
    pub certified: bool,
    pub diagnostic: bool,
    /// The run happened on a Stage Host (ADR 0014): a passing non-diagnostic run is a regression
    /// verdict, not a certification, and exits 0.
    pub stage_host: bool,
    /// Peer-tie and comparison warnings, named in the final block exactly as the old path did.
    pub warnings: Vec<String>,
    /// Every planned stage that did not produce a verdict: a skipped certification stage, a
    /// not-finished stage, or a stage the run stopped before.
    pub not_run: Vec<String>,
    /// The comparison could not judge timing (exit 75); it is named, not treated as a pass.
    pub not_judged: Vec<String>,
    /// Why the positive certification list is not complete. Empty only for a certified run.
    pub certification_problems: Vec<String>,
}

impl AwayReport {
    /// Process exit code for the away command: a Stage Host's passing ADR 0014 regression run
    /// exits 0 without certifying a release; every other uncertified pass stays harness.
    pub fn process_exit_code(&self) -> i32 {
        if self.report.exit_code == 0 && !self.certified && !(self.stage_host && !self.diagnostic) {
            crate::verdict::EXIT_HARNESS
        } else {
            self.report.exit_code
        }
    }
}

/// A copy of the plan without the certification tail, for `--resume` diagnosis. The record and
/// the final verdict are named as deferred, never silently dropped.
pub fn diagnostic_plan(plan: &Plan) -> Plan {
    let mut copy = plan.clone();
    copy.stages.retain(|planned| !planned.stage.certification);
    copy.deferred.push(DeferredStage {
        stage: synthetic_stage(
            "away.diagnostic.certification",
            "certification tail skipped in a diagnostic resume",
            Tier::Hidden,
            StageGroup::AwayRecord,
            99,
            RECORD_MS + FINAL_MS,
            "a resumed run is diagnosis only; it can never write a record or certify a release",
            Action::Command {
                command: CommandSpec::new(portable_true_program()),
            },
        ),
        reason: "the run used --resume; the away certification is one uninterrupted run".to_owned(),
        change: "run without --resume to certify".to_owned(),
        after: None,
    });
    copy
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
    mut request: AwayRun<'_>,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    journal: &mut dyn Journal,
    user_app: &mut dyn UserGlance,
    options: RunOptions<'_>,
) -> AwayReport {
    let started_at = clock.now_ms();
    let mut away_started_unix = clock.unix_ms();
    let mut notes = Vec::new();

    if request.plan.mode != Mode::Away {
        let report = refused_report(
            request.plan,
            clock,
            journal,
            Verdict::environment("run_away needs an away plan".to_owned()),
        );
        return finish_away(
            &request,
            report,
            notes,
            None,
            away_started_unix,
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
            &request,
            report,
            notes,
            None,
            away_started_unix,
            started_at,
            clock,
            journal,
        );
    }

    // Preflight, and one full visible pre-start guard sample, before the user's Glance is
    // inspected or quit. Discord, a call, a playing video, a locked screen or real input
    // refuses here with the app intact.
    let prepared = crate::run::prepare(request.plan, executor, clock, guard, journal);
    if !prepared.ready() {
        let report =
            crate::run::run_prepared(request.plan, prepared, executor, clock, guard, journal);
        return finish_away(
            &request,
            report,
            notes,
            None,
            away_started_unix,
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
                &request,
                report,
                notes,
                None,
                away_started_unix,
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
                &request,
                report,
                notes,
                None,
                away_started_unix,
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
        if let Some(watch) = request.watch.as_deref_mut() {
            // The helper's liveness prefix and `open -g -a` take the `.app` bundle. The fallback
            // is only for a path that is not inside `Contents/MacOS`.
            let app = running
                .app_bundle()
                .unwrap_or_else(|| running.executable.clone());
            drop(watch.reopen(&app));
        }
        match user_guard.quit() {
            Ok(()) => notes.push(format!(
                "quit the user's Glance from {} (pid {}) through the exact-pid helper; it will be reopened in the background",
                running.executable.display(),
                running.pid
            )),
            Err(error) => {
                notes.push(error.message.clone());
                if let Err(stop_error) = crate::run::stop_all(request.plan, executor) {
                    notes.push(format!("session cleanup: {stop_error}"));
                }
                let restore = user_guard.restore();
                user_guard.disarm();
                if let Some(watch) = request.watch.as_deref_mut() {
                    drop(watch.restored());
                }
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
                    &request,
                    report,
                    notes,
                    restore_failure,
                    away_started_unix,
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
    // The user is away from this point: Glance is quit (or was not running) and the visible
    // work is about to start.
    away_started_unix = clock.unix_ms();

    // The hidden watcher must be stopped before the visible stages, exactly as morning.sh does.
    if let Err(error) = guard.stop_hidden_watcher() {
        notes.push(format!("could not stop the hidden watcher: {error}"));
        if let Err(stop_error) = crate::run::stop_all(request.plan, executor) {
            notes.push(format!("session cleanup: {stop_error}"));
        }
        if let Some(user_guard) = user_guard.as_mut() {
            let restore = user_guard.restore();
            user_guard.disarm();
            notes.push(restore.note.clone());
        }
        let report = crate::run::finish_prepared(
            prepared,
            executor,
            clock,
            journal,
            Verdict::environment(format!("stop the hidden watcher: {error}")),
        );
        return finish_away(
            &request,
            report,
            notes,
            None,
            away_started_unix,
            started_at,
            clock,
            journal,
        );
    }

    // A panic in a stage must still end the virtual session. The user-app guard's Drop reopens
    // Glance; this catch runs the same `vsessionctl stop` as every other exit path before the
    // panic resumes.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::run::run_prepared_with(
            request.plan,
            prepared,
            executor,
            clock,
            guard,
            journal,
            options,
        )
    }));
    let mut report = match outcome {
        Ok(report) => report,
        Err(payload) => {
            drop(crate::run::stop_all(request.plan, executor));
            std::panic::resume_unwind(payload);
        }
    };

    if let Err(error) = crate::run::stop_all(request.plan, executor) {
        notes.push(format!("session cleanup: {error}"));
        if report.verdict.is_pass() {
            report.verdict = Verdict::harness(format!("session cleanup: {error}"));
            report.exit_code = report.verdict.exit_code();
        }
    } else {
        notes.push("vsessionctl stop: no virtual session left".to_owned());
    }

    match guard.restart_hidden_watcher() {
        Ok(()) => notes.push("hidden watcher: STOP removed and the watcher is running".to_owned()),
        Err(error) => {
            notes.push(format!("hidden watcher restart failed: {error}"));
            if report.verdict.is_pass() {
                report.verdict =
                    Verdict::harness(format!("the hidden watcher was not restarted: {error}"));
                report.exit_code = report.verdict.exit_code();
            }
        }
    }

    let mut restore_failure = None;
    if let Some(user_guard) = user_guard.as_mut() {
        let restore = user_guard.restore();
        user_guard.disarm();
        notes.push(restore.note.clone());
        if let Some(watch) = request.watch.as_deref_mut() {
            drop(watch.restored());
        }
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
        &request,
        report,
        notes,
        restore_failure,
        away_started_unix,
        started_at,
        clock,
        journal,
    )
}

/// The warnings to show with the verdict. The old bundle continues after a peer-tie warning and a
/// load-flagged comparison (exit 75), and so does this run: no milder and no stricter. An
/// evidence-only measurement is judged by its own typed check instead.
fn certification_warnings(plan: &Plan, report: &Report) -> Vec<String> {
    report
        .stages
        .iter()
        .filter_map(|result| {
            let StageOutcome::Warn { verdict } = &result.status else {
                return None;
            };
            let evidence_only = plan
                .stage(&result.stage_id)
                .map(|planned| planned.stage.evidence_only)
                .unwrap_or(false);
            if evidence_only || result.stage_id == "away.settings.compare" {
                return None;
            }
            let reason = match verdict {
                Verdict::Fail { reason, .. } | Verdict::Environment { reason } => reason.as_str(),
                Verdict::Pass => "warning",
            };
            Some(format!("{}: {reason}", result.stage_id))
        })
        .collect()
}

/// The positive certification list. A run is certified only when every stage that writes or
/// verifies the record ran and passed in this run, a new record verifies with
/// `check-release.sh`, and the final log carries the release-passed line. A skipped, warned or
/// missing certification stage, a stale record or a missing final line is a named problem.
fn certification_problems(
    request: &AwayRun<'_>,
    report: &Report,
    started_unix: u64,
) -> Vec<String> {
    let planned: Vec<&crate::plan::PlannedStage> = request
        .plan
        .stages
        .iter()
        .filter(|planned| planned.stage.certification)
        .collect();
    if planned.is_empty() {
        return Vec::new();
    }
    let mut problems = Vec::new();
    // Every other planned stage must have produced a result in this run too. Pass and the
    // warnings the old bundle continues after are results; unfinished isn't, and only a
    // stage marked optional may be skipped.
    for other in request
        .plan
        .stages
        .iter()
        .filter(|planned| !planned.stage.certification)
    {
        let judged = report.stages.iter().any(|result| {
            result.stage_id == other.stage.id
                && result.stored.is_none()
                && match result.status {
                    StageOutcome::Pass | StageOutcome::Warn { .. } => true,
                    StageOutcome::Skipped { .. } => other.stage.optional,
                    _ => false,
                }
        });
        if !judged {
            problems.push(format!("{}: no result in this run", other.stage.id));
        }
    }
    for planned in &planned {
        match report
            .stages
            .iter()
            .find(|result| result.stage_id == planned.stage.id)
        {
            Some(result)
                if matches!(result.status, StageOutcome::Pass) && result.stored.is_none() => {}
            Some(result) => problems.push(format!(
                "{}: {:?}{}",
                planned.stage.id,
                result.status,
                if result.stored.is_some() {
                    " (a kept pass, not this run)"
                } else {
                    ""
                }
            )),
            None => problems.push(format!("{}: did not run", planned.stage.id)),
        }
    }

    // The new record must exist, be written during this run and verify with the same command
    // the release wrapper uses.
    let calibration_dir = request.plan.host.root.join("tools/vsession/calibration");
    let mut newest_ms = None;
    if let Ok(entries) = std::fs::read_dir(&calibration_dir) {
        for entry in entries.flatten() {
            if entry.path().extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            if let Ok(modified) = entry.metadata().and_then(|metadata| metadata.modified())
                && let Ok(duration) = modified.duration_since(std::time::UNIX_EPOCH)
            {
                let ms = duration.as_millis().min(u128::from(u64::MAX)) as u64;
                newest_ms = Some(newest_ms.map_or(ms, |before: u64| before.max(ms)));
            }
        }
    }
    match newest_ms {
        None => problems.push(format!(
            "no calibration record under {}",
            calibration_dir.display()
        )),
        Some(ms) if ms.saturating_add(2_000) < started_unix => problems.push(format!(
            "the newest calibration record predates this run ({} < {})",
            ms, started_unix
        )),
        Some(_) => {}
    }
    let check_release = request.plan.host.root.join("scripts/check-release.sh");
    let output = std::process::Command::new(&check_release)
        .args([
            "--root",
            &request.plan.host.root.to_string_lossy(),
            "--require-live-app",
            "--app-commit",
            &request.facts.app_commit,
            "--app-code-sha256",
            &request.facts.app_code_sha256,
        ])
        .output();
    match output {
        Ok(output) if output.status.success() => {}
        Ok(output) => problems.push(format!(
            "check-release.sh refused the new record: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )),
        Err(error) => problems.push(format!("run {}: {error}", check_release.display())),
    }

    let final_log = request.out_dir.join("final.log");
    match std::fs::read_to_string(&final_log) {
        Ok(text)
            if text.contains(concat!(
                "RELEASE GATE PASSED: All Glance v",
                env!("CARGO_PKG_VERSION"),
                " "
            )) => {}
        Ok(_) => problems.push(format!(
            "{} has no release-passed line",
            final_log.display()
        )),
        Err(error) => problems.push(format!("read {}: {error}", final_log.display())),
    }
    problems
}

#[allow(clippy::too_many_arguments)]
fn finish_away(
    request: &AwayRun<'_>,
    mut report: Report,
    mut notes: Vec<String>,
    restore_failure: Option<String>,
    away_started_unix: u64,
    started_at: u64,
    clock: &mut dyn Clock,
    journal: &mut dyn Journal,
) -> AwayReport {
    report.elapsed_ms = clock.now_ms().saturating_sub(started_at);
    let warnings = certification_warnings(request.plan, &report);
    let not_judged: Vec<String> = report
        .stages
        .iter()
        .filter_map(|stage| {
            if stage.stage_id != "away.settings.compare" {
                return None;
            }
            match &stage.status {
                StageOutcome::Warn { verdict } => Some(format!(
                    "away.settings.compare: not judged ({})",
                    match verdict {
                        Verdict::Fail { reason, .. } | Verdict::Environment { reason } => {
                            reason.as_str()
                        }
                        Verdict::Pass => "inconclusive",
                    }
                )),
                _ => None,
            }
        })
        .collect();
    // A Stage Host detects regressions; it never certifies a release (ADR 0014), so its passing
    // verdict stands as a regression verdict and is not turned into "not certified".
    let stage_host = request.plan.host.profile == crate::plan::HostProfile::Stage;
    if stage_host {
        notes.push(
            "Stage Host: a regression verdict (paired A/B and absolute invariants); it does not \
             certify a release, which only the reference host's physical panel does (ADR 0014)"
                .to_owned(),
        );
    }
    let certification_planned =
        !stage_host && request.plan.stages.iter().any(|p| p.stage.certification);
    let started_unix = clock.unix_ms().saturating_sub(report.elapsed_ms);
    let certification_problems = if !request.diagnostic && certification_planned {
        certification_problems(request, &report, started_unix)
    } else {
        Vec::new()
    };
    let certified = !request.diagnostic
        && certification_planned
        && certification_problems.is_empty()
        && report.verdict.is_pass();
    if !certified && report.verdict.is_pass() && (certification_planned || request.diagnostic) {
        let reason = if request.diagnostic {
            "diagnostic resume".to_owned()
        } else if certification_problems.is_empty() {
            "a certification stage is missing".to_owned()
        } else {
            certification_problems.join("; ")
        };
        report.verdict = Verdict::harness(format!("not certified: {reason}"));
        report.exit_code = report.verdict.exit_code();
    }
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
            "calibration record draws on {} earlier attempt(s) for {}; a diagnostic resume never certifies",
            kept.len(),
            kept.join(", ")
        ));
    }
    let ran: std::collections::BTreeSet<&str> = report
        .stages
        .iter()
        .map(|stage| stage.stage_id.as_str())
        .collect();
    let mut not_run: Vec<String> = request
        .plan
        .stages
        .iter()
        .filter(|planned| !ran.contains(planned.stage.id.as_str()))
        .map(|planned| format!("{} (did not start)", planned.stage.id))
        .collect();
    for stage in &report.stages {
        match &stage.status {
            StageOutcome::Skipped { reason } => {
                not_run.push(format!("{} ({reason})", stage.stage_id));
            }
            StageOutcome::NotFinished { reason } => {
                not_run.push(format!("{} (not finished: {reason})", stage.stage_id));
            }
            _ => {}
        }
    }
    let skipped = not_run.clone();
    for stage in &report.stages {
        if let StageOutcome::Warn { verdict } = &stage.status {
            let reason = match verdict {
                Verdict::Fail { reason, .. } | Verdict::Environment { reason } => reason.as_str(),
                Verdict::Pass => "warning",
            };
            notes.push(format!("WARN {}: {reason}", stage.stage_id));
        }
    }
    if request.diagnostic {
        notes.push(
            "diagnostic resume: the record and the final verdict were not run; this is not a certification"
                .to_owned(),
        );
    }
    if !skipped.is_empty() {
        notes.push(format!("not run: {}", skipped.join("; ")));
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
        run_id: request.plan.run_id.clone(),
        note: note_text,
        time_ms: clock.now_ms(),
    }));
    let away_ms = clock.unix_ms().saturating_sub(away_started_unix);
    AwayReport {
        report,
        approval: request.approval.clone(),
        facts: request.facts.clone(),
        out_dir: request.out_dir.clone(),
        estimate_ms: request.estimate_ms,
        user_glance: notes,
        restore_failure,
        away_ms,
        certified,
        diagnostic: request.diagnostic,
        stage_host,
        warnings,
        not_run,
        not_judged,
        certification_problems,
    }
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
            lanes: plan.lanes,
            session_slots: plan.session_slots,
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
        bundle_digest: None,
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
        bundle_digest: None,
    }
}

fn fact_change(name: &str) -> String {
    let flag = match name {
        "app commit" => "--app-commit or GLANCE_APP_COMMIT",
        "app code sha256" => "--app-sha or GLANCE_APP_SHA256",
        "app bundle id" => "--app-bundle-id or GLANCE_APP_BUNDLE_ID",
        "Settings open ceiling" => "scripts/release_ceilings.py --get settings.memory.open_mb",
        "Settings closed ceiling" => "scripts/release_ceilings.py --get settings.memory.closed_mb",
        _ => "the corresponding --flag",
    };
    format!("set {name} with {flag} before `run --mode away` (no shared-file change)")
}

/// The final verdict block: passed or failed, numbers against the ceilings, what was not run and
/// how long the user was away.
pub fn render_final_block(report: &AwayReport) -> String {
    let mut lines = Vec::new();
    let verdict = if report.certified {
        "PASSED"
    } else if report.report.verdict.is_pass() && report.stage_host && !report.diagnostic {
        "STAGE REGRESSION PASS (not certified)"
    } else if report.report.verdict.is_pass() {
        "DIAGNOSTIC ONLY (not certified)"
    } else {
        "FAILED"
    };
    lines.push(format!(
        "FINAL: {verdict} ({}); user away {}",
        report.report.verdict.class_name(),
        duration(report.away_ms)
    ));
    if report.diagnostic {
        lines.push(
            "certification: no (diagnostic resume; the record and final verdict were not run)"
                .to_owned(),
        );
    }
    if let Some((open, closed)) = settings_numbers(report) {
        lines.push(format!(
            "settings memory: open {open} MB <= {} MB; closed {closed} MB <= {} MB",
            report.facts.settings_open_mb, report.facts.settings_closed_mb
        ));
    }
    if let Some(known) = known_settings_failures(report) {
        lines.push(format!("settings known (v1.3.4, not blocking): {known}"));
    }
    if let Some(runs) = real_cursor_runs(report) {
        lines.push(format!("real cursor: runs={runs}"));
    }
    lines.push(
        "settings level: shipped (visible Settings stage; no harness level override)".to_owned(),
    );
    lines.push(match &report.report.bundle_digest {
        Some(digest) => format!("bundle: {digest}"),
        None => "bundle: unreadable (the measured app has no whole-bundle digest)".to_owned(),
    });
    if report.warnings.is_empty() {
        lines.push("warnings: none".to_owned());
    } else {
        lines.push(format!("warnings: {}", report.warnings.join("; ")));
    }
    if report.not_judged.is_empty() {
        lines.push("not judged: none".to_owned());
    } else {
        lines.push(format!("not judged: {}", report.not_judged.join("; ")));
    }
    if !report.certification_problems.is_empty() {
        lines.push(format!(
            "certification problems: {}",
            report.certification_problems.join("; ")
        ));
    }
    lines.push(if report.not_run.is_empty() {
        "not run: none".to_owned()
    } else {
        format!("not run: {}", report.not_run.join("; "))
    });
    if !report.report.deferred.is_empty() {
        lines.push(format!(
            "deferred: {}",
            report
                .report
                .deferred
                .iter()
                .map(|entry| entry.stage.id.clone())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    lines.join("\n")
}

fn settings_numbers(report: &AwayReport) -> Option<(String, String)> {
    let text = std::fs::read_to_string(report.out_dir.join("settings-visible.log")).ok()?;
    let open = anchored(&text, "GATE memory_open_mb=")?;
    let closed = anchored(&text, "GATE close10_mb=")?;
    Some((open, closed))
}

fn known_settings_failures(report: &AwayReport) -> Option<String> {
    let text = std::fs::read_to_string(report.out_dir.join("settings-visible.log")).ok()?;
    let known: Vec<String> = text
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("GATE fail="))
        .filter(|fail| crate::checks::is_known_settings_failure(fail))
        .map(|fail| format!("fail={fail}"))
        .collect();
    (!known.is_empty()).then(|| known.join(", "))
}

fn real_cursor_runs(report: &AwayReport) -> Option<i64> {
    let text = std::fs::read_to_string(report.out_dir.join("real-current.txt")).ok()?;
    crate::checks::parse_real_summary(&text, "row2").runs()
}

fn anchored(text: &str, marker: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.strip_prefix(marker))
        .map(|rest| {
            rest.chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect::<String>()
        })
        .filter(|value| !value.is_empty())
}

fn duration(ms: u64) -> String {
    let seconds = ms / 1_000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The detached start: `nohup` ignores SIGHUP, so a dead SSH session cannot kill this run. The
/// parent returns at once; the progress file and the journal are the handles.
pub const NOHUP: &str = "/usr/bin/nohup";

/// The exact argv the detached child gets. `--detach` is a parent-only flag and is removed.
pub fn detach_argv(exe: &std::path::Path, args: &[String]) -> Vec<String> {
    let mut argv = vec![exe.to_string_lossy().into_owned()];
    argv.extend(
        args.iter()
            .filter(|arg| arg.as_str() != "--detach")
            .cloned(),
    );
    argv
}
