//! The walk: preflight, every stage command, the checks between stages, the report and the
//! record. It is a fake execution: no stage process is started. Outputs are tracked as produced
//! paths, so a check or a later command that reads something no earlier stage wrote is a finding.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use crate::away::AwaySettings;
use crate::clock::Clock;
use crate::executor::{
    Executor, ExecutorError, ExitStatus, Poll, Priority, ProcessHandle, StopMode,
};
use crate::guard::{DeviceUse, Guard, GuardError, GuardSample, GuardSnapshot, WatcherHealth};
use crate::journal::{JournalEvent, VecJournal};
use crate::plan::{AwayApproval, Plan, check_approval_time};
use crate::preflight::{PreflightCheck, PreflightResult, PreflightSpec};
use crate::run::{RunOptions, run_with};
use crate::stage::{
    Action, AppRole, ArtifactCheck, CheckFinding, CommandSpec, Input, ScenarioExpectation, Stage,
};
use crate::stored::ResolvedInput;
use crate::verdict::StageOutcome;

use super::facts::{Fact, HostFacts};
use super::scripts::{self, Script};
use super::{Finding, Note, Request, Scope};

/// The calibration writer's evidence list. The record reads these documents; the rehearsal must
/// see an earlier producer for each, exactly as the writer will.
const CALIBRATION_EVIDENCE: &[&str] = &[
    "real-current.txt",
    "real-reg154.txt",
    "settings-visible.log",
    "settings-hidden/gate.log",
    "settings-hidden/load.log",
    "settings-hidden/summary.json",
    "settings-compare.json",
    "hidden-chain.json",
];

const MIN_FREE_DISK_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub(crate) struct Walked {
    pub stages: usize,
    pub checks: usize,
}

pub(crate) fn walk(
    request: &Request<'_>,
    facts: &dyn HostFacts,
    findings: &mut Vec<Finding>,
    notes: &mut Vec<Note>,
) -> Walked {
    let mut walk = Walk {
        request,
        facts,
        findings,
        notes,
        produced: BTreeMap::new(),
        scripts: BTreeMap::new(),
        reported_syntax: BTreeSet::new(),
        checked_sessions: BTreeSet::new(),
        reported_env: BTreeSet::new(),
        reported_bash32: BTreeSet::new(),
        reported_source: BTreeSet::new(),
        checks: 0,
    };
    walk.plan_basics();
    walk.preflight();
    walk.stages();
    walk.record_and_report();
    dedupe_notes(walk.notes);
    Walked {
        stages: walk.request.plan.stages.len(),
        checks: walk.checks,
    }
}

fn dedupe_notes(notes: &mut Vec<Note>) {
    let mut seen = BTreeSet::new();
    notes.retain(|note| seen.insert((note.code.clone(), note.detail.clone())));
}

struct Walk<'a> {
    request: &'a Request<'a>,
    facts: &'a dyn HostFacts,
    findings: &'a mut Vec<Finding>,
    notes: &'a mut Vec<Note>,
    /// Paths produced by an earlier preflight or stage, with the producer's id.
    produced: BTreeMap<PathBuf, String>,
    scripts: BTreeMap<PathBuf, Result<Script, String>>,
    reported_syntax: BTreeSet<PathBuf>,
    checked_sessions: BTreeSet<PathBuf>,
    reported_env: BTreeSet<(PathBuf, String)>,
    reported_bash32: BTreeSet<(PathBuf, String)>,
    reported_source: BTreeSet<(PathBuf, PathBuf)>,
    checks: usize,
}

