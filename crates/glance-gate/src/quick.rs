//! `glance-gate quick`: one logic check, one fast test-app build, then every affected hidden
//! check. The default runs the whole affected set, scripts and repeats included, in the gate's
//! likelihood/cost order and stops at the first hard failure. `--first` is the short version: it
//! runs only what fits the first budget and never calls the result a pass unless everything
//! affected ran. A quick-marked app is refused by any stage that needs the shipped build.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use crate::affected::{AffectedError, Selection, Workspace, changed_paths, select};
use crate::clock::Clock;
use crate::executor::{Executor, Poll, Priority, StopMode};
use crate::guard::Guard;
use crate::journal::{Journal, JournalError, JournalEvent};
use crate::plan::{Host, Plan, PlanError, Request, StageTable, plan as make_plan};
use crate::preflight::{PreflightCheck, PreflightSpec};
use crate::run::{POLL_INTERVAL_MS, Report, RunOptions, StoredPolicy, run_with};
use crate::stage::{AppRole, CommandSpec, Input, Stage, StageGroup, Tier, Tool};
use crate::stored::StoredVerdicts;
use crate::verdict::{FailureClass, StageOutcome, Verdict};

/// The fast test-app cargo profile. It inherits `dev`; `Cargo.toml` records the measured choice.
pub const QUICK_PROFILE: &str = "quick-app";
pub const QUICK_APP_NAME: &str = "GlanceQuick";
/// The tool's rule, not ours: `VSSession.swift` refuses a bundle id outside
/// `com.heyimteee.glance.dev*` and an app outside `~/dev/glance-v13`. The quick build keeps the
/// dev prefix (its own TCC identity and, per ADR 0004, its own data folder) and adds `.quick`.
pub const QUICK_BUNDLE_ID: &str = "com.heyimteee.glance.dev.quick";
/// The marker inside a quick bundle. The runner reads it; the shared gate scripts do not yet.
pub const BUILD_MARKER: &str = "Contents/Resources/GlanceBuildKind";
pub const BUILD_MARKER_VALUE: &str = "quick";
/// `--first` runs affected checks in order until this cost is reached.
pub const QUICK_STAGE_BUDGET_MS: u64 = 6_000;
/// `--first` is its own outcome, never a pass. 3 is unused by the Gate runner.
pub const EXIT_FIRST_CHECKS_OK: i32 = 3;
/// A change only touched sources quick does not build or run. This is not a pass and not the
/// Gate's environment exit either.
pub const EXIT_NOTHING_CHECKED: i32 = 4;
pub const LOGIC_TIMEOUT_MS: u64 = 300_000;
pub const CHECK_TIMEOUT_MS: u64 = 120_000;
pub const BUILD_TIMEOUT_MS: u64 = 600_000;

/// Whether an app bundle was built for the Gate or for quick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildKind {
    Release,
    Quick,
}

impl BuildKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Quick => "quick",
        }
    }
}

/// Read the marker the fast build writes. A missing or unreadable marker is a release bundle: only
/// an explicit `quick` marker changes behavior.
pub fn build_kind(app: &Path) -> BuildKind {
    match std::fs::read_to_string(app.join(BUILD_MARKER)) {
        Ok(text) if text.trim() == BUILD_MARKER_VALUE => BuildKind::Quick,
        _ => BuildKind::Release,
    }
}

/// The quick bundle path. The script writes here, and the hidden plan drives it as the fixed app.
pub fn quick_app_dir(root: &Path) -> PathBuf {
    root.join("dist-quick")
        .join(format!("{QUICK_APP_NAME}.app"))
}

/// The path half of `VSSession.swift`'s identity rule: the app must be under
/// `~/dev/glance-v13` and never under `/Applications`. The tool resolves symlinks and enforces
/// this when it starts; checking before the build turns a late refusal into one clear fix.
/// `None` means the path follows the rule.
pub fn app_path_refusal(app: &Path, home: &Path) -> Option<String> {
    let allowed = home.join("dev/glance-v13");
    if app.starts_with("/Applications") {
        return Some(format!(
            "the quick app {} is under /Applications; move the checkout under {} or pass --app",
            app.display(),
            allowed.display()
        ));
    }
    if app.starts_with(&allowed) {
        return None;
    }
    Some(format!(
        "VSSession refuses an app outside {allowed_dir}: the quick app {app} is outside it; \
         move the checkout under that root or pass --app pointing at a quick build there",
        allowed_dir = allowed.display(),
        app = app.display()
    ))
}

/// A stage that may not use the quick build: visible/real tiers (latency, calibration, memory on
/// the real display), the hidden memory evidence group, and packaging/release scripts typed by
/// their release app or the release-gate tool. Typed from the stage, never from its id text.
pub fn release_only(stage: &Stage) -> bool {
    if stage.tier != Tier::Hidden {
        return true;
    }
    // Evidence-only hidden stages (hidden Settings, hidden memory) belong to the release
    // preparation, not to the affected quick set.
    if stage.evidence_only || stage.group == StageGroup::HiddenMemory {
        return true;
    }
    stage.inputs.iter().any(|input| {
        matches!(
            input,
            Input::App(AppRole::Release) | Input::Tool(Tool::VerifyReleaseGate)
        )
    })
}

