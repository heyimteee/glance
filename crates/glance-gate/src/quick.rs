//! `glance-gate quick`: one logic check, one fast test-app build, then the affected hidden
//! scenario checks. The plan is pure; the run uses the same executor, clock, guard and journal
//! seams as the Gate runner. A quick pass names every stage it did not run, and a quick-marked
//! app is refused by any stage that needs the shipped build.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use crate::affected::{AffectedError, Scope, Selection, Workspace, changed_paths, select};
use crate::clock::Clock;
use crate::executor::{Executor, Poll, Priority, StopMode};
use crate::guard::Guard;
use crate::journal::Journal;
use crate::plan::{Host, Plan, PlanError, Request, StageTable, plan as make_plan};
use crate::run::{POLL_INTERVAL_MS, Report, RunOptions, StoredPolicy, run_with};
use crate::stage::{Action, AppRole, CommandSpec, Input, Stage, StageGroup, Tier, Tool};
use crate::stored::StoredVerdicts;
use crate::verdict::{FailureClass, Verdict};

/// The fast test-app cargo profile. It inherits `dev`; `Cargo.toml` records the measured choice.
pub const QUICK_PROFILE: &str = "quick-app";
pub const QUICK_APP_NAME: &str = "GlanceQuick";
pub const QUICK_BUNDLE_ID: &str = "com.heyimteee.glance.quick";
/// The marker inside a quick bundle. The runner reads it; the shared gate scripts do not yet.
pub const BUILD_MARKER: &str = "Contents/Resources/GlanceBuildKind";
pub const BUILD_MARKER_VALUE: &str = "quick";
/// The affected scenario checks quick runs, in plan order, before it stops and names the rest.
/// A Mac edit measured one 4 s session; one standard scenario fits, two do not.
pub const QUICK_STAGE_BUDGET_MS: u64 = 6_000;
pub const LOGIC_TIMEOUT_MS: u64 = 300_000;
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

/// A stage that may not use the quick build: visible/real tiers (latency, calibration, memory on
/// the real display), the hidden memory evidence group, and packaging/release scripts typed by
/// their release app or the release-gate tool. Typed from the stage, never from its id text.
pub fn release_only(stage: &Stage) -> bool {
    if stage.tier != Tier::Hidden {
        return true;
    }
    if stage.group == StageGroup::HiddenMemory {
        return true;
    }
    stage.inputs.iter().any(|input| {
        matches!(
            input,
            Input::App(AppRole::Release) | Input::Tool(Tool::VerifyReleaseGate)
        )
    })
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
    /// Affected, but only a typed scenario stage is a quick check.
    NotAScenario(String),
    /// A repeat of a stage quick already runs once.
    Repeat { first: String },
    /// Affected and affected-check shaped, but after the quick budget.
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
            Self::NotAScenario(reason) => reason.clone(),
            Self::Repeat { first } => format!("repeat of {first}; quick runs it once"),
            Self::OverBudget => format!(
                "affected, but after the {QUICK_STAGE_BUDGET_MS} ms quick budget; run the hidden gate"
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

/// The pure quick plan: the two command steps, the hidden sub-plan, and the complete not-run
/// table.
#[derive(Clone, Debug)]
pub struct QuickPlan {
    pub request: QuickRequest,
    pub selection: Selection,
    pub logic: CommandSpec,
    pub build: CommandSpec,
    pub app: PathBuf,
    pub hidden: Option<Plan>,
    pub not_run: Vec<NotRun>,
    pub notes: Vec<String>,
}

/// The plan is wrong before anything runs. A failed command is a report verdict, not an error.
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
        if selection.scope != Scope::Everything && !matches!(stage.action, Action::Scenario { .. })
        {
            reasons.insert(
                stage.id.clone(),
                NotRunReason::NotAScenario(
                    "affected, but quick runs typed scenario checks only; run the hidden gate"
                        .to_owned(),
                ),
            );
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
            preflight: table.preflight.clone(),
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

    let mut run_stages = Vec::new();
    let mut spent = 0_u64;
    for planned in ordered {
        let stage = planned.stage;
        if selection.scope != Scope::Everything {
            if let Some(base) = repeated_after_first(&stage.id, &selected) {
                reasons.insert(stage.id.clone(), NotRunReason::Repeat { first: base });
                continue;
            }
            if !run_stages.is_empty() && spent.saturating_add(stage.cost_ms) > QUICK_STAGE_BUDGET_MS
            {
                reasons.insert(stage.id.clone(), NotRunReason::OverBudget);
                continue;
            }
        }
        spent = spent.saturating_add(stage.cost_ms);
        run_stages.push(stage);
    }

    let hidden = if run_stages.is_empty() {
        None
    } else {
        let final_table = StageTable {
            preflight: table.preflight.clone(),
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
        build,
        app,
        hidden,
        not_run,
        notes,
    })
}

/// A `.2` or later sibling of a stage quick already runs, so the repeat adds only flake coverage.
fn repeated_after_first(id: &str, selected: &BTreeSet<String>) -> Option<String> {
    let (base, repeat) = id.rsplit_once('.')?;
    let repeat: u32 = repeat.parse().ok()?;
    if repeat <= 1 {
        return None;
    }
    let first = format!("{base}.1");
    selected.contains(&first).then_some(first)
}

/// The outcome of one quick step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickStep {
    pub name: &'static str,
    pub verdict: Verdict,
    pub duration_ms: u64,
    pub detail: String,
}

/// One verdict for the whole quick run, with the time of each step and every stage not run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickReport {
    pub selection: Selection,
    pub steps: Vec<QuickStep>,
    pub hidden: Option<Report>,
    pub not_run: Vec<NotRun>,
    pub notes: Vec<String>,
    pub verdict: Verdict,
    pub exit_code: i32,
    pub elapsed_ms: u64,
}