impl Walk<'_> {
    fn finding(&mut self, code: &str, problem: String, fix: String) {
        self.findings.push(Finding::new(code, problem, fix));
    }

    fn note(&mut self, code: &str, detail: impl Into<String>) {
        self.notes.push(Note::new(code, detail));
    }

    fn plan_basics(&mut self) {
        let plan = self.request.plan;
        if plan.run_id.trim().is_empty() {
            self.finding(
                "plan.run-id",
                "the plan has no run id".to_owned(),
                "give the run a non-empty --run-id".to_owned(),
            );
        }
        let mut ids = BTreeSet::new();
        for (index, planned) in plan.stages.iter().enumerate() {
            if !ids.insert(planned.stage.id.clone()) {
                self.finding(
                    "plan.duplicate-stage",
                    format!("stage {} appears twice", planned.stage.id),
                    "give every stage a unique id".to_owned(),
                );
            }
            if planned.sequence != (index + 1) as u32 {
                self.finding(
                    "plan.sequence",
                    format!(
                        "stage {} has sequence {} but is at position {}",
                        planned.stage.id,
                        planned.sequence,
                        index + 1
                    ),
                    "renumber the plan from 1 without gaps".to_owned(),
                );
            }
            if planned.stage.requires_away_approval() && !plan.away_approved {
                self.finding(
                    "plan.approval-required",
                    format!(
                        "stage {} is visible or real-cursor but the plan has no away approval",
                        planned.stage.id
                    ),
                    "plan the run with the user's typed away approval".to_owned(),
                );
            }
        }
        if plan.host.root != self.request.root {
            self.finding(
                "plan.root",
                format!(
                    "the plan was made for {}, the rehearsal walks {}",
                    plan.host.root.display(),
                    self.request.root.display()
                ),
                "re-plan from the checkout being rehearsed".to_owned(),
            );
        }
        if plan.approval.is_none() {
            self.finding(
                "plan.approval-missing",
                "the plan has no typed away approval".to_owned(),
                "plan the run with the user's words and the time they said them".to_owned(),
            );
        }
        if let Some(plan_approval) = &plan.approval
            && plan_approval != self.request.approval
        {
            self.finding(
                "plan.approval",
                "the plan and the rehearsal carry different approvals".to_owned(),
                "re-plan with the same approval the run will use".to_owned(),
            );
        }
        if plan.mode != crate::plan::Mode::Away {
            self.finding(
                "plan.mode",
                format!(
                    "the rehearsal walks a {} plan, not an away path",
                    plan.mode.as_str()
                ),
                "walk the away or release path built by `rehearse --for`".to_owned(),
            );
        }
    }

    fn preflight(&mut self) {
        let checks = self.request.plan.preflight.clone();
        for check in &checks {
            self.check_preflight(check);
        }
    }

    fn check_preflight(&mut self, check: &PreflightCheck) {
        match &check.spec {
            PreflightSpec::EnvUnset { name } => {
                if std::env::var_os(name).is_some_and(|value| !value.is_empty()) {
                    self.finding(
                        "preflight.env",
                        format!("{name} is set; this path refuses it"),
                        format!("unset {name} for the run"),
                    );
                }
            }
            PreflightSpec::PathPrefixRefused { path, prefix } => {
                if path.starts_with(prefix) {
                    self.finding(
                        "preflight.prefix",
                        format!("{path} starts with the refused prefix {prefix}"),
                        "point the plan at a test app outside /Applications".to_owned(),
                    );
                }
            }
            PreflightSpec::PathExists { path } => {
                self.check_host_path(Path::new(path), "preflight.path", None);
            }
            PreflightSpec::BundleIdNot { app, forbidden } => {
                let path = Path::new(app);
                if let Some(bundle) = plist_value(path, "CFBundleIdentifier") {
                    if &bundle == forbidden {
                        self.finding(
                            "preflight.bundle-id",
                            format!("{app} is the production bundle {bundle}"),
                            "use a dev/test app bundle".to_owned(),
                        );
                    }
                } else {
                    self.note(
                        "host.app-plist",
                        format!("{} has no readable Info.plist on this host", path.display()),
                    );
                }
            }
            PreflightSpec::CanaryIdentity { app, identity, key } => {
                self.check_canary(Path::new(app), Path::new(identity), key);
            }
            PreflightSpec::CurrentSessionAbsent { marker: _ } => {
                // The runtime host-fact pass owns the session marker and its lock; checking it
                // twice would report the same stale session twice.
            }
            PreflightSpec::Python {
                program,
                code,
                args,
            } => {
                check_host_program(self, program);
                for arg in args {
                    if Path::new(arg).extension().and_then(|value| value.to_str()) == Some("swift")
                        && !Path::new(arg).is_file()
                    {
                        self.check_host_path(Path::new(arg), "preflight.script", None);
                    }
                }
                if !code.is_empty() && !program.is_empty() {
                    let compiled = Command::new(program)
                        .args([
                            "-c",
                            "import sys; compile(sys.stdin.read(), '<preflight>', 'exec')",
                        ])
                        .stdin(std::process::Stdio::piped())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::piped())
                        .spawn()
                        .and_then(|mut child| {
                            use std::io::Write;
                            if let Some(stdin) = child.stdin.as_mut() {
                                stdin.write_all(code.as_bytes())?;
                            }
                            child.wait_with_output()
                        });
                    if let Ok(output) = compiled
                        && !output.status.success()
                    {
                        self.finding(
                            "preflight.python",
                            format!(
                                "the inline preflight guard does not compile: {}",
                                String::from_utf8_lossy(&output.stderr).trim()
                            ),
                            "fix the guard or the Python interpreter".to_owned(),
                        );
                    }
                }
            }
            PreflightSpec::Command { command } => {
                self.check_command_for(None, command);
                self.register_preflight_producers(check, command);
            }
            PreflightSpec::CommandIfMissing { probe, command } => {
                let probe_path = Path::new(probe);
                if !probe_path.is_file() {
                    self.check_command_for(None, command);
                    self.produced
                        .insert(probe_path.to_path_buf(), format!("preflight {}", check.id));
                }
            }
            PreflightSpec::OptionalCommand { command } => {
                if let Some(program) = program_path(self.request.root, &command.program) {
                    if !program.is_file() {
                        self.note(
                            "host.optional-program",
                            format!("{} is absent on this host", command.program),
                        );
                    } else {
                        self.check_command_for(None, command);
                    }
                } else {
                    self.note(
                        "host.optional-program",
                        format!("{} is not on PATH", command.program),
                    );
                }
            }
        }
    }

    fn register_preflight_producers(&mut self, check: &PreflightCheck, command: &CommandSpec) {
        let host = &self.request.plan.host;
        let producer = format!("preflight {}", check.id);
        let outputs: Vec<PathBuf> = match check.id.as_str() {
            "preflight.build.dylib" => vec![host.tools.dylib.clone()],
            "preflight.build.ctl" => vec![host.tools.ctl.clone()],
            "preflight.build.scenario" => vec![host.tools.scenario.clone()],
            "preflight.build.dylib-tests" => Vec::new(),
            _ => {
                if command.program.ends_with("user-input/build.sh") {
                    vec![
                        self.request
                            .root
                            .join("tools/vsession/user-input/build/user-input-detect"),
                    ]
                } else {
                    Vec::new()
                }
            }
        };
        for output in outputs {
            self.produced.insert(normalize(&output), producer.clone());
        }
    }

    fn stages(&mut self) {
        let planned = self.request.plan.stages.clone();
        for item in &planned {
            let stage = &item.stage;
            if self.request.scope == Scope::Release && stage.id == "away.record.calibration" {
                // The record is a producer like any other; release checks read it later.
            }
            match &stage.action {
                Action::Command { command } => {
                    self.check_command_for(Some(stage), command);
                }
                Action::Scenario {
                    command,
                    scenario,
                    expectation,
                } => {
                    self.check_command_for(Some(stage), command);
                    if scenario.trim().is_empty() {
                        self.finding(
                            "script.scenario",
                            format!("stage {} has an empty scenario name", stage.id),
                            "name the scenario the tool will run".to_owned(),
                        );
                    }
                    if let ScenarioExpectation::Canary { must_fail } = expectation
                        && must_fail.is_empty()
                    {
                        self.finding(
                            "script.canary",
                            format!("canary stage {} names no check to fail", stage.id),
                            "give the canary at least one expected failing check".to_owned(),
                        );
                    }
                }
                Action::Check { check } => {
                    self.checks += 1;
                    self.check_artifact(stage, check);
                }
            }
            self.register_stage_outputs(stage);
            self.register_stage_specials(stage);
        }
    }

    fn check_command_for(&mut self, stage: Option<&Stage>, command: &CommandSpec) {
        let label = stage
            .map(|stage| format!("stage {}", stage.id))
            .unwrap_or_else(|| "preflight".to_owned());
        self.check_program(&label, command);

        for (index, arg) in command.args.iter().enumerate() {
            self.check_argument(stage, command, index, arg);
        }

        if let (Some(app), Some(expected)) = (
            command.env.get("GLANCE_REAL_INPUT_APP"),
            command.env.get("GLANCE_REAL_INPUT_BUNDLE_ID"),
        ) && let Some(actual) = plist_value(Path::new(app), "CFBundleIdentifier")
            && actual != *expected
        {
            self.finding(
                "app.identity",
                format!("{label} uses {app} as bundle {actual}, but the stage declares {expected}"),
                "point the stage at the app whose bundle id it declares".to_owned(),
            );
        }

        let mut scripts: BTreeSet<PathBuf> = BTreeSet::new();
        if let Some(program) = self.repo_program(&command.program)
            && is_script(&program)
        {
            scripts.insert(program);
        }
        for arg in &command.args {
            if let Some(path) = self.repo_program(arg)
                && is_script(&path)
            {
                scripts.insert(path);
            }
        }
        if let Some(stage) = stage {
            for input in &stage.inputs {
                if let Input::Script(path) = input {
                    let full = self.request.root.join(path);
                    if is_script(&full) {
                        scripts.insert(full);
                    }
                }
            }
        }
        for script in scripts {
            self.check_script(&label, &script, &command.env, stage.is_none());
        }
    }

    fn check_program(&mut self, label: &str, command: &CommandSpec) {
        let program = &command.program;
        if let Some(path) = self.repo_program(program) {
            if self.produced.contains_key(&normalize(&path)) {
                return;
            }
            if !path.exists() {
                // A tool the plan builds is produced by a preflight with a known output; the
                // producer map is registered before the stages. Anything else is missing.
                self.finding(
                    "path.missing",
                    format!("{label} runs {}, which does not exist", path.display()),
                    format!("restore {} or add the stage that builds it", path.display()),
                );
                return;
            }
            if is_script(&path) && !is_executable(&path) {
                self.finding(
                    "script.not-executable",
                    format!("{label} runs {}, which is not executable", path.display()),
                    format!("chmod +x {}", path.display()),
                );
            }
            return;
        }
        if let Some(path) = self.under_out(Path::new(program)) {
            if !self.produced.contains_key(&path) {
                self.finding(
                    "path.not-produced",
                    format!("{label} runs {program}, which no earlier stage produces"),
                    "move the producing stage before this one".to_owned(),
                );
            }
            return;
        }
        if is_absolute(program) {
            let path = Path::new(program);
            if path.is_file() {
                if is_script(path) && !is_executable(path) {
                    self.finding(
                        "script.not-executable",
                        format!("{label} runs {}, which is not executable", path.display()),
                        format!("chmod +x {}", path.display()),
                    );
                }
            } else if self.facts.os() == crate::plan::HostOs::MacOs {
                self.finding(
                    "path.missing",
                    format!("{label} runs {program}, which is missing on this Mac"),
                    format!("install {program}"),
                );
            } else {
                self.note(
                    "host.tool",
                    format!("{program} is a Mac tool; this host cannot run it"),
                );
            }
            return;
        }
        check_host_program(self, program);
    }

    fn check_argument(
        &mut self,
        stage: Option<&Stage>,
        command: &CommandSpec,
        index: usize,
        arg: &str,
    ) {
        let label = stage
            .map(|stage| format!("stage {}", stage.id))
            .unwrap_or_else(|| "preflight".to_owned());
        if arg == "--user-approved-away"
            && let Some(value) = command.args.get(index + 1)
            && value != self.request.approval.words()
            && value != "<approval>"
        {
            self.finding(
                "plan.approval-arg",
                format!("{label} passes {value:?} as the away approval, not the user's words"),
                "pass the typed approval words to the stage".to_owned(),
            );
        }
        if is_output_argument(command.args.as_slice(), index) {
            return;
        }
        if let Some(path) = self.repo_program(arg) {
            if !path.exists() {
                self.finding(
                    "path.missing",
                    format!("{label} reads {}, which does not exist", path.display()),
                    format!("restore {}", path.display()),
                );
            }
            return;
        }
        if let Some(path) = self.under_out(Path::new(arg)) {
            if self.is_out_dir(Path::new(arg)) {
                return;
            }
            if !self.produced.contains_key(&path) {
                self.finding(
                    "path.not-produced",
                    format!("{label} reads {arg}, which no earlier stage produces"),
                    "move the producing stage before this one".to_owned(),
                );
            }
        }
    }

    fn check_script(
        &mut self,
        label: &str,
        path: &Path,
        env: &BTreeMap<String, String>,
        preflight: bool,
    ) {
        let mut script = match self.script(path) {
            Ok(script) => script,
            Err(error) => {
                self.finding(
                    "script.read",
                    format!("{label} runs {error}"),
                    "restore the script or remove the stage".to_owned(),
                );
                return;
            }
        };
        if let Some(error) = &script.syntax_error
            && self.reported_syntax.insert(path.to_path_buf())
        {
            self.finding(
                "script.syntax",
                format!("{} is not valid: {error}", path.display()),
                format!("fix the syntax; check with {}", script.interpreter.as_str()),
            );
        }
        if let Some(kind) = match script.interpreter {
            scripts::Interpreter::Swift => Some("Swift"),
            scripts::Interpreter::Other(_) => Some("an unknown interpreter"),
            _ => None,
        } {
            self.note(
                "script.not-checked",
                format!("{} is {kind}; only the Mac build checks it", path.display()),
            );
        }
        for missing in &script.missing_sources {
            if self
                .reported_source
                .insert((path.to_path_buf(), missing.clone()))
            {
                self.finding(
                    "script.source-missing",
                    format!(
                        "{} sources {}, which does not exist",
                        path.display(),
                        missing.display()
                    ),
                    format!("restore {}", missing.display()),
                );
            }
        }
        let mut sources = Vec::new();
        for source in &script.sources {
            if let Ok(source) = self.script(source) {
                if let Some(error) = &source.syntax_error
                    && self.reported_syntax.insert(source.path.clone())
                {
                    self.finding(
                        "script.syntax",
                        format!(
                            "{} (sourced by {}) is not valid: {error}",
                            source.path.display(),
                            path.display()
                        ),
                        format!("fix the syntax in {}", source.path.display()),
                    );
                }
                sources.push(source);
            }
        }
        scripts::merge_sources(&mut script, &sources);
        for array in &script.unguarded_arrays {
            if self
                .reported_bash32
                .insert((path.to_path_buf(), array.clone()))
            {
                self.findings.push(
                    Finding::new(
                        "script.bash32",
                        format!(
                            "{} expands ${{{array}[@]}} without a guard; macOS bash 3.2 rejects an empty array under set -u",
                            path.display()
                        ),
                        format!("use ${{{array}[@]+${{{array}[@]}}}} or test the length first"),
                    )
                    .incident("2026-12-06: an empty FEATURES array broke bundle-macos.sh on bash 3.2 (#104)"),
                );
            }
        }
        let required = script.required(env);
        if !required.is_empty() {
            let names = required.into_iter().collect::<Vec<_>>().join(", ");
            if !self
                .reported_env
                .insert((path.to_path_buf(), names.clone()))
            {
                return;
            }
            let code = if preflight {
                "preflight.script-env"
            } else {
                "script.env"
            };
            self.findings.push(
                Finding::new(
                    code,
                    format!(
                        "{label} runs {}, which requires {names} under set -u, but the stage does not declare it",
                        path.display()
                    ),
                    format!("add {names} to the stage environment"),
                )
                .incident(
                    "2026-12-07 17:25: an away wrapper dropped GLANCE_453E07B_APP and GLANCE_WRAPPER_QUIET; the bundle tried git clone and exited 128 (STATE.md)",
                ),
            );
        }
    }

    fn script(&mut self, path: &Path) -> Result<Script, String> {
        if let Some(cached) = self.scripts.get(path) {
            return cached.clone();
        }
        let script = scripts::read(path, self.request.root);
        self.scripts.insert(path.to_path_buf(), script.clone());
        script
    }

    fn check_artifact(&mut self, stage: &Stage, check: &ArtifactCheck) {
        for path in artifact_paths(check) {
            self.require_produced(&stage.id, &path);
        }
    }

    fn require_produced(&mut self, stage: &str, path: &Path) {
        let normal = normalize(path);
        if !self.produced.contains_key(&normal) {
            let producer = self
                .produced
                .iter()
                .find(|(produced, _)| produced.ends_with(path))
                .map(|(_, by)| by.clone());
            let detail = producer
                .map(|by| format!("; the closest producer is {by}"))
                .unwrap_or_default();
            self.finding(
                "path.not-produced",
                format!(
                    "stage {stage} reads {}, which no earlier stage produces{detail}",
                    path.display()
                ),
                "move the producing stage before this check, or add the missing output".to_owned(),
            );
        }
    }

    fn register_stage_outputs(&mut self, stage: &Stage) {
        let producer = format!("stage {}", stage.id);
        if let Some(path) = &stage.stdout_path {
            self.produced
                .insert(normalize(Path::new(path)), producer.clone());
        }
        for path in &stage.evidence {
            self.produced
                .insert(normalize(Path::new(path)), producer.clone());
        }
    }

    fn register_stage_specials(&mut self, stage: &Stage) {
        let producer = format!("stage {}", stage.id);
        match stage.id.as_str() {
            "away.peer.build" => {
                self.produced.insert(
                    normalize(
                        &self
                            .request
                            .root
                            .join("tools/vsession/peer/dist/GlancePeer.app"),
                    ),
                    producer.clone(),
                );
            }
            "away.record.calibration" => {
                // The writer names its record by a hash; the whole directory is its output.
                self.produced.insert(
                    normalize(&self.request.root.join("tools/vsession/calibration")),
                    producer.clone(),
                );
            }
            _ => {}
        }
    }

    fn record_and_report(&mut self) {
        let plan = self.request.plan.clone();
        let out_dir = plan.out_dir.clone().or_else(|| {
            plan.stages
                .iter()
                .find(|planned| planned.stage.id == "away.record.calibration")
                .and_then(|planned| match &planned.stage.action {
                    Action::Command { command } => run_dir_arg(&command.args),
                    _ => None,
                })
        });
        let record = plan
            .stages
            .iter()
            .find(|planned| planned.stage.id == "away.record.calibration");
        if self.request.scope == Scope::Away && record.is_none() {
            self.finding(
                "plan.record-missing",
                "the away plan has no calibration record stage".to_owned(),
                "add the `away.record.calibration` stage after the evidence stages".to_owned(),
            );
        }
        if let Some(record) = record {
            let run_dir = out_dir.unwrap_or_else(|| self.request.root.join("target/glance-gate"));
            for name in CALIBRATION_EVIDENCE {
                let path = run_dir.join(name);
                self.require_produced(&record.stage.id, &path);
            }
        }
        if self.request.scope == Scope::Release {
            let release_record = plan.stages.iter().position(|planned| {
                planned.stage.id == "away.record.calibration"
                    || planned.stage.id == "release.record.verify"
            });
            if !plan
                .stages
                .iter()
                .any(|planned| planned.stage.id == "release.record.verify")
            {
                self.finding(
                    "plan.record-verify-missing",
                    "the release path has no record verification stage".to_owned(),
                    "add the `release.record.verify` stage before the final gate".to_owned(),
                );
            }
            if let (Some(record), Some(verify)) = (
                plan.stages
                    .iter()
                    .position(|planned| planned.stage.id == "away.record.calibration"),
                plan.stages
                    .iter()
                    .position(|planned| planned.stage.id == "release.record.verify"),
            ) && record > verify
            {
                self.finding(
                    "plan.record-order",
                    "the release verifies its record before the away run writes it".to_owned(),
                    "move `release.record.verify` after `away.record.calibration`".to_owned(),
                );
            }
            let _ = release_record;
        }

        // A fake executor walks the real runner's plan, so the report and journal are produced
        // here exactly as a run would produce them. No process is started.
        let mut executor = RehearsalExecutor {
            next: 0,
            outputs: BTreeMap::new(),
        };
        let mut clock = StepClock { now: 0 };
        let mut guard = HealthyGuard;
        let mut journal = VecJournal::default();
        let report = run_with(
            &plan,
            &mut executor,
            &mut clock,
            &mut guard,
            &mut journal,
            RunOptions::default(),
        );
        if report.stages.len() != plan.stages.len() {
            self.finding(
                "walk.report",
                format!(
                    "the fake walk reported {} of {} stages",
                    report.stages.len(),
                    plan.stages.len()
                ),
                "fix the stage that stopped the report; every stage must appear".to_owned(),
            );
        }
        for stage in &report.stages {
            if !matches!(stage.status, StageOutcome::Pass) {
                self.finding(
                    "walk.report",
                    format!(
                        "the fake walk could not pass stage {}: {:?}",
                        stage.stage_id, stage.status
                    ),
                    "fix the plan before running it on the Mac".to_owned(),
                );
            }
        }
        let started = journal
            .events
            .iter()
            .any(|event| matches!(event, JournalEvent::RunStarted { .. }));
        let finished = journal
            .events
            .iter()
            .any(|event| matches!(event, JournalEvent::RunFinished { .. }));
        if !started || !finished {
            self.finding(
                "walk.journal",
                "the fake walk did not write a start and a finish record".to_owned(),
                "fix the journal path or the plan".to_owned(),
            );
        }
        if let Some(record) = report
            .stages
            .iter()
            .find(|stage| stage.stage_id == "away.record.calibration")
            && !matches!(record.status, StageOutcome::Pass)
        {
            self.finding(
                "walk.record",
                "the calibration record stage did not finish in the fake walk".to_owned(),
                "fix the record stage's inputs".to_owned(),
            );
        }
    }

    fn repo_program(&self, value: &str) -> Option<PathBuf> {
        let path = Path::new(value);
        if path.is_absolute() {
            if path.starts_with(self.request.root) {
                return Some(path.to_path_buf());
            }
            return None;
        }
        if value.contains('/')
            && (value.starts_with("scripts/")
                || value.starts_with("tools/")
                || value.starts_with("crates/"))
        {
            return Some(self.request.root.join(value));
        }
        None
    }

    fn out_dir_normalized(&self) -> Option<PathBuf> {
        self.request.plan.out_dir.as_ref().map(|out| normalize(out))
    }

    /// The normalised path when `path` is inside the plan's evidence directory. Both a relative
    /// plan path (`./target/...`) and an absolute stage argument resolve to the same key.
    fn under_out(&self, path: &Path) -> Option<PathBuf> {
        let out = self.out_dir_normalized()?;
        let out_absolute = normalize(&self.request.root.join(&out));
        let direct = normalize(path);
        if direct.starts_with(&out) || direct.starts_with(&out_absolute) {
            return Some(direct);
        }
        let rooted = normalize(&self.request.root.join(path));
        if rooted.starts_with(&out) || rooted.starts_with(&out_absolute) {
            return Some(rooted);
        }
        None
    }

    fn is_out_dir(&self, path: &Path) -> bool {
        let Some(out) = self.out_dir_normalized() else {
            return false;
        };
        normalize(path) == out || normalize(&self.request.root.join(path)) == out
    }

    fn check_host_path(&mut self, path: &Path, code: &str, incident: Option<&str>) {
        if path.is_dir() || path.is_file() {
            return;
        }
        if self.facts.os() == crate::plan::HostOs::MacOs {
            let mut finding = Finding::new(
                code,
                format!("{} does not exist", path.display()),
                format!("create or restore {}", path.display()),
            );
            if let Some(incident) = incident {
                finding = finding.incident(incident);
            }
            self.findings.push(finding);
        } else {
            self.note(
                "host.app",
                format!(
                    "{} is a Mac path; this host cannot check it",
                    path.display()
                ),
            );
        }
    }

    fn check_canary(&mut self, app: &Path, identity: &Path, key: &str) {
        if !app.is_dir() {
            if self.facts.os() == crate::plan::HostOs::MacOs {
                self.finding(
                    "app.missing",
                    format!("the {key} canary {} does not exist", app.display()),
                    format!("restore {}", app.display()),
                );
            } else {
                self.note(
                    "host.app",
                    format!("the {key} canary {} is a Mac path", app.display()),
                );
            }
            return;
        }
        let Some(record) = read_json(identity) else {
            self.note(
                "host.identity",
                format!("{} is not readable on this host", identity.display()),
            );
            return;
        };
        let expected_bundle = record
            .get(key)
            .and_then(|entry| entry.get("bundle_id"))
            .and_then(|value| value.as_str());
        if let (Some(expected), Some(bundle)) =
            (expected_bundle, plist_value(app, "CFBundleIdentifier"))
            && expected != bundle
        {
            self.finding(
                "app.canary-id",
                format!("the {key} canary bundle is {bundle}, expected {expected}"),
                "point the plan at the recorded canary".to_owned(),
            );
        }
        let Some(expected_hash) = record
            .get(key)
            .and_then(|entry| entry.get("sha256"))
            .and_then(|value| value.as_str())
        else {
            return;
        };
        let Some(executable) = plist_value(app, "CFBundleExecutable") else {
            return;
        };
        let binary = app.join("Contents/MacOS").join(executable);
        if !binary.is_file() {
            self.finding(
                "app.executable",
                format!("the {key} canary {} has no executable", app.display()),
                format!("rebuild {}", app.display()),
            );
            return;
        }
        match sha256_file(&binary) {
            Fact::Known(hash) if hash != expected_hash => {
                self.finding(
                    "app.canary-hash",
                    format!("the {key} canary binary hash does not match the recorded identity"),
                    "rebuild the canary or update its recorded identity with the user's approval"
                        .to_owned(),
                );
            }
            Fact::Known(_) | Fact::Missing => {}
            Fact::Unreadable(reason) => {
                self.note("host.app-hash", reason);
            }
        }
    }

    fn check_session_marker(&mut self, marker: &Path) {
        self.check_lock(marker);
        let text = match std::fs::read_to_string(marker) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => {
                self.note(
                    "host.session",
                    format!("read {}: {error}", marker.display()),
                );
                return;
            }
        };
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        self.check_session(Path::new(text), marker, "current session marker");
    }

    fn check_lock(&mut self, marker: &Path) {
        let Some(cache) = marker.parent() else {
            return;
        };
        let lock = cache.join("lock");
        if !lock.exists() {
            return;
        }
        let owner = std::fs::read_to_string(lock.join("id"))
            .ok()
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty());
        let Some(owner) = owner else {
            self.finding(
                "lock.stale",
                format!(
                    "{} exists without an owner id; no session holds it",
                    lock.display()
                ),
                format!(
                    "remove {} after confirming no virtual session is running",
                    lock.display()
                ),
            );
            return;
        };
        let pointer = cache.join(format!("current-{owner}"));
        let run_dir = std::fs::read_to_string(&pointer)
            .ok()
            .map(|text| PathBuf::from(text.trim().to_owned()))
            .filter(|path| !path.as_os_str().is_empty());
        match run_dir {
            Some(run_dir) => self.check_session(&run_dir, &pointer, "session lock"),
            None => {
                self.finding(
                    "lock.stale",
                    format!(
                        "{} says session {owner} is active, but {} does not exist",
                        lock.display(),
                        pointer.display()
                    ),
                    format!(
                        "remove {} after confirming no virtual session is running",
                        lock.display()
                    ),
                );
            }
        }
    }

    fn check_session(&mut self, run_dir: &Path, marker: &Path, kind: &str) {
        if !self.checked_sessions.insert(run_dir.to_path_buf()) {
            return;
        }
        let session = run_dir.join("session.json");
        if !session.is_file() {
            self.findings.push(
                Finding::new(
                    "lock.session-stale",
                    format!(
                        "{kind} {} points at {}, which has no session.json",
                        marker.display(),
                        run_dir.display()
                    ),
                    format!(
                        "remove {} and the stale marker; confirm no test app is running first",
                        marker.display()
                    ),
                )
                .incident("2026-12-07 08:55: a session state left behind stopped the away run at the real-cursor step (STATE.md)"),
            );
            return;
        }
        let Some(pid) = read_json(&session)
            .and_then(|value| value.get("pid").and_then(|pid| pid.as_u64()))
            .map(|pid| pid as u32)
        else {
            self.note(
                "host.session",
                format!("{} has no pid this host can read", session.display()),
            );
            return;
        };
        match self.facts.process(pid) {
            Fact::Known(process) => {
                self.findings.push(
                    Finding::new(
                        "lock.session-live",
                        format!(
                            "{kind} {} is held by session pid {pid} ({})",
                            marker.display(),
                            process.command
                        ),
                        "stop that session with vsessionctl stop before this run".to_owned(),
                    )
                    .incident("2026-12-07 08:55: the user's Glance owned the notch; the real-cursor step aborted (STATE.md)"),
                );
            }
            Fact::Missing => {
                self.findings.push(
                    Finding::new(
                        "lock.session-stale",
                        format!(
                            "{kind} {} names pid {pid}, which is not running",
                            marker.display()
                        ),
                        format!(
                            "remove {} and the stale marker; confirm no test app is running first",
                            marker.display()
                        ),
                    )
                    .incident("2026-12-07 08:55: a session state left behind stopped the away run at the real-cursor step (STATE.md)"),
                );
            }
            Fact::Unreadable(reason) => self.note("host.process", reason),
        }
    }
}