/// The ten-run soak is a repetition of the gate, never a quick check.
pub fn soak(stage: &Stage) -> bool {
    stage.group == StageGroup::Soak
}

/// A runnable stage in a plan that uses a quick-marked app is refused before any preflight check
/// starts. A deferred stage is not run, so it does not trigger the refusal.
pub fn quick_build_refusal(plan: &Plan) -> Option<String> {
    let mut quick_apps: Vec<(&str, PathBuf)> = Vec::new();
    for (role, path) in [
        ("fixed", plan.host.app.fixed.clone()),
        ("canary027", plan.host.app.canary027.clone()),
        ("pre076", plan.host.app.pre076.clone()),
        ("canary_activation", plan.host.app.canary_activation.clone()),
        ("release", plan.host.app.release.clone()),
    ] {
        if build_kind(&path) == BuildKind::Quick {
            quick_apps.push((role, path));
        }
    }
    if quick_apps.is_empty() {
        return None;
    }
    let (role, path) = &quick_apps[0];
    plan.stages
        .iter()
        .find(|planned| release_only(&planned.stage))
        .map(|planned| {
            format!(
                "stage {} needs the release build, but the {role} app {} is marked quick",
                planned.stage.id,
                path.display()
            )
        })
}

/// The request the CLI builds. `QuickRequest::new` uses the current process id for the run id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickRequest {
    pub root: PathBuf,
    pub base: String,
    pub run_id: String,
    pub dry_run: bool,
    /// The short version: run only what fits `QUICK_STAGE_BUDGET_MS`; never a pass unless every
    /// affected check ran.
    pub first: bool,
    pub fresh: bool,
    pub app: Option<PathBuf>,
    pub journal: Option<PathBuf>,
    pub store: Option<PathBuf>,
    pub json: bool,
}

impl QuickRequest {
    pub fn new(root: PathBuf, base: impl Into<String>) -> Self {
        Self {
            root,
            base: base.into(),
            run_id: format!("glance-gate-quick-{}", std::process::id()),
            dry_run: false,
            first: false,
            fresh: false,
            app: None,
            journal: None,
            store: None,
            json: false,
        }
    }

    pub fn app_dir(&self) -> PathBuf {
        self.app
            .clone()
            .unwrap_or_else(|| quick_app_dir(&self.root))
    }
}

/// Why a hidden stage did not run in quick. Every stage in the table gets one; nothing is silent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotRunReason {
    /// The changed paths cannot affect this stage.
    Unaffected,
    /// The gate table defers it; quick never runs a deferred stage.
    Deferred(String),
    /// The stage needs the shipped build; a quick-marked app is refused.
    ReleaseOnly,
    /// The ten-run soak belongs to the gate, not quick.
    Soak,
    /// Affected, but after the `--first` budget.
    OverBudget,
    /// Not a hidden-tier stage.
    NotHiddenTier(Tier),
}