/// Run logic, then the quick build, then the affected hidden scenarios. Stops at the first hard
/// failure. `stored` is the #160 seam; quick reads and records passes unless `--fresh` was given.
pub fn run(
    plan: &QuickPlan,
    executor: &mut dyn Executor,
    clock: &mut dyn Clock,
    guard: &mut dyn Guard,
    journal: &mut dyn Journal,
    stored: Option<&mut dyn StoredVerdicts>,
) -> QuickReport {
    let started = clock.now_ms();
    let mut report = QuickReport {
        selection: plan.selection.clone(),
        steps: Vec::new(),
        hidden: None,
        not_run: plan.not_run.clone(),
        notes: plan.notes.clone(),
        verdict: Verdict::pass(),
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
    report.verdict = logic.verdict.clone();
    report.steps.push(logic);
    if !report.steps[0].verdict.is_pass() {
        return finish(report, clock, started);
    }

    let build = run_step(
        "build",
        &plan.build,
        BUILD_TIMEOUT_MS,
        FailureClass::Product,
        executor,
        clock,
    );
    report.verdict = build.verdict.clone();
    report.steps.push(build);
    if !report.steps[1].verdict.is_pass() {
        return finish(report, clock, started);
    }

    let hidden_verdict = match &plan.hidden {
        Some(hidden_plan) => {
            let policy = if plan.request.fresh {
                StoredPolicy::Fresh
            } else {
                StoredPolicy::On
            };
            let hidden = run_with(
                hidden_plan,
                executor,
                clock,
                guard,
                journal,
                RunOptions { stored, policy },
            );
            let verdict = hidden.verdict.clone();
            let detail = format!("{} hidden stage(s)", hidden.stages.len());
            report.steps.push(QuickStep {
                name: "hidden",
                verdict: verdict.clone(),
                duration_ms: hidden.elapsed_ms,
                detail,
            });
            report.hidden = Some(hidden);
            verdict
        }
        None if plan.selection.is_empty() => {
            report.steps.push(QuickStep {
                name: "hidden",
                verdict: Verdict::pass(),
                duration_ms: 0,
                detail: "no hidden stage is affected".to_owned(),
            });
            Verdict::pass()
        }
        None => {
            let verdict = Verdict::environment(
                "affected hidden stages exist, but none is a quick scenario check; run the \
                 hidden gate"
                    .to_owned(),
            );
            report.steps.push(QuickStep {
                name: "hidden",
                verdict: verdict.clone(),
                duration_ms: 0,
                detail: "no quick hidden check covers this change".to_owned(),
            });
            verdict
        }
    };
    report.verdict = hidden_verdict;
    finish(report, clock, started)
}

fn finish(mut report: QuickReport, clock: &mut dyn Clock, started: u64) -> QuickReport {
    report.elapsed_ms = clock.now_ms().saturating_sub(started);
    report.exit_code = report.verdict.exit_code();
    report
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
    let mut host = Host::for_repo(root.clone());
    if let Some(app) = &request.app {
        host.app.fixed = app.clone();
    }
    if host.os == crate::plan::HostOs::MacOs && host.macos_build.is_none() {
        host.macos_build = sw_vers();
    }
    let workspace = Workspace::for_repo(&root).map_err(|error| error.to_string())?;
    let table = crate::catalog::hidden_gate(&host);
    let plan = plan(&request, &workspace, &table, &host).map_err(|error| error.to_string())?;

    if request.dry_run {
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

    let journal_path = request.journal.clone().unwrap_or_else(|| {
        host.root
            .join("target/glance-gate")
            .join(format!("{}.jsonl", request.run_id))
    });
    if let Some(parent) = journal_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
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
    let mut guard = unreachable_guard();
    let report = run(
        &plan,
        &mut executor,
        &mut clock,
        &mut guard,
        &mut journal,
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
  glance-gate quick [--base REF] [--dry-run] [--root DIR] [--app APP]
                    [--run-id ID] [--journal PATH] [--store DIR] [--fresh] [--json]

quick runs the logic check, builds the fast test app (cargo profile quick-app into
dist-quick/GlanceQuick.app) and then the affected hidden scenario checks. It stops at the first
hard failure and prints one verdict with a time per step. The final table names every hidden
stage that did not run, so a quick pass is never a gate pass. --dry-run is pure and works on
Linux; the real run needs macOS."
        .to_owned()
}

fn sw_vers() -> Option<String> {
    let output = std::process::Command::new("/usr/bin/sw_vers")
        .arg("-buildVersion")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[cfg(not(target_os = "macos"))]
fn unreachable_guard() -> impl Guard {
    struct NoGuard;
    impl Guard for NoGuard {
        fn sample(
            &mut self,
            _sample: crate::guard::GuardSample,
        ) -> Result<crate::guard::GuardSnapshot, crate::guard::GuardError> {
            Err(crate::guard::GuardError::new("no guard on this host"))
        }
    }
    NoGuard
}

fn print_plan(plan: &QuickPlan) {
    println!(
        "Glance gate quick plan (dry run)  base={}  host={}",
        plan.request.base,
        Host::for_repo(plan.request.root.clone()).os.as_str()
    );
    println!("run={}  app={}", plan.request.run_id, plan.app.display());
    println!("changed paths:");
    if plan.selection.changes.is_empty() {
        println!("  (none)");
    }
    for change in &plan.selection.changes {
        println!("  {}: {}", change.path, change.disposition.reason());
    }
    println!("steps:");
    println!("  1 logic  {}", plan.logic.program);
    println!(
        "  2 build  {} (profile {QUICK_PROFILE})",
        plan.build.program
    );
    println!(
        "  3 hidden {} affected stage(s)",
        plan.hidden
            .as_ref()
            .map(|hidden| hidden.stages.len())
            .unwrap_or(0)
    );
    println!("selected hidden stages:");
    if let Some(hidden) = &plan.hidden {
        if plan.selection.scope == Scope::Everything {
            println!(
                "  all {} hidden stage(s): {}",
                hidden.stages.len(),
                hidden
                    .stages
                    .iter()
                    .map(|planned| planned.stage.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            if let Some(reason) = plan
                .selection
                .changes
                .iter()
                .find(|change| change.disposition.is_everything())
            {
                println!("  why: {}", reason.disposition.reason());
            }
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
            "step {:<6} {:<7} {} ms  {}",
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
    println!(
        "verdict: {} (exit {}) in {} ms",
        report.verdict.class_name(),
        report.exit_code,
        report.elapsed_ms
    );
    if let Some(hidden) = &report.hidden {
        println!("hidden stages:");
        for stage in &hidden.stages {
            println!(
                "  {:<40} {} {} ms",
                stage.stage_id,
                match &stage.status {
                    crate::verdict::StageOutcome::Pass => "pass",
                    crate::verdict::StageOutcome::Warn { .. } => "warn",
                    crate::verdict::StageOutcome::Fail { .. } => "FAIL",
                    crate::verdict::StageOutcome::Skipped { .. } => "skip",
                },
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
        "schema": 1,
        "base": plan.request.base,
        "run_id": plan.request.run_id,
        "app": plan.app,
        "changed": plan.selection.changes.iter().map(|change| {
            serde_json::json!({
                "path": change.path,
                "reason": change.disposition.reason(),
            })
        }).collect::<Vec<_>>(),
        "selected": selected,
        "not_run": not_run,
        "notes": plan.notes,
    });
    if let Some(report) = report {
        value["verdict"] = serde_json::json!(report.verdict.class_name());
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
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_owned())
    );
}