/// The host facts that must be read again at the start of a real run, even with a valid token.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_runtime(
    scope: Scope,
    plan: &Plan,
    approval: &AwayApproval,
    root: &Path,
    facts: &dyn HostFacts,
    now_ms: u64,
    findings: &mut Vec<Finding>,
    notes: &mut Vec<Note>,
) {
    match check_approval_time(approval, now_ms) {
        Ok(()) => {}
        Err(error) => findings.push(
            Finding::new(
                "approval.time",
                error.to_string(),
                "ask the user again and pass their new words and time".to_owned(),
            )
            .incident("2026-12-07: a stale approval stops an away run before it starts"),
        ),
    }
    let marker = &plan.host.tools.current_session;
    let mut walk = Walk {
        request: &Request {
            scope,
            plan,
            settings: &AwaySettings::default(),
            approval,
            root,
            token_path: None,
            now_ms,
        },
        facts,
        findings,
        notes,
        produced: BTreeMap::new(),
        scripts: BTreeMap::new(),
        reported_syntax: BTreeSet::new(),
        checked_sessions: BTreeSet::new(),
        reported_env: BTreeSet::new(),
        reported_bash32: BTreeSet::new(),
        reported_source: BTreeSet::new(),
        checks: 0,
    };
    walk.check_session_marker(marker);
    walk.check_processes();
    walk.check_disk(root);
}