impl NotRunReason {
    pub fn describe(&self) -> String {
        match self {
            Self::Unaffected => "not affected by the changed paths".to_owned(),
            Self::Deferred(reason) => format!("deferred in the gate table: {reason}"),
            Self::ReleaseOnly => {
                "needs the shipped build; the quick build is refused by this stage type".to_owned()
            }
            Self::Soak => "the ten-run soak runs in the hidden gate, not quick".to_owned(),
            Self::OverBudget => format!(
                "affected, but after the {QUICK_STAGE_BUDGET_MS} ms --first budget; run the \
                 hidden gate"
            ),
            Self::NotHiddenTier(tier) => {
                format!("not a hidden-tier stage ({})", tier.as_str())
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotRun {
    pub stage_id: String,
    pub reason: NotRunReason,
}

/// A docs or regression check that reads changed files. It runs as its own quick step, not as a
/// note that it was skipped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickCheck {
    pub name: &'static str,
    pub command: CommandSpec,
}

/// The pure quick plan: the command steps, the hidden sub-plan, and the complete not-run table.
#[derive(Clone, Debug)]
pub struct QuickPlan {
    pub request: QuickRequest,
    pub selection: Selection,
    pub logic: CommandSpec,
    pub checks: Vec<QuickCheck>,
    pub build: CommandSpec,
    pub app: PathBuf,
    pub hidden: Option<Plan>,
    /// The number of affected runnable stages, including scripts and repeats.
    pub affected: usize,
    pub not_run: Vec<NotRun>,
    pub notes: Vec<String>,
}

/// The plan is wrong before anything runs. A failed command is a report outcome, not an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickError {
    Affected(AffectedError),
    Plan(PlanError),
    Message(String),
}

impl fmt::Display for QuickError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Affected(error) => write!(f, "{error}"),
            Self::Plan(error) => write!(f, "{error}"),
            Self::Message(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for QuickError {}

impl From<AffectedError> for QuickError {
    fn from(error: AffectedError) -> Self {
        Self::Affected(error)
    }
}

impl From<PlanError> for QuickError {
    fn from(error: PlanError) -> Self {
        Self::Plan(error)
    }
}

/// Collect the change set from git, then plan.
pub fn plan(
    request: &QuickRequest,
    workspace: &Workspace,
    table: &StageTable,
    host: &Host,
) -> Result<QuickPlan, QuickError> {
    let paths = changed_paths(&request.root, &request.base)?;
    plan_for(request, workspace, table, host, &paths)
}

/// The pure plan over an explicit change set. The hidden plan drives the quick bundle as the
/// fixed app, and every table stage is named as run or not run.
pub fn plan_for(
    request: &QuickRequest,
    workspace: &Workspace,
    table: &StageTable,
    host: &Host,
    paths: &[String],
) -> Result<QuickPlan, QuickError> {
    let selection = select(table, workspace, paths);
    let app = request.app_dir();
    let mut host = host.clone();
    host.app.fixed = app.clone();

    let logic = CommandSpec::new(
        request
            .root
            .join("scripts/check-logic.sh")
            .to_string_lossy()
            .into_owned(),
    )
    .args([
        "--root".to_owned(),
        request.root.to_string_lossy().into_owned(),
    ]);
    let checks = planned_checks(request, paths);
    let build = CommandSpec::new(
        request
            .root
            .join("scripts/bundle-macos-quick.sh")
            .to_string_lossy()
            .into_owned(),
    )
    .env("GLANCE_QUICK_APP_NAME", QUICK_APP_NAME)
    .env("GLANCE_QUICK_BUNDLE_ID", QUICK_BUNDLE_ID);

    let selected: BTreeSet<String> = selection
        .stages
        .iter()
        .map(|stage| stage.stage_id.clone())
        .collect();
    let mut reasons: BTreeMap<String, NotRunReason> = BTreeMap::new();
    for stage in &table.stages {
        reasons.insert(
            stage.id.clone(),
            if stage.tier == Tier::Hidden {
                NotRunReason::Unaffected
            } else {
                NotRunReason::NotHiddenTier(stage.tier)
            },
        );
    }
    for entry in &table.deferred {
        reasons.insert(entry.stage.id.clone(), NotRunReason::Unaffected);
    }

    let mut candidates = Vec::new();
    for stage in &table.stages {
        if !selected.contains(&stage.id) {
            continue;
        }
        if stage.tier != Tier::Hidden {
            reasons.insert(stage.id.clone(), NotRunReason::NotHiddenTier(stage.tier));
            continue;
        }
        if release_only(stage) {
            reasons.insert(stage.id.clone(), NotRunReason::ReleaseOnly);
            continue;
        }
        if soak(stage) {
            reasons.insert(stage.id.clone(), NotRunReason::Soak);
            continue;
        }
        candidates.push(stage.clone());
    }

    let mut deferred = Vec::new();
    for entry in &table.deferred {
        if selected.contains(&entry.stage.id) {
            reasons.insert(
                entry.stage.id.clone(),
                NotRunReason::Deferred(entry.reason.clone()),
            );
            deferred.push(entry.clone());
        }
    }

    let ordered = if candidates.is_empty() {
        Vec::new()
    } else {
        let candidate_table = StageTable {
            preflight: quick_preflight(&table.preflight, &candidates),
            stages: candidates,
            deferred: Vec::new(),
        };
        make_plan(
            &candidate_table,
            &Request::hidden(request.run_id.clone()),
            &host,
        )?
        .stages
    };
    let affected = ordered.len();

    let mut run_stages = Vec::new();
    let mut spent = 0_u64;
    for planned in ordered {
        let stage = planned.stage;
        if request.first {
            if spent.saturating_add(stage.cost_ms) > QUICK_STAGE_BUDGET_MS {
                reasons.insert(stage.id.clone(), NotRunReason::OverBudget);
                continue;
            }
            spent = spent.saturating_add(stage.cost_ms);
        }
        run_stages.push(stage);
    }

    let hidden = if run_stages.is_empty() {
        None
    } else {
        let final_table = StageTable {
            preflight: quick_preflight(&table.preflight, &run_stages),
            stages: run_stages,
            deferred: deferred.clone(),
        };
        Some(make_plan(
            &final_table,
            &Request::hidden(request.run_id.clone()),
            &host,
        )?)
    };

    let run_ids: BTreeSet<String> = hidden
        .as_ref()
        .map(|plan| plan.stages.iter().map(|s| s.stage.id.clone()).collect())
        .unwrap_or_default();
    let mut not_run = Vec::new();
    for stage in &table.stages {
        if run_ids.contains(&stage.id) {
            continue;
        }
        not_run.push(NotRun {
            stage_id: stage.id.clone(),
            reason: reasons
                .remove(&stage.id)
                .unwrap_or(NotRunReason::Unaffected),
        });
    }
    for entry in &table.deferred {
        if run_ids.contains(&entry.stage.id) {
            continue;
        }
        not_run.push(NotRun {
            stage_id: entry.stage.id.clone(),
            reason: reasons
                .remove(&entry.stage.id)
                .unwrap_or(NotRunReason::Unaffected),
        });
    }

    let notes = selection.notes.clone();
    Ok(QuickPlan {
        request: request.clone(),
        selection,
        logic,
        checks,
        build,
        app,
        hidden,
        affected,
        not_run,
        notes,
    })
}

/// The preflight checks quick keeps. The shipped-build guard is dropped because quick
/// deliberately drives a quick-marked bundle, and a canary check is dropped unless a stage in
/// `stages` actually uses that canary app. Every other app, path, canary and environment check
/// stays intact.
fn quick_preflight(preflight: &[PreflightCheck], stages: &[Stage]) -> Vec<PreflightCheck> {
    let mut roles: BTreeSet<AppRole> = BTreeSet::new();
    for stage in stages {
        for input in &stage.inputs {
            if let Input::App(role) = input {
                roles.insert(*role);
            }
        }
    }
    preflight
        .iter()
        .filter(|check| {
            if matches!(check.spec, PreflightSpec::AppNotQuick { .. }) {
                return false;
            }
            let canary_role = match check.id.as_str() {
                "preflight.canary.reg027" => Some(AppRole::Canary027),
                "preflight.canary.reg076" => Some(AppRole::Pre076),
                "preflight.canary.activation" => Some(AppRole::CanaryActivation),
                _ => None,
            };
            canary_role.is_none_or(|role| roles.contains(&role))
        })
        .cloned()
        .collect()
}

/// The docs and regression checks are cheap; run them when they read a changed path instead of
/// naming them as not run.
fn planned_checks(request: &QuickRequest, paths: &[String]) -> Vec<QuickCheck> {
    let mut checks = Vec::new();
    if paths.iter().any(|path| docs_check_input(path)) {
        checks.push(QuickCheck {
            name: "docs",
            command: CommandSpec::new(
                request
                    .root
                    .join("scripts/check-docs.sh")
                    .to_string_lossy()
                    .into_owned(),
            )
            .args([
                "--root".to_owned(),
                request.root.to_string_lossy().into_owned(),
            ]),
        });
    }
    if paths.iter().any(|path| regression_check_input(path)) {
        checks.push(QuickCheck {
            name: "regressions",
            command: CommandSpec::new(
                request
                    .root
                    .join("scripts/check-regressions.sh")
                    .to_string_lossy()
                    .into_owned(),
            ),
        });
    }
    checks
}

/// `scripts/check-docs.sh` reads current docs, the workspace manifest, the ceilings file and the
/// parity scenario file. Any docs change can also affect its placeholder/link checks.
fn docs_check_input(path: &str) -> bool {
    path.ends_with(".md")
        || path.ends_with(".ids")
        || path.starts_with("docs/")
        || path == "Cargo.toml"
        || path == "release.toml"
        || path == "crates/glance-e2e/tests/notch_e2e.rs"
}

/// `scripts/check-regressions.sh` runs `regression_guards.rs`, which scans every Rust source for
/// markers and the ledger for rows. A `.rs` or ledger change can break it.
fn regression_check_input(path: &str) -> bool {
    path.ends_with(".rs") || path == "docs/regressions.md" || path == "docs/regressions.ids"
}

/// The outcome of one quick step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickStep {
    pub name: &'static str,
    pub verdict: Verdict,
    pub duration_ms: u64,
    pub detail: String,
}

/// The whole quick result. `FirstChecksOk` is deliberately not a pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickOutcome {
    Pass,
    FirstChecksOk {
        run: usize,
        affected: usize,
        not_run: usize,
    },
    /// The change set named only test or example sources that no quick step and no hidden stage
    /// runs. Something must not read as a pass just because nothing failed.
    NothingChecked {
        unchecked: Vec<String>,
    },
    Fail(Verdict),
    Environment(Verdict),
}

impl QuickOutcome {
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Pass => 0,
            Self::FirstChecksOk { .. } => EXIT_FIRST_CHECKS_OK,
            Self::NothingChecked { .. } => EXIT_NOTHING_CHECKED,
            Self::Fail(verdict) => verdict.exit_code(),
            Self::Environment(verdict) => verdict.exit_code(),
        }
    }

    pub fn is_pass(&self) -> bool {
        matches!(self, Self::Pass)
    }

    pub fn class_name(&self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::FirstChecksOk { .. } => "first_checks_ok",
            Self::NothingChecked { .. } => "nothing_checked",
            Self::Fail(verdict) | Self::Environment(verdict) => verdict.class_name(),
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Self::Pass => format!("verdict: pass (exit {})", self.exit_code()),
            Self::FirstChecksOk {
                run,
                affected,
                not_run,
            } => format!(
                "FIRST CHECKS OK: {run} of {affected} affected checks run, {not_run} not run \
                 (exit {})",
                self.exit_code()
            ),
            Self::NothingChecked { unchecked } => format!(
                "NOTHING CHECKED: no quick step or hidden stage runs {} (exit {})",
                unchecked.join(", "),
                self.exit_code()
            ),
            Self::Fail(_) | Self::Environment(_) => {
                format!("verdict: {} (exit {})", self.class_name(), self.exit_code())
            }
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Fail(Verdict::Fail { reason, .. })
            | Self::Environment(Verdict::Environment { reason }) => Some(reason),
            _ => None,
        }
    }
}

