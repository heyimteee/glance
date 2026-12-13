//! Plan shape, preflight, every Stage command and the documents a later check reads.

use super::support::*;
use super::*;

impl Walk<'_> {
    pub(super) fn plan_basics(&mut self) {
        let plan = self.request.plan;
        if plan.run_id.trim().is_empty() {
            self.finding(
                "plan.run-id",
                "the plan has no run id".to_owned(),
                "give the run a non-empty --run-id".to_owned(),
            );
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

    pub(super) fn preflight(&mut self) {
        let checks = self.request.plan.preflight.clone();
        for check in &checks {
            self.check_preflight(check);
        }
    }

    fn check_preflight(&mut self, check: &PreflightCheck) {
        // The preflight's path, bundle, canary and Python checks are the run's own; the app and
        // canary paths are checked by `check_apps`, the session by the runtime pass. The
        // rehearsal walks the commands that build or set up a tool.
        match &check.spec {
            PreflightSpec::Command { command } => {
                self.check_command_for(None, command);
                self.register_preflight_producers(check, command);
            }
            PreflightSpec::CommandIfMissing { probe, command } => {
                let probe_path = Path::new(probe);
                if !self.facts.program(probe).is_known() {
                    self.check_command_for(None, command);
                    self.produced
                        .insert(normalize(probe_path), format!("preflight {}", check.id));
                }
            }
            _ => {}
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

    pub(super) fn stages(&mut self) {
        let planned = self.request.plan.stages.clone();
        for item in &planned {
            let stage = &item.stage;
            match &stage.action {
                Action::Command { command } => {
                    self.check_command_for(Some(stage), command);
                }
                Action::Scenario { command, .. } => {
                    self.check_command_for(Some(stage), command);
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
        match self.facts.program(program) {
            Fact::Known(path) => {
                if is_script(&path) && !is_executable(&path) {
                    self.finding(
                        "script.not-executable",
                        format!("{label} runs {}, which is not executable", path.display()),
                        format!("chmod +x {}", path.display()),
                    );
                }
            }
            Fact::Missing if self.facts.os() == crate::plan::HostOs::MacOs => self.finding(
                "path.missing",
                format!("{label} runs {program}, which is missing on this Mac"),
                format!("install {program}"),
            ),
            Fact::Missing => self.note(
                "host.tool",
                format!("{program} is a Mac tool; this host cannot run it"),
            ),
            Fact::Unreadable(reason) => self.note("host.program", reason),
        }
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
        if is_output_argument(command.args.as_slice(), index)
            || (command.program.ends_with("/cp") && index + 1 == command.args.len())
        {
            return;
        }
        // An out-directory path is a document that an earlier stage writes during the run, so
        // the rehearsal must consult the producers before the filesystem (the file does not
        // exist yet on the Mac; that is what preparation is for). A path under the out
        // directory that no earlier stage produces is still refused; when it is an absolute
        // checkout path this keeps the pre-existing `path.missing` report.
        if let Some(path) = self.under_out(Path::new(arg)) {
            if self.is_out_dir(Path::new(arg)) || self.produced.contains_key(&path) {
                return;
            }
            match self.repo_program(arg) {
                Some(path) if !path.exists() => {
                    self.finding(
                        "path.missing",
                        format!("{label} reads {}, which does not exist", path.display()),
                        format!("restore {}", path.display()),
                    );
                    return;
                }
                Some(_) => {}
                None => {
                    self.finding(
                        "path.not-produced",
                        format!("{label} reads {arg}, which no earlier stage produces"),
                        "move the producing stage before this one".to_owned(),
                    );
                    return;
                }
            }
        }
        if let Some(path) = self.repo_program(arg)
            && !path.exists()
        {
            self.finding(
                "path.missing",
                format!("{label} reads {}, which does not exist", path.display()),
                format!("restore {}", path.display()),
            );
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
        // A stage also declares outputs without `stdout_path`/`evidence`: an output argument
        // (`--out`, `--report-out`, a `cp` destination) or an environment variable that names a
        // path under the away out directory (`GLANCE_GATE_OUT`, `GLANCE_DATA_DIR`, ...). Derive
        // them from the command the stage declares, so a document a later stage reads is
        // produced by the earlier stage that writes it, not by a name whitelist. The walk is
        // sequential, so only stages before the reader are in `produced`.
        if let Some(command) = action_command(&stage.action) {
            for (index, arg) in command.args.iter().enumerate() {
                let output = is_output_argument(command.args.as_slice(), index)
                    || (command.program.ends_with("/cp") && index + 1 == command.args.len());
                if !output {
                    continue;
                }
                if let Some(path) = self.under_out(Path::new(arg)) {
                    self.produced.insert(path, producer.clone());
                }
            }
            for (name, value) in &command.env {
                if !is_output_env(name) {
                    continue;
                }
                if let Some(path) = self.under_out(Path::new(value)) {
                    self.produced.insert(path, producer.clone());
                }
            }
        }
    }

    fn register_stage_specials(&mut self, stage: &Stage) {
        let producer = format!("stage {}", stage.id);
        match stage.id.as_str() {
            "away.window-order" | "away.real.current" => {
                if let Some(Action::Command { command }) = Some(&stage.action) {
                    self.produced
                        .insert(normalize(Path::new(&command.program)), producer.clone());
                }
            }
            "away.hidden.copy" => {
                if let Action::Command { command } = &stage.action
                    && let Some(source) = command.args.first()
                {
                    self.produced
                        .insert(normalize(Path::new(source)), producer.clone());
                }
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

    pub(super) fn record_and_report(&mut self) {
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
        // A Stage Host does not certify a release (ADR 0014): its away plan has no record stage
        // by design (`STAGE_HOST_NOT_APPLICABLE`).
        let certifies = self.request.plan.host.profile != crate::plan::HostProfile::Stage;
        if self.request.scope == Scope::Away && record.is_none() && certifies {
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
        // A fake executor walks the real runner's plan, so the report and journal are produced
        // here exactly as a run would produce them. No process is started.
        let mut executor = RehearsalExecutor {
            next: 0,
            outputs: BTreeMap::new(),
        };
        let mut clock = StepClock { now: 0 };
        let mut guard = HealthyGuard;
        let mut journal = VecJournal::default();
        let report = run_with_lanes(
            &plan,
            &mut executor,
            &mut clock,
            &mut guard,
            &mut journal,
            RunOptions::default(),
            self.request.schedule,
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
}

/// Environment variables whose values name an output file or directory written by the stage.
/// Restricting env-derived producers to this list keeps a read-only input env var from falsely
/// crediting a stage as a producer in the rehearsal walk (F5).
fn is_output_env(name: &str) -> bool {
    matches!(
        name,
        "GLANCE_GATE_OUT"
            | "GLANCE_GATE_APP_PID"
            | "GLANCE_GATE_ARTIFACTS"
            | "GLANCE_DATA_DIR"
            | "GLANCE_REPORT_OUT"
            | "VSESSION_SOAK_OUT"
            | "VSESSION_MATRIX_OUT"
    )
}