impl Walk<'_> {
    fn check_processes(&mut self) {
        let processes = match self.facts.processes() {
            Fact::Known(processes) => processes,
            Fact::Missing => Vec::new(),
            Fact::Unreadable(reason) => {
                self.note("host.processes", reason);
                return;
            }
        };
        let own = std::process::id();
        let gate = [
            "glance-gate run",
            "vsession-mac-gate.sh",
            "vsession-away-bundle.sh",
            "verify-release-gate.sh",
            "settings-interaction-matrix.sh",
            "vsession-soak.sh",
            "vsession-final-calibration.sh",
            "vsession-hidden-consistency.sh",
        ];
        if let Some(process) = processes.iter().find(|process| {
            process.pid != own
                && gate.iter().any(|pattern| process.command.contains(pattern))
                && !process.command.contains("rehearse")
        }) {
            self.findings.push(
                Finding::new(
                    "lock.gate-running",
                    format!(
                        "another gate is running: pid {} ({})",
                        process.pid, process.command
                    ),
                    format!(
                        "wait for pid {} to finish, or stop it if it is stale",
                        process.pid
                    ),
                )
                .incident("2026-12-07: one Mac, one gate at a time (mac-lock, STATE.md)"),
            );
        }
        if let Some(process) = processes.iter().find(|process| {
            process
                .command
                .contains("/Applications/Glance.app/Contents/MacOS/Glance")
        }) {
            if self.request.approval.allows_quitting_user_glance() {
                self.notes.push(Note::new(
                    "approval.quit",
                    format!(
                        "the user's Glance (pid {}) is running; the run will ask it to quit and reopen it",
                        process.pid
                    ),
                ));
            } else {
                self.findings.push(
                    Finding::new(
                        "approval.scope",
                        format!(
                            "the user's Glance is running (pid {}); the approval does not allow quitting it",
                            process.pid
                        ),
                        "ask the user to quit Glance, or record their permission to quit and reopen it"
                            .to_owned(),
                    )
                    .incident("2026-12-07 08:55: the user's Glance owned the notch; the away run aborted (STATE.md)"),
                );
            }
        }
    }

    fn check_disk(&mut self, root: &Path) {
        match self.facts.free_disk_bytes(root) {
            Fact::Known(bytes) if bytes < MIN_FREE_DISK_BYTES => {
                self.finding(
                    "disk.low",
                    format!(
                        "only {} MB free; a release needs at least {} MB",
                        bytes / (1024 * 1024),
                        MIN_FREE_DISK_BYTES / (1024 * 1024)
                    ),
                    "free disk space, then rehearse again".to_owned(),
                );
            }
            Fact::Known(_) => {}
            Fact::Missing => self.note("host.disk", "the data volume is not readable"),
            Fact::Unreadable(reason) => self.note("host.disk", reason),
        }
    }
}