/// One live report per step or stage. The CLI prints it; tests record it. The hidden runner's
/// journal drives `stage_finished`, so a likely failure is visible before the run ends.
pub trait QuickObserver {
    fn step_finished(&mut self, _step: &QuickStep) {}
    fn stage_finished(&mut self, _stage_id: &str, _outcome: &StageOutcome, _duration_ms: u64) {}
}

pub struct SilentObserver;

impl QuickObserver for SilentObserver {}

/// One verdict for the whole quick run, with the time of each step and every stage not run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickReport {
    pub selection: Selection,
    pub steps: Vec<QuickStep>,
    pub hidden: Option<Report>,
    pub not_run: Vec<NotRun>,
    pub notes: Vec<String>,
    pub outcome: QuickOutcome,
    pub exit_code: i32,
    pub elapsed_ms: u64,
}

/// Run logic, the docs/regression checks, the quick build, then every affected hidden check.
/// Stops at the first hard failure. `stored` is the #160 seam; quick reads and records passes
/// unless `--fresh` was given.
pub fn run(
    plan: &QuickPlan,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    journal: &mut dyn Journal,
    observer: &mut dyn QuickObserver,
    stored: Option<&mut dyn StoredVerdicts>,
) -> QuickReport {
    let started = clock.now_ms();
    let mut report = QuickReport {
        selection: plan.selection.clone(),
        steps: Vec::new(),
        hidden: None,
        not_run: plan.not_run.clone(),
        notes: plan.notes.clone(),
        outcome: QuickOutcome::Pass,
        exit_code: 0,
        elapsed_ms: 0,
    };

    let logic = run_step(
        "logic",
        &plan.logic,
        LOGIC_TIMEOUT_MS,
        FailureClass::Product,
        executor,
        clock,
    );
    observer.step_finished(&logic);
    report.steps.push(logic);
    if !report.steps[0].verdict.is_pass() {
        report.outcome = QuickOutcome::Fail(report.steps[0].verdict.clone());
        return finish(report, clock, started);
    }

    for check in &plan.checks {
        let step = run_step(
            check.name,
            &check.command,
            CHECK_TIMEOUT_MS,
            FailureClass::Product,
            executor,
            clock,
        );
        observer.step_finished(&step);
        let failed = !step.verdict.is_pass();
        report.steps.push(step);
        if failed {
            let verdict = report
                .steps
                .last()
                .map(|step| step.verdict.clone())
                .unwrap_or_else(|| Verdict::product("a quick check failed"));
            report.outcome = QuickOutcome::Fail(verdict);
            return finish(report, clock, started);
        }
    }

    let build = run_step(
        "build",
        &plan.build,
        BUILD_TIMEOUT_MS,
        FailureClass::Product,
        executor,
        clock,
    );
    observer.step_finished(&build);
    let build_failed = !build.verdict.is_pass();
    report.steps.push(build);
    if build_failed {
        let verdict = report
            .steps
            .last()
            .map(|step| step.verdict.clone())
            .unwrap_or_else(|| Verdict::product("the quick build failed"));
        report.outcome = QuickOutcome::Fail(verdict);
        return finish(report, clock, started);
    }

    let outcome = match &plan.hidden {
        Some(hidden_plan) => {
            let policy = if plan.request.fresh {
                StoredPolicy::Fresh
            } else {
                StoredPolicy::On
            };
            let mut live = ObserverJournal { journal, observer };
            let hidden = run_with(
                hidden_plan,
                executor,
                clock,
                guard,
                &mut live,
                RunOptions { stored, policy },
            );
            let verdict = hidden.verdict.clone();
            let detail = format!(
                "{} of {} affected check(s)",
                hidden.stages.len(),
                plan.affected
            );
            report.steps.push(QuickStep {
                name: "hidden",
                verdict: verdict.clone(),
                duration_ms: hidden.elapsed_ms,
                detail,
            });
            let run = hidden.stages.len();
            let affected = plan.affected;
            report.hidden = Some(hidden);
            if !verdict.is_pass() {
                if verdict.is_environment() {
                    QuickOutcome::Environment(verdict)
                } else {
                    QuickOutcome::Fail(verdict)
                }
            } else if plan.request.first && run < affected {
                QuickOutcome::FirstChecksOk {
                    run,
                    affected,
                    not_run: affected.saturating_sub(run),
                }
            } else {
                QuickOutcome::Pass
            }
        }
        None if plan.selection.is_empty()
            && !plan.selection.unchecked.is_empty()
            && plan
                .selection
                .changes
                .iter()
                .all(|change| plan.selection.unchecked.contains(&change.path)) =>
        {
            QuickOutcome::NothingChecked {
                unchecked: plan.selection.unchecked.clone(),
            }
        }
        None if plan.selection.is_empty() => QuickOutcome::Pass,
        None if plan.affected == 0 => QuickOutcome::Environment(Verdict::environment(
            "affected stages are all release-only, deferred or soak; run the hidden gate"
                .to_owned(),
        )),
        None if plan.request.first => QuickOutcome::FirstChecksOk {
            run: 0,
            affected: plan.affected,
            not_run: plan.affected,
        },
        None => QuickOutcome::Environment(Verdict::environment(
            "no affected hidden stage is runnable; run the hidden gate".to_owned(),
        )),
    };
    report.outcome = outcome;
    finish(report, clock, started)
}