/// The app, tool and environment facts that a rehearsal checks in full.
pub(crate) fn check_host_facts(
    request: &Request<'_>,
    facts: &dyn HostFacts,
    findings: &mut Vec<Finding>,
    notes: &mut Vec<Note>,
) {
    check_runtime(
        request.scope,
        request.plan,
        request.approval,
        request.root,
        facts,
        request.now_ms,
        findings,
        notes,
    );
    let mut walk = Walk {
        request,
        facts,
        findings,
        notes,
        produced: BTreeMap::new(),
        scripts: BTreeMap::new(),
        reported_syntax: BTreeSet::new(),
        checked_sessions: BTreeSet::new(),
        reported_env: BTreeSet::new(),
        reported_bash32: BTreeSet::new(),
        reported_source: BTreeSet::new(),
        checks: 0,
    };
    walk.check_environment();
    walk.check_apps();
    walk.check_tools();
}

impl Walk<'_> {
    fn check_environment(&mut self) {
        if self.facts.os() != self.request.plan.host.os {
            self.finding(
                "host.os",
                format!(
                    "the plan is for {:?}, this host is {:?}",
                    self.request.plan.host.os,
                    self.facts.os()
                ),
                "re-plan on the host that will run it".to_owned(),
            );
        }
        match self.facts.environment() {
            Fact::Known(environment) => {
                let plan = &self.request.plan.host;
                if let Some(build) = &plan.macos_build
                    && build != &environment.macos_build
                {
                    self.finding(
                        "host.plan-stale",
                        format!(
                            "the plan was made for macOS {build}, the host is {}",
                            environment.macos_build
                        ),
                        "re-plan on this macOS build".to_owned(),
                    );
                }
                if let Some(hardware) = &plan.hardware
                    && hardware != &environment.hardware
                {
                    self.finding(
                        "host.plan-stale",
                        format!(
                            "the plan was made for hardware {hardware}, the host is {}",
                            environment.hardware
                        ),
                        "re-plan on this hardware".to_owned(),
                    );
                }
                if let Some(display) = &plan.display
                    && display != &environment.display
                {
                    self.finding(
                        "host.plan-stale",
                        "the plan was made for a different display profile".to_owned(),
                        "re-plan with the current display".to_owned(),
                    );
                }
                if plan.macos_build.is_none() || plan.hardware.is_none() || plan.display.is_none() {
                    self.finding(
                        "host.plan-missing",
                        "the plan does not carry the macOS build, hardware and display".to_owned(),
                        "re-plan on the Mac so the inputs can be keyed".to_owned(),
                    );
                }
            }
            Fact::Missing => self.note("host.environment", "the host did not answer"),
            Fact::Unreadable(reason) => self.note("host.environment", reason),
        }
    }

    fn check_apps(&mut self) {
        let host = self.request.plan.host.clone();
        let used = used_app_roles(self.request.plan);
        let mut apps: Vec<(&str, PathBuf, bool)> = Vec::new();
        if used.contains(&AppRole::Fixed) {
            apps.push(("fixed test app", host.app.fixed.clone(), true));
        }
        if used.contains(&AppRole::Release) {
            apps.push(("release app", host.app.release.clone(), true));
        }
        if used.contains(&AppRole::Canary027) {
            apps.push(("REG-027 canary", host.app.canary027.clone(), false));
        }
        if used.contains(&AppRole::Pre076) {
            apps.push(("REG-076 canary", host.app.pre076.clone(), false));
        }
        if used.contains(&AppRole::CanaryActivation) {
            apps.push((
                "activation canary",
                host.app.canary_activation.clone(),
                false,
            ));
        }
        if let Some(old) = old_app(self.request.plan) {
            apps.push(("old-build REG-154 app", old, true));
        }
        let cargo_version = workspace_version(self.request.root).ok();
        let fixed_commit = read_trim(&host.app.fixed.join("Contents/Resources/GlanceCommit"));
        for (role, path, required) in apps {
            if path.as_os_str() == "<unset>" {
                if self.facts.os() == crate::plan::HostOs::MacOs {
                    self.findings.push(
                        Finding::new(
                            "app.unset",
                            format!("the {role} path is the placeholder <unset>"),
                            format!("pass the real {role} path"),
                        )
                        .incident("2026-12-07 17:25: a missing old-app path made the bundle try git clone and exit 128 (STATE.md)"),
                    );
                } else {
                    self.note(
                        "host.app",
                        format!("the {role} path is <unset>; this host cannot read the facts that fill it"),
                    );
                }
                continue;
            }
            if !path.exists() {
                if self.facts.os() == crate::plan::HostOs::MacOs {
                    if required || self.request.scope == Scope::Release {
                        self.findings.push(
                            Finding::new(
                                "app.missing",
                                format!("the {role} {} does not exist", path.display()),
                                format!("build or restore {}", path.display()),
                            )
                            .incident("2026-12-07 17:25: a missing old-app path made the bundle try git clone and exit 128 (STATE.md)"),
                        );
                    } else {
                        self.note(
                            "host.app",
                            format!("the {role} {} is absent", path.display()),
                        );
                    }
                } else {
                    self.note(
                        "host.app",
                        format!(
                            "the {role} {} is a Mac path; this host cannot check it",
                            path.display()
                        ),
                    );
                }
                continue;
            }
            let bundle = plist_value(&path, "CFBundleIdentifier");
            let executable = plist_value(&path, "CFBundleExecutable");
            match &executable {
                Some(executable) if path.join("Contents/MacOS").join(executable).is_file() => {}
                _ => {
                    self.findings.push(Finding::new(
                        "app.executable",
                        format!(
                            "the {role} {} has no Contents/MacOS executable",
                            path.display()
                        ),
                        format!("rebuild {}", path.display()),
                    ));
                }
            }
            if role != "release app" && bundle.as_deref() == Some("com.heyimteee.glance") {
                self.finding(
                    "app.production-id",
                    format!("the {role} is the production bundle"),
                    "point the plan at a dev/test app".to_owned(),
                );
            }
            if role == "release app" && bundle.as_deref() != Some("com.heyimteee.glance") {
                self.finding(
                    "app.release-id",
                    format!(
                        "the release app has bundle id {:?}, expected com.heyimteee.glance",
                        bundle
                    ),
                    "build the release app with scripts/bundle-macos.sh --production".to_owned(),
                );
            }
            if (role == "fixed test app" || role == "release app")
                && let (Some(expected), Some(actual)) = (
                    cargo_version.as_ref(),
                    plist_value(&path, "CFBundleShortVersionString"),
                )
                && expected != &actual
            {
                self.finding(
                    "version.app-plist",
                    format!("the {role} announces {actual}, Cargo.toml says {expected}"),
                    format!("rebuild the {role} from this checkout"),
                );
            }
            if role == "fixed test app"
                && let Some(commit) = &fixed_commit
                && self.request.scope == Scope::Release
                && let Ok(head) = head_commit(self.request.root)
                && commit != &head
            {
                self.finding(
                    "app.commit",
                    format!("the fixed test app is commit {commit}, the checkout is {head}"),
                    "rebuild the test app from the release commit".to_owned(),
                );
            }
        }
    }

    fn check_tools(&mut self) {
        let host = self.request.plan.host.clone();
        let tools: Vec<(&str, PathBuf, Option<PathBuf>)> = vec![
            (
                "vpointer.dylib",
                host.tools.dylib.clone(),
                Some(self.request.root.join("tools/vsession/dylib")),
            ),
            (
                "vsessionctl",
                host.tools.ctl.clone(),
                Some(self.request.root.join("tools/vsession/ctl")),
            ),
            (
                "vsession-scenario",
                host.tools.scenario.clone(),
                Some(self.request.root.join("tools/vsession/scenario")),
            ),
            (
                "user-input-detect",
                self.request
                    .root
                    .join("tools/vsession/user-input/build/user-input-detect"),
                Some(self.request.root.join("tools/vsession/user-input")),
            ),
            (
                "GlancePeer",
                self.request
                    .root
                    .join("tools/vsession/peer/dist/GlancePeer.app"),
                Some(self.request.root.join("tools/vsession/peer")),
            ),
            (
                "real-input-gate",
                self.request
                    .root
                    .join("tools/vsession/build/real-input-gate"),
                Some(self.request.root.join("scripts/real_input_gate.swift")),
            ),
            (
                "vsession-load",
                host.tools.vsession_load.clone(),
                Some(host.tools.vsession_load.clone()),
            ),
            ("footprint", host.tools.footprint.clone(), None),
            ("focusprobe", host.tools.focusprobe.clone(), None),
        ];
        let produced = self.produced_tool_paths();
        let used = used_tools(self.request.plan);
        for (name, tool, source) in tools {
            if !used.contains(&tool) {
                continue;
            }
            if !tool.exists() {
                if produced.contains(&tool) || produced_by_plan(self.request.plan, &tool) {
                    continue;
                }
                if let Some(build) = build_script_for(&host, &tool)
                    && plan_builds(self.request.plan, &build)
                {
                    self.note(
                        "tool.built",
                        format!("{name} is built by {} during the run", build.display()),
                    );
                    continue;
                }
                if self.facts.os() == crate::plan::HostOs::MacOs {
                    self.findings.push(
                        Finding::new(
                            "tool.missing",
                            format!("{name} {} does not exist", tool.display()),
                            format!("build {} before the run", tool.display()),
                        )
                        .incident("2026-12-07 05:03: the hidden gate stopped on a stale harness check (#151)"),
                    );
                } else {
                    self.note(
                        "host.tool",
                        format!(
                            "{name} {} is a Mac binary; this host cannot check it",
                            tool.display()
                        ),
                    );
                }
                continue;
            }
            let Some(source) = source else {
                self.note(
                    "tool.no-source",
                    format!("{name} has no source in this checkout to compare"),
                );
                continue;
            };
            if produced_by_plan(self.request.plan, &tool)
                || plan_builds_always(self.request.plan, &source)
            {
                self.note(
                    "tool.rebuilt",
                    format!("{name} is rebuilt by this path before it is used"),
                );
                continue;
            }
            let Some(stamp) = newest_mtime(self.facts, &source, Some(&tool)) else {
                self.note(
                    "host.tool-age",
                    format!("{name}: the source tree has no readable mtime"),
                );
                continue;
            };
            match self.facts.modified_ms(&tool) {
                Fact::Known(tool_stamp) if tool_stamp.saturating_add(2_000) < stamp => {
                    self.findings.push(
                        Finding::new(
                            "tool.stale",
                            format!(
                                "{name} is older than its source ({} < {})",
                                tool_stamp / 1000,
                                stamp / 1000
                            ),
                            format!("rebuild {} from the current source", tool.display()),
                        )
                        .incident("2026-12-07 05:03: the hidden gate stopped on a stale harness check (#151)"),
                    );
                }
                Fact::Known(_) => {}
                Fact::Missing => self.note(
                    "host.tool-age",
                    format!("{name} disappeared while checking"),
                ),
                Fact::Unreadable(reason) => self.note("host.tool-age", reason),
            }
        }
        self.check_real_input_self_test();
    }

    fn produced_tool_paths(&self) -> BTreeSet<PathBuf> {
        let mut produced = BTreeSet::new();
        for planned in &self.request.plan.stages {
            if planned.stage.id == "preflight" {
                continue;
            }
            if planned.stage.id.contains("build")
                && let Action::Command { command } = &planned.stage.action
            {
                for arg in &command.args {
                    if arg.starts_with("-o") {
                        continue;
                    }
                    let path = PathBuf::from(arg);
                    if path.is_absolute() {
                        produced.insert(path);
                    }
                }
            }
        }
        produced
    }

    fn check_real_input_self_test(&mut self) {
        let tool = self
            .request
            .root
            .join("tools/vsession/build/real-input-gate");
        if !used_tools(self.request.plan).contains(&tool) {
            return;
        }
        let source = self.request.root.join("scripts/real_input_gate.swift");
        if self.facts.os() != crate::plan::HostOs::MacOs || !source.is_file() {
            self.note(
                "host.tool-selftest",
                "the real-input cursor fixture runs only on the Mac with a built gate",
            );
            return;
        }
        if !tool.is_file() {
            if produced_by_plan(self.request.plan, &tool)
                || plan_builds_always(
                    self.request.plan,
                    &self.request.root.join("scripts/real_input_gate.swift"),
                )
            {
                self.note(
                    "tool.selftest-built",
                    "the real-input gate is built by this path; its recorded cursor fixture runs on the built binary",
                );
            } else {
                self.note(
                    "host.tool-selftest",
                    "the real-input gate is not built and this path does not build it",
                );
            }
            return;
        }
        let source_text = match std::fs::read_to_string(&source) {
            Ok(text) => text,
            Err(error) => {
                self.note(
                    "host.tool-selftest",
                    format!("read {}: {error}", source.display()),
                );
                return;
            }
        };
        if !source_text.contains("--reg-t156-fixtures") {
            self.finding(
                "tool.selftest",
                "the real-input gate has no recorded cursor fixture mode".to_owned(),
                "restore the REG-T156 fixture mode before running away".to_owned(),
            );
            return;
        }
        match self.facts.modified_ms(&tool) {
            Fact::Known(tool_stamp) => match self.facts.modified_ms(&source) {
                Fact::Known(source_stamp) if tool_stamp < source_stamp => {
                    // The stale-tool finding above already covers this; do not run an old binary
                    // that predates the fixture mode.
                    return;
                }
                Fact::Known(_) => {}
                _ => return,
            },
            _ => return,
        }
        let output = Command::new(&tool).arg("--reg-t156-fixtures").output();
        match output {
            Ok(output) if output.status.success() => {}
            Ok(output) => {
                self.findings.push(
                    Finding::new(
                        "tool.selftest",
                        format!(
                            "the real-input cursor fixture fails: {}",
                            String::from_utf8_lossy(&output.stdout)
                                .lines()
                                .filter(|line| line.contains("FAIL"))
                                .collect::<Vec<_>>()
                                .join("; ")
                        ),
                        "fix the WindowServer cursor exclusion; a hidden cursor must not abort a run"
                            .to_owned(),
                    )
                    .incident("2026-12-07 19:55: the cursor window aborted the away run (#156)"),
                );
            }
            Err(error) => self.note(
                "host.tool-selftest",
                format!("could not start the real-input fixture: {error}"),
            ),
        }
    }
}

fn action_command(action: &Action) -> Option<&CommandSpec> {
    match action {
        Action::Command { command } | Action::Scenario { command, .. } => Some(command),
        Action::Check { .. } => None,
    }
}

fn used_app_roles(plan: &Plan) -> BTreeSet<AppRole> {
    let roles = [
        AppRole::Fixed,
        AppRole::Canary027,
        AppRole::Pre076,
        AppRole::CanaryActivation,
        AppRole::Release,
    ];
    let mut used = BTreeSet::new();
    for planned in &plan.stages {
        for input in &planned.stage.inputs {
            if let Input::App(role) = input {
                used.insert(*role);
            }
        }
        if let Some(command) = action_command(&planned.stage.action) {
            for value in std::iter::once(&command.program)
                .chain(command.args.iter())
                .chain(command.env.values())
            {
                for role in roles {
                    if plan.host.app(role) == *value {
                        used.insert(role);
                    }
                }
            }
        }
    }
    for check in &plan.preflight {
        if let PreflightSpec::CanaryIdentity { app, .. } = &check.spec {
            for role in roles {
                if plan.host.app(role) == *app {
                    used.insert(role);
                }
            }
        }
    }
    used
}

fn used_tools(plan: &Plan) -> BTreeSet<PathBuf> {
    let host = &plan.host;
    let mut all: Vec<PathBuf> = vec![
        host.tools.dylib_build.clone(),
        host.tools.ctl_build.clone(),
        host.tools.scenario_build.clone(),
        host.tools.dylib.clone(),
        host.tools.ctl.clone(),
        host.tools.scenario.clone(),
        host.tools.focusprobe.clone(),
        host.tools.canary_identity.clone(),
        host.tools.hidden_consistency.clone(),
        host.tools.settings_seam.clone(),
        host.tools.settings_clipping.clone(),
        host.tools.settings_matrix.clone(),
        host.tools.soak.clone(),
        host.tools.verify_release_gate.clone(),
        host.tools.vsession_load.clone(),
        host.tools.footprint.clone(),
    ];
    all.push(
        host.root
            .join("tools/vsession/user-input/build/user-input-detect"),
    );
    all.push(host.root.join("tools/vsession/peer/dist/GlancePeer.app"));
    all.push(host.root.join("tools/vsession/build/real-input-gate"));
    let mut used = BTreeSet::new();
    for planned in &plan.stages {
        for input in &planned.stage.inputs {
            if let Input::Tool(tool) = input {
                used.insert(host.tools.get(*tool).clone());
            }
        }
        if let Some(command) = action_command(&planned.stage.action) {
            consider(&mut used, &all, &command.program);
            for arg in &command.args {
                consider(&mut used, &all, arg);
            }
            for value in command.env.values() {
                consider(&mut used, &all, value);
            }
        }
        for path in &planned.stage.evidence {
            consider(&mut used, &all, path);
        }
        if let Some(path) = &planned.stage.stdout_path {
            consider(&mut used, &all, path);
        }
    }
    for check in &plan.preflight {
        match &check.spec {
            PreflightSpec::Command { command }
            | PreflightSpec::CommandIfMissing { command, .. }
            | PreflightSpec::OptionalCommand { command } => {
                consider(&mut used, &all, &command.program);
                for arg in &command.args {
                    consider(&mut used, &all, arg);
                }
            }
            PreflightSpec::CanaryIdentity { .. } => {
                used.insert(host.tools.canary_identity.clone());
            }
            _ => {}
        }
    }
    used
}