fn finish(mut report: QuickReport, clock: &mut dyn Clock, started: u64) -> QuickReport {
    report.elapsed_ms = clock.now_ms().saturating_sub(started);
    report.exit_code = report.outcome.exit_code();
    report
}

pub fn stage_status(outcome: &StageOutcome) -> &'static str {
    match outcome {
        StageOutcome::Pass => "pass",
        StageOutcome::Warn { .. } => "warn",
        StageOutcome::Fail { .. } => "FAIL",
        StageOutcome::Skipped { .. } => "skip",
        StageOutcome::NotFinished { .. } => "not finished",
        StageOutcome::Invalid { .. } => "invalid",
    }
}

/// The journal sees each finished hidden stage before the run ends; forward it to the observer.
struct ObserverJournal<'a> {
    journal: &'a mut dyn Journal,
    observer: &'a mut dyn QuickObserver,
}

impl Journal for ObserverJournal<'_> {
    fn record(&mut self, event: JournalEvent) -> Result<(), JournalError> {
        if let JournalEvent::StageFinished {
            stage_id,
            outcome,
            duration_ms,
            ..
        } = &event
        {
            self.observer
                .stage_finished(stage_id, outcome, *duration_ms);
        }
        self.journal.record(event)
    }
}

fn run_step(
    name: &'static str,
    command: &CommandSpec,
    timeout_ms: u64,
    failure_class: FailureClass,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
) -> QuickStep {
    let started = clock.now_ms();
    let verdict = match executor.start(command, Priority::Normal) {
        Err(error) => Verdict::harness(format!("start the {name} step: {error}")),
        Ok(handle) => loop {
            clock.sleep_ms(POLL_INTERVAL_MS);
            if clock.now_ms().saturating_sub(started) > timeout_ms {
                let _stopped = executor.stop(&handle, StopMode::ProcessGroup);
                break Verdict::harness(format!("the {name} step timed out after {timeout_ms} ms"));
            }
            match executor.poll(&handle) {
                Ok(Poll::Finished(status)) if status.is_success() => break Verdict::pass(),
                Ok(Poll::Finished(status)) => {
                    break match failure_class {
                        FailureClass::Product => {
                            Verdict::product(format!("the {name} step failed: {status}"))
                        }
                        FailureClass::Harness => {
                            Verdict::harness(format!("the {name} step failed: {status}"))
                        }
                        FailureClass::Environment => {
                            Verdict::environment(format!("the {name} step could not run: {status}"))
                        }
                    };
                }
                Ok(Poll::Running) => {}
                Err(error) => {
                    let _stopped = executor.stop(&handle, StopMode::ProcessGroup);
                    break Verdict::harness(format!("poll the {name} step: {error}"));
                }
            }
        },
    };
    QuickStep {
        name,
        verdict,
        duration_ms: clock.now_ms().saturating_sub(started),
        detail: command.program.clone(),
    }
}