fn consider(used: &mut BTreeSet<PathBuf>, all: &[PathBuf], value: &str) {
    for tool in all {
        if tool.to_string_lossy() == value {
            used.insert(tool.clone());
        }
    }
}

fn produced_by_plan(plan: &Plan, path: &Path) -> bool {
    plan.stages.iter().any(|planned| {
        planned
            .stage
            .evidence
            .iter()
            .any(|evidence| Path::new(evidence) == path)
            || planned
                .stage
                .stdout_path
                .as_deref()
                .is_some_and(|stdout| Path::new(stdout) == path)
    })
}

fn plan_builds(plan: &Plan, build: &Path) -> bool {
    let build = build.to_string_lossy();
    plan.preflight.iter().any(|check| match &check.spec {
        crate::preflight::PreflightSpec::Command { command }
        | crate::preflight::PreflightSpec::CommandIfMissing { command, .. }
        | crate::preflight::PreflightSpec::OptionalCommand { command } => command.program == build,
        _ => false,
    }) || plan
        .stages
        .iter()
        .any(|planned| match &planned.stage.action {
            Action::Command { command } | Action::Scenario { command, .. } => {
                command.program == build
            }
            Action::Check { .. } => false,
        })
}

fn plan_builds_always(plan: &Plan, build: &Path) -> bool {
    let build = build.to_string_lossy();
    plan.preflight.iter().any(|check| match &check.spec {
        crate::preflight::PreflightSpec::Command { command } => command.program == build,
        _ => false,
    }) || plan
        .stages
        .iter()
        .any(|planned| match &planned.stage.action {
            Action::Command { command } | Action::Scenario { command, .. } => {
                command.program == build
            }
            Action::Check { .. } => false,
        })
}

fn build_script_for(host: &crate::plan::Host, tool: &Path) -> Option<PathBuf> {
    let candidates = [
        (&host.tools.dylib_build, &host.tools.dylib),
        (&host.tools.ctl_build, &host.tools.ctl),
        (&host.tools.scenario_build, &host.tools.scenario),
    ];
    for (build, output) in candidates {
        if output == tool {
            return Some(build.clone());
        }
    }
    if tool.ends_with("user-input-detect") {
        return Some(host.root.join("tools/vsession/user-input/build.sh"));
    }
    if tool.ends_with("GlancePeer.app") {
        return Some(host.root.join("tools/vsession/peer/build.sh"));
    }
    None
}

fn old_app(plan: &Plan) -> Option<PathBuf> {
    plan.stages.iter().find_map(|planned| {
        if planned.stage.id != "away.reg154.rounds" {
            return None;
        }
        let Action::Command { command } = &planned.stage.action else {
            return None;
        };
        command.env.get("GLANCE_REAL_INPUT_APP").map(PathBuf::from)
    })
}

fn artifact_paths(check: &ArtifactCheck) -> Vec<PathBuf> {
    match check {
        ArtifactCheck::RealCursorReport { path }
        | ArtifactCheck::Reg154Report { path }
        | ArtifactCheck::HiddenMemoryDeferred { compare: path }
        | ArtifactCheck::Contains { path, .. } => vec![PathBuf::from(path)],
        ArtifactCheck::VisibleSettingsOutcome { log, .. } => vec![PathBuf::from(log)],
        ArtifactCheck::HiddenSettingsSummary { summary, gate_log } => {
            vec![PathBuf::from(summary), PathBuf::from(gate_log)]
        }
        ArtifactCheck::FrontRestored { start, end } => {
            vec![PathBuf::from(start), PathBuf::from(end)]
        }
        ArtifactCheck::StepComparison {
            hidden_chain,
            real_current,
            fidelity,
        } => vec![
            PathBuf::from(hidden_chain),
            PathBuf::from(real_current),
            PathBuf::from(fidelity),
        ],
    }
}

fn run_dir_arg(args: &[String]) -> Option<PathBuf> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--run-dir" {
            return iter.next().map(PathBuf::from);
        }
    }
    None
}