/// A short line for a report table.
pub fn render_not_run(not_run: &[NotRun]) -> Vec<String> {
    not_run
        .iter()
        .map(|entry| format!("{}: {}", entry.stage_id, entry.reason.describe()))
        .collect()
}

/// `glance-gate quick`'s CLI adapter. The planner and runner stay pure; this is the only place
/// that reads arguments, git, cargo metadata, the clock and the process table.
pub fn command(args: &[String]) -> Result<i32, String> {
    let Some(request) = parse_request(args)? else {
        return Ok(0);
    };
    let root = request.root.clone();
    let host = crate::cli::host_for(root.clone(), Some(request.app_dir()));
    let workspace = Workspace::for_repo(&root).map_err(|error| error.to_string())?;
    let table = crate::catalog::hidden_gate(&host);
    let mut plan = plan(&request, &workspace, &table, &host).map_err(|error| error.to_string())?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.clone());
    let refusal = app_path_refusal(&plan.app, &home);

    if request.dry_run {
        if let Some(refusal) = &refusal {
            plan.notes.push(format!("preflight: {refusal}"));
        }
        if request.json {
            print_json(&plan, None);
        } else {
            print_plan(&plan);
        }
        return Ok(0);
    }
    if host.os != crate::plan::HostOs::MacOs {
        eprintln!(
            "environment: quick builds and drives the Mac app; use `glance-gate quick --dry-run` \
             on Linux"
        );
        return Ok(crate::verdict::EXIT_ENVIRONMENT);
    }
    if let Some(refusal) = refusal {
        eprintln!("environment: {refusal}");
        return Ok(crate::verdict::EXIT_ENVIRONMENT);
    }

    let journal_path =
        crate::cli::journal_path(&host.root, &request.run_id, request.journal.clone());
    let mut journal = crate::journal::FileJournal::create(&journal_path)
        .map_err(|error| format!("journal {}: {error}", journal_path.display()))?;
    let store_path = request
        .store
        .clone()
        .unwrap_or_else(|| host.root.join("target/glance-gate/verdicts"));
    let mut store = crate::stored::VerdictStore::new(store_path);
    let mut executor = crate::process::ProcessExecutor::new(host.clone());
    let mut clock = crate::clock::SystemClock::new();
    #[cfg(target_os = "macos")]
    let mut guard = crate::mac::SystemGuard::new(host.root.clone());
    #[cfg(not(target_os = "macos"))]
    let mut guard = crate::cli::unreachable_guard();
    let mut observer = PrintObserver;
    let report = run(
        &plan,
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
        &mut observer,
        Some(&mut store),
    );
    if request.json {
        print_json(&plan, Some(&report));
    } else {
        print_report(&plan, &report, &journal_path);
    }
    Ok(report.exit_code)
}

fn parse_request(args: &[String]) -> Result<Option<QuickRequest>, String> {
    let root = std::env::current_dir().map_err(|error| error.to_string())?;
    let mut request = QuickRequest::new(root.clone(), crate::affected::default_base(&root));
    let mut base_explicit = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--base" => {
                request.base = args
                    .get(index + 1)
                    .ok_or_else(|| "--base needs a ref".to_owned())?
                    .clone();
                base_explicit = true;
                index += 2;
            }
            "--root" => {
                request.root = PathBuf::from(
                    args.get(index + 1)
                        .ok_or_else(|| "--root needs a directory".to_owned())?,
                );
                index += 2;
            }
            "--app" => {
                request.app = Some(PathBuf::from(
                    args.get(index + 1)
                        .ok_or_else(|| "--app needs a path".to_owned())?,
                ));
                index += 2;
            }
            "--run-id" => {
                request.run_id = args
                    .get(index + 1)
                    .ok_or_else(|| "--run-id needs a value".to_owned())?
                    .clone();
                index += 2;
            }
            "--journal" => {
                request.journal = Some(PathBuf::from(
                    args.get(index + 1)
                        .ok_or_else(|| "--journal needs a path".to_owned())?,
                ));
                index += 2;
            }
            "--store" => {
                request.store = Some(PathBuf::from(
                    args.get(index + 1)
                        .ok_or_else(|| "--store needs a directory".to_owned())?,
                ));
                index += 2;
            }
            "--dry-run" => {
                request.dry_run = true;
                index += 1;
            }
            "--first" => {
                request.first = true;
                index += 1;
            }
            "--fresh" => {
                request.fresh = true;
                index += 1;
            }
            "--json" => {
                request.json = true;
                index += 1;
            }
            "--help" | "-h" => {
                println!("{}", quick_usage());
                return Ok(None);
            }
            other => return Err(format!("unknown argument {other}\n{}", quick_usage())),
        }
    }
    if !base_explicit {
        request.base = crate::affected::default_base(&request.root);
    }
    Ok(Some(request))
}

fn quick_usage() -> String {
    "usage:
  glance-gate quick [--base REF] [--dry-run] [--first] [--root DIR] [--app APP]
                    [--run-id ID] [--journal PATH] [--store DIR] [--fresh] [--json]

quick runs the logic check, check-docs/check-regressions when they read a changed path, builds
the fast test app (cargo profile quick-app into dist-quick/GlanceQuick.app), then every affected
hidden check, scripts and repeats included, in likelihood/cost order. It stops at the first hard
failure and prints each result as it arrives. The final table names every hidden stage that did
not run, so a quick pass is never a gate pass. --first runs only what fits the first 6 s budget
and reports FIRST CHECKS OK (exit 3), never a pass, unless every affected check ran. --dry-run is pure
and works on Linux; the real run needs macOS."
        .to_owned()
}

struct PrintObserver;

impl QuickObserver for PrintObserver {
    fn step_finished(&mut self, step: &QuickStep) {
        println!(
            "step {:<11} {:<6} {} ms  {}",
            step.name,
            if step.verdict.is_pass() {
                "pass"
            } else {
                "FAIL"
            },
            step.duration_ms,
            step.detail
        );
    }

    fn stage_finished(&mut self, stage_id: &str, outcome: &StageOutcome, duration_ms: u64) {
        println!(
            "  stage {:<40} {:<5} {} ms",
            stage_id,
            stage_status(outcome),
            duration_ms
        );
    }
}