fn is_script(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|value| value.to_str()),
        Some("sh" | "bash" | "py" | "swift")
    )
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

fn is_absolute(value: &str) -> bool {
    Path::new(value).is_absolute()
}

/// Normalise `.` components so a relative `./out/x` and an absolute `/repo/out/x` key the same
/// when the plan's root is the repository. `..` is resolved lexically; no filesystem access.
pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normal.pop();
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normal.push(component.as_os_str());
            }
        }
    }
    normal
}

/// Arguments that name a stage's own output, not an earlier stage's input.
fn is_output_argument(args: &[String], index: usize) -> bool {
    index > 0
        && matches!(
            args[index - 1].as_str(),
            "-o" | "--out"
                | "--output"
                | "--stdout"
                | "--log"
                | "--report-out"
                | "--dmg-out"
                | "--evidence-out"
        )
}

fn program_path(root: &Path, program: &str) -> Option<PathBuf> {
    let path = Path::new(program);
    if path.is_absolute() {
        return Some(path.to_path_buf());
    }
    if program.contains('/') {
        return Some(root.join(program));
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|path| path.join(program))
            .find(|candidate| candidate.is_file())
    })
}

fn check_host_program(walk: &mut Walk<'_>, program: &str) {
    if program_path(walk.request.root, program).is_some() {
        return;
    }
    if walk.facts.os() == crate::plan::HostOs::MacOs {
        walk.finding(
            "path.missing",
            format!("{program} is not on PATH"),
            format!("install {program} or add it to PATH"),
        );
    } else {
        walk.note(
            "host.tool",
            format!("{program} is not on this host; the Mac may have it"),
        );
    }
}

fn plist_value(app: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(app.join("Contents/Info.plist")).ok()?;
    let marker = format!("<key>{key}</key>");
    let start = text.find(&marker)? + marker.len();
    let tail = &text[start..];
    let value_start = tail.find("<string>")? + "<string>".len();
    let value_end = tail[value_start..].find("</string>")? + value_start;
    Some(tail[value_start..value_end].trim().to_owned())
}

fn read_trim(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn sha256_file(path: &Path) -> Fact<String> {
    for program in ["shasum", "sha256sum"] {
        let args: Vec<&str> = if program == "shasum" {
            vec!["-a", "256"]
        } else {
            Vec::new()
        };
        let output = Command::new(program).args(args).arg(path).output();
        match output {
            Ok(output) if output.status.success() => {
                return Fact::Known(
                    String::from_utf8_lossy(&output.stdout)
                        .split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                );
            }
            Ok(_) => continue,
            Err(error) => return Fact::Unreadable(format!("{program}: {error}")),
        }
    }
    Fact::Unreadable("neither shasum nor sha256sum is available".to_owned())
}

fn newest_mtime(facts: &dyn HostFacts, path: &Path, exclude: Option<&Path>) -> Option<u64> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if metadata.is_file() {
        return match facts.modified_ms(path) {
            Fact::Known(stamp) => Some(stamp),
            _ => None,
        };
    }
    let parent = exclude.and_then(Path::parent);
    let mut newest = None;
    let mut stack = vec![path.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.flatten() {
            let child = entry.path();
            if exclude.is_some_and(|exclude| child == exclude)
                || parent.is_some_and(|parent| child == parent)
            {
                continue;
            }
            let Ok(metadata) = std::fs::symlink_metadata(&child) else {
                continue;
            };
            if metadata.is_dir() {
                stack.push(child);
            } else if metadata.is_file()
                && let Fact::Known(stamp) = facts.modified_ms(&child)
            {
                newest = Some(newest.map_or(stamp, |current: u64| current.max(stamp)));
            }
        }
    }
    newest
}

fn workspace_version(root: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|error| format!("read Cargo.toml: {error}"))?;
    let workspace = text
        .split("[workspace.package]")
        .nth(1)
        .ok_or_else(|| "Cargo.toml has no [workspace.package]".to_owned())?;
    workspace
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("version = ")
                .map(|value| value.trim().trim_matches('"').to_owned())
        })
        .ok_or_else(|| "Cargo.toml has no workspace version".to_owned())
}

fn head_commit(root: &Path) -> Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "HEAD"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .map_err(|error| format!("git: {error}"))?;
    if !output.status.success() {
        return Err("git rev-parse failed".to_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// The fake executor used for the walk's report. It never starts a process: `start` returns a
/// synthetic handle, `poll` finishes at once, and the captured output is a typed scenario
/// document built from the stage's own `--expect-fail` argument.
struct RehearsalExecutor {
    next: u64,
    outputs: BTreeMap<u64, String>,
}

impl Executor for RehearsalExecutor {
    fn preflight(&mut self, check: &PreflightCheck) -> Result<PreflightResult, ExecutorError> {
        Ok(PreflightResult::ok(format!("rehearsed {}", check.id)))
    }

    fn resolve(
        &mut self,
        _inputs: &[Input],
        _declared_env: &BTreeMap<String, String>,
    ) -> Result<Vec<ResolvedInput>, ExecutorError> {
        Ok(vec![ResolvedInput::fact("rehearsal.inputs", "fixture")])
    }

    fn start(
        &mut self,
        command: &CommandSpec,
        _priority: Priority,
    ) -> Result<ProcessHandle, ExecutorError> {
        self.next += 1;
        self.outputs
            .insert(self.next, scenario_fixture(&command.args));
        Ok(ProcessHandle {
            token: self.next,
            pid: 1,
            pgid: None,
        })
    }

    fn poll(&mut self, _handle: &ProcessHandle) -> Result<Poll, ExecutorError> {
        Ok(Poll::Finished(ExitStatus::success(0)))
    }

    fn output(&mut self, handle: &ProcessHandle) -> Result<String, ExecutorError> {
        Ok(self
            .outputs
            .get(&handle.token)
            .cloned()
            .unwrap_or_else(|| scenario_fixture(&[])))
    }

    fn artifact(&mut self, _check: &ArtifactCheck) -> Result<Vec<CheckFinding>, ExecutorError> {
        Ok(vec![CheckFinding {
            id: "rehearsal".to_owned(),
            ok: true,
            warn: false,
            detail: "rehearsed; the real check reads the real document".to_owned(),
        }])
    }

    fn write_text(&mut self, _path: &str, _text: &str) -> Result<(), ExecutorError> {
        Ok(())
    }

    fn evidence(
        &mut self,
        paths: &[String],
    ) -> Result<Vec<crate::stored::EvidenceDigest>, ExecutorError> {
        Ok(paths
            .iter()
            .map(|path| crate::stored::EvidenceDigest {
                path: path.clone(),
                digest: format!("rehearsal:{path}"),
            })
            .collect())
    }

    fn stop(&mut self, _handle: &ProcessHandle, _mode: StopMode) -> Result<(), ExecutorError> {
        Ok(())
    }

    fn cleanup_all(&mut self) -> Result<(), ExecutorError> {
        Ok(())
    }
}

fn scenario_fixture(args: &[String]) -> String {
    let mut targets: Vec<String> = Vec::new();
    for arg in args {
        if let Some(value) = arg.strip_prefix("--expect-fail=") {
            targets.extend(value.split(',').map(str::to_owned));
        }
    }
    let mut checks = vec![serde_json::json!({"id": "rehearsal", "ok": true, "detail": {}})];
    for target in &targets {
        checks.push(serde_json::json!({"id": target, "ok": false, "detail": {}}));
    }
    serde_json::json!({
        "ok": true,
        "scenario": "rehearsal",
        "pass": 1,
        "fail": 0,
        "checks": checks,
    })
    .to_string()
}

/// A clock that advances one millisecond per call; no wall-clock wait.
struct StepClock {
    now: u64,
}

impl Clock for StepClock {
    fn now_ms(&mut self) -> u64 {
        self.now
    }

    fn sleep_ms(&mut self, ms: u64) {
        self.now = self.now.saturating_add(ms);
    }
}

/// A healthy guard snapshot: it never touches a device.
struct HealthyGuard;

impl Guard for HealthyGuard {
    fn sample(&mut self, _sample: GuardSample) -> Result<GuardSnapshot, GuardError> {
        Ok(GuardSnapshot {
            discord_process: None,
            microphone: DeviceUse::Idle,
            camera: DeviceUse::Idle,
            screen_locked: false,
            real_input_since_last: false,
            hidden_watcher: WatcherHealth::NotRequired,
            hid_idle: Some(1_000),
        })
    }
}

// The fake executor is the only process-shaped part of the walk; it returns synthetic handles
// and never spawns anything.