fn print_plan(plan: &QuickPlan) {
    println!(
        "Glance gate quick plan (dry run)  base={}  host={}",
        plan.request.base,
        crate::cli::host_for(plan.request.root.clone(), None)
            .os
            .as_str()
    );
    println!(
        "run={}  app={}  mode={}",
        plan.request.run_id,
        plan.app.display(),
        if plan.request.first {
            "first (short)"
        } else {
            "all affected"
        }
    );
    println!("changed paths:");
    if plan.selection.changes.is_empty() {
        println!("  (none)");
    }
    for change in &plan.selection.changes {
        println!("  {}: {}", change.path, change.disposition.reason());
    }
    println!("steps:");
    let mut index = 0;
    index += 1;
    println!("  {index} logic  {}", plan.logic.program);
    for check in &plan.checks {
        index += 1;
        println!("  {index} {}  {}", check.name, check.command.program);
    }
    index += 1;
    println!(
        "  {index} build  {} (profile {QUICK_PROFILE})",
        plan.build.program
    );
    index += 1;
    println!(
        "  {index} hidden {} of {} affected check(s){}",
        plan.hidden
            .as_ref()
            .map(|hidden| hidden.stages.len())
            .unwrap_or(0),
        plan.affected,
        if plan.request.first {
            format!(" (--first budget {QUICK_STAGE_BUDGET_MS} ms)")
        } else {
            String::new()
        }
    );
    println!("selected hidden stages:");
    if let Some(hidden) = &plan.hidden {
        if plan.selection.stages.len() > 12
            && plan
                .hidden
                .as_ref()
                .is_some_and(|h| h.stages.len() == plan.affected)
        {
            println!(
                "  all {} affected stage(s): {}",
                hidden.stages.len(),
                hidden
                    .stages
                    .iter()
                    .map(|planned| planned.stage.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        } else {
            for planned in &hidden.stages {
                let reasons = plan
                    .selection
                    .stages
                    .iter()
                    .find(|stage| stage.stage_id == planned.stage.id)
                    .map(|stage| summarise_reasons(&stage.reasons))
                    .unwrap_or_default();
                if reasons.is_empty() {
                    println!("  {}", planned.stage.id);
                } else {
                    println!("  {}: {reasons}", planned.stage.id);
                }
            }
        }
    } else {
        println!("  (none)");
    }
    for note in &plan.notes {
        println!("note: {note}");
    }
    println!("not run:");
    for line in render_not_run(&plan.not_run) {
        println!("  {line}");
    }
    println!(
        "not in quick mode: the visible, real-cursor and real-display-perf tiers; release \
         packaging; memory, latency and calibration certification"
    );
    println!("verdict: dry run; no command was executed");
}

/// One selected-stage line: the first two reasons plus a count, never the whole cross product.
fn summarise_reasons(reasons: &[String]) -> String {
    let mut summary = reasons
        .iter()
        .take(2)
        .cloned()
        .collect::<Vec<_>>()
        .join("; ");
    if reasons.len() > 2 {
        summary.push_str(&format!(" (+{} more)", reasons.len() - 2));
    }
    summary
}

fn print_report(plan: &QuickPlan, report: &QuickReport, journal_path: &Path) {
    println!(
        "Glance gate quick  base={}  run={}  journal={}",
        plan.request.base,
        plan.request.run_id,
        journal_path.display()
    );
    for step in &report.steps {
        println!(
            "step {:<11} {:<6} {} ms  {}",
            step.name,
            if step.verdict.is_pass() {
                "pass"
            } else {
                "FAIL"
            },
            step.duration_ms,
            step.detail
        );
    }
    println!("{} in {} ms", report.outcome.summary(), report.elapsed_ms);
    if let Some(reason) = report.outcome.reason() {
        println!("reason: {reason}");
    }
    if let Some(hidden) = &report.hidden {
        println!("hidden stages:");
        for stage in &hidden.stages {
            println!(
                "  {:<40} {:<5} {} ms",
                stage.stage_id,
                stage_status(&stage.status),
                stage.duration_ms
            );
        }
    }
    for note in &report.notes {
        println!("note: {note}");
    }
    println!("not run:");
    for line in render_not_run(&report.not_run) {
        println!("  {line}");
    }
    println!(
        "not in quick mode: the visible, real-cursor and real-display-perf tiers; release \
         packaging; memory, latency and calibration certification"
    );
}

fn print_json(plan: &QuickPlan, report: Option<&QuickReport>) {
    let selected: Vec<&str> = plan
        .hidden
        .as_ref()
        .map(|hidden| {
            hidden
                .stages
                .iter()
                .map(|planned| planned.stage.id.as_str())
                .collect()
        })
        .unwrap_or_default();
    let checks: Vec<&str> = plan.checks.iter().map(|check| check.name).collect();
    let not_run: Vec<serde_json::Value> = plan
        .not_run
        .iter()
        .map(|entry| {
            serde_json::json!({
                "stage": entry.stage_id,
                "reason": entry.reason.describe(),
            })
        })
        .collect();
    let mut value = serde_json::json!({
        "schema": 2,
        "base": plan.request.base,
        "run_id": plan.request.run_id,
        "app": plan.app,
        "first_requested": plan.request.first,
        "affected": plan.affected,
        "changed": plan.selection.changes.iter().map(|change| {
            serde_json::json!({
                "path": change.path,
                "reason": change.disposition.reason(),
            })
        }).collect::<Vec<_>>(),
        "steps_planned": {
            "logic": plan.logic.program,
            "checks": checks,
            "build": plan.build.program,
        },
        "selected": selected,
        "not_run": not_run,
        "notes": plan.notes,
    });
    if let Some(report) = report {
        value["outcome"] = serde_json::json!(report.outcome.class_name());
        value["exit_code"] = serde_json::json!(report.exit_code);
        value["elapsed_ms"] = serde_json::json!(report.elapsed_ms);
        value["steps"] = serde_json::json!(
            report
                .steps
                .iter()
                .map(|step| serde_json::json!({
                    "name": step.name,
                    "verdict": step.verdict.class_name(),
                    "duration_ms": step.duration_ms,
                    "detail": step.detail,
                }))
                .collect::<Vec<_>>()
        );
        if let QuickOutcome::NothingChecked { unchecked } = &report.outcome {
            value["nothing_checked"] = serde_json::json!(unchecked);
        }
        if let QuickOutcome::FirstChecksOk {
            run,
            affected,
            not_run,
        } = &report.outcome
        {
            value["first"] = serde_json::json!({
                "run": run,
                "affected": affected,
                "not_run": not_run,
            });
        }
        if let Some(reason) = report.outcome.reason() {
            value["reason"] = serde_json::json!(reason);
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_owned())
    );
}
