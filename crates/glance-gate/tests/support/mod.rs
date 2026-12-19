//! Shared fakes and fixtures for the glance-gate integration tests.

#![allow(dead_code)]

pub mod mac_safe;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use glance_gate::clock::Clock;
use glance_gate::executor::{
    Executor, ExecutorError, ExitStatus, Interrupt, Poll, Priority, ProcessHandle, StopMode,
};
use glance_gate::guard::{Guard, GuardError, GuardSample, GuardSnapshot, WatcherHealth};
use glance_gate::journal::{Journal, JournalError, JournalEvent};
use glance_gate::plan::{AppPaths, Host, HostOs, ToolPaths};
use glance_gate::preflight::{PreflightCheck, PreflightResult};
use glance_gate::stage::{
    Action, AppRole, CommandSpec, Exclusivity, Input, Phase, Resources, ScenarioExpectation, Stage,
    StageGroup, Storable, Tier,
};
use glance_gate::stored::{EvidenceDigest, ResolvedInput};
use glance_gate::user_app::{RunningUserGlance, UserGlance, UserGlanceError, UserGlanceState};
use glance_gate::verdict::FailureClass;

pub fn host(os: HostOs) -> Host {
    host_with(PathBuf::from("/repo"), PathBuf::from("/Users/test"), os)
}

pub fn host_with(root: PathBuf, home: PathBuf, os: HostOs) -> Host {
    Host {
        os,
        profile: glance_gate::plan::HostProfile::Console,
        macos_build: Some("15.2".to_owned()),
        display: Some("Built-in Retina".to_owned()),
        hardware: Some("Mac16,1".to_owned()),
        harness_protocol: 4,
        ceilings_digest: "release.toml".to_owned(),
        root: root.clone(),
        app: AppPaths {
            fixed: home.join("dev/glance-v13/t84/dist/Glance.app"),
            canary027: home.join("dev/glance-v13/canary027/dist/GlanceCanary027.app"),
            pre076: home.join("dev/glance-v13/e2e-pre076/dist/GlanceE2EPre076.app"),
            canary_activation: home
                .join("dev/glance-v13/t85-canary-activation/GlanceActivationCanary.app"),
            release: root.join("dist/Glance.app"),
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
        clipping_cycles: 24,
        clipping_seed: 105,
    }
}

/// `/usr/bin/true` where it exists (macOS 27 has no `/bin/true`), else `/bin/true`.
pub fn true_program() -> &'static str {
    if Path::new("/usr/bin/true").exists() {
        "/usr/bin/true"
    } else {
        "/bin/true"
    }
}

/// `/usr/bin/false` where it exists (macOS 27 has no `/bin/false`), else `/bin/false`.
pub fn false_program() -> &'static str {
    if Path::new("/usr/bin/false").exists() {
        "/usr/bin/false"
    } else {
        "/bin/false"
    }
}

pub fn command(program: &str) -> CommandSpec {
    CommandSpec {
        program: program.to_owned(),
        args: Vec::new(),
        env: BTreeMap::new(),
        cwd: None,
    }
}

pub fn stage(id: &str, tier: Tier, phase: Phase, likelihood: u8, cost_ms: u64) -> Stage {
    Stage {
        id: id.to_owned(),
        name: id.to_owned(),
        tier,
        group: StageGroup::HiddenGate,
        phase,
        order: None,
        inputs: vec![Input::Constant("test/v1".to_owned())],
        resources: Resources::NONE,
        cost_ms,
        likelihood,
        exclusivity: if matches!(tier, Tier::Visible | Tier::RealCursor) {
            Exclusivity::VISIBLE
        } else {
            Exclusivity::HIDDEN
        },
        timeout_ms: 5_000,
        repeats: 1,
        starts_session: true,
        proves: "test".to_owned(),
        failure_class: FailureClass::Product,
        exit_classes: Vec::new(),
        covers: Vec::new(),
        optional: false,
        evidence_only: false,
        storable: Storable::Storable,
        warn_only: false,
        certification: false,
        allowed_exit_codes: Vec::new(),
        stdout_path: None,
        evidence: Vec::new(),
        action: Action::Command {
            command: command(true_program()),
        },
    }
}

#[derive(Default)]
pub struct VirtualClock {
    pub now_ms: u64,
    pub sleeps: Vec<u64>,
}

impl Clock for VirtualClock {
    fn now_ms(&mut self) -> u64 {
        self.now_ms
    }

    fn sleep_ms(&mut self, ms: u64) {
        self.sleeps.push(ms);
        self.now_ms += ms;
    }
}

/// A clock a fake executor can also read, so a test can prove when a stage started and finished.
#[derive(Clone, Default)]
pub struct SharedClock(pub Rc<Cell<u64>>);

impl SharedClock {
    pub fn now(&self) -> u64 {
        self.0.get()
    }
}

impl Clock for SharedClock {
    fn now_ms(&mut self) -> u64 {
        self.0.get()
    }

    fn sleep_ms(&mut self, ms: u64) {
        self.0.set(self.0.get() + ms);
    }
}

#[derive(Clone, Debug)]
pub struct FakeExecution {
    pub output: String,
    pub exit: ExitStatus,
    /// Number of polls to return `Running` before finishing.
    pub running_polls: u32,
}

impl FakeExecution {
    pub fn pass(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            exit: ExitStatus::success(0),
            running_polls: 0,
        }
    }

    pub fn fail(exit: i32) -> Self {
        Self {
            output: String::new(),
            exit: ExitStatus::success(exit),
            running_polls: 0,
        }
    }
}

pub struct FakeExecutor {
    pub preflight: BTreeMap<String, PreflightResult>,
    pub resolved: Vec<ResolvedInput>,
    pub executions: Vec<FakeExecution>,
    pub started: BTreeMap<u64, ProcessHandle>,
    /// Every command passed to `start`, in order.
    pub commands: Vec<CommandSpec>,
    pub start_priority: Vec<Priority>,
    pub stop_calls: Vec<(ProcessHandle, StopMode)>,
    pub cleanup_calls: usize,
    pub next_token: u64,
    pub next_pid: u32,
    pub start_failure: Option<ExecutorError>,
    pub fail_start_once: Option<ExecutorError>,
    pub output_override: Option<String>,
    pub check_findings: Vec<glance_gate::stage::CheckFinding>,
    pub check_error: Option<ExecutorError>,
    pub written: Vec<(String, String)>,
    pub session_stop_calls: Vec<CommandSpec>,
    pub session_stop_error: Option<ExecutorError>,
    pub panic_on_start: bool,
    pub evidence_digests: BTreeMap<String, String>,
    pub evidence_error: Option<ExecutorError>,
    pub interrupt_once: Option<Interrupt>,
    pub interrupt_after_calls: usize,
    pub interrupt_calls: usize,
    pub dropped_env: Vec<String>,
    /// When true, `write_text` creates the file as the real executor does.
    pub write_to_disk: bool,
    /// Per-token stdout for a scenario command started by `start`.
    pub started_outputs: BTreeMap<u64, String>,
    /// Per-token execution for a command whose args contain the key. It wins over `executions`
    /// and `started_outputs`, so a test can fail one named step (the hidden chain) while every
    /// other step keeps its scripted result.
    pub arg_executions: Vec<(String, std::collections::VecDeque<FakeExecution>)>,
    pub token_executions: BTreeMap<u64, FakeExecution>,
    /// Fail `start` when the program contains this text.
    pub fail_program: Option<String>,
    /// Build a scenario output from `start`'s own arguments. A test with scripted executions
    /// leaves this off so the scripted output wins.
    pub scenario_output_from_start: bool,
    /// When set, `start`/`poll` record the virtual time of each stage interval.
    pub clock: Option<SharedClock>,
    pub started_at: BTreeMap<u64, u64>,
    pub finished_at: BTreeMap<u64, u64>,
    /// Models `ProcessExecutor::apply_spawn_environment`, which overwrites
    /// `GLANCE_USER_INPUT_WATCH` on every spawned stage when set.
    pub user_input_watch: Option<PathBuf>,
}

impl Default for FakeExecutor {
    fn default() -> Self {
        Self {
            preflight: BTreeMap::new(),
            resolved: vec![ResolvedInput::fact("test", "fixture")],
            executions: Vec::new(),
            started: BTreeMap::new(),
            commands: Vec::new(),
            start_priority: Vec::new(),
            stop_calls: Vec::new(),
            cleanup_calls: 0,
            next_token: 1,
            next_pid: 100,
            start_failure: None,
            fail_start_once: None,
            output_override: None,
            check_findings: Vec::new(),
            check_error: None,
            written: Vec::new(),
            session_stop_calls: Vec::new(),
            session_stop_error: None,
            panic_on_start: false,
            evidence_digests: BTreeMap::new(),
            evidence_error: None,
            interrupt_once: None,
            interrupt_after_calls: 0,
            interrupt_calls: 0,
            dropped_env: Vec::new(),
            write_to_disk: false,
            started_outputs: BTreeMap::new(),
            arg_executions: Vec::new(),
            token_executions: BTreeMap::new(),
            fail_program: None,
            scenario_output_from_start: false,
            clock: None,
            started_at: BTreeMap::new(),
            finished_at: BTreeMap::new(),
            user_input_watch: None,
        }
    }
}

impl FakeExecutor {
    pub fn with_execution(mut self, execution: FakeExecution) -> Self {
        self.executions.push(execution);
        self
    }

    pub fn with_preflight(mut self, id: &str, result: PreflightResult) -> Self {
        self.preflight.insert(id.to_owned(), result);
        self
    }

    pub fn with_evidence(mut self, path: &str, digest: &str) -> Self {
        self.evidence_digests
            .insert(path.to_owned(), digest.to_owned());
        self
    }

    pub fn with_shared_clock(mut self, clock: SharedClock) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Run a command whose args contain `needle` with these executions, in order. One execution
    /// is popped per start; once the list is empty the command uses the ordinary scripted result.
    pub fn with_arg_executions(mut self, needle: &str, executions: Vec<FakeExecution>) -> Self {
        self.arg_executions
            .push((needle.to_owned(), executions.into()));
        self
    }

    /// `(token, start_ms, finish_ms)` in token order. A stopped stage has no finish time.
    pub fn intervals(&self) -> Vec<(u64, u64, Option<u64>)> {
        self.started_at
            .iter()
            .map(|(token, start)| (*token, *start, self.finished_at.get(token).copied()))
            .collect()
    }
}

fn command_program(command: &CommandSpec) -> &str {
    &command.program
}

impl Executor for FakeExecutor {
    fn preflight(&mut self, check: &PreflightCheck) -> Result<PreflightResult, ExecutorError> {
        Ok(self
            .preflight
            .get(&check.id)
            .cloned()
            .unwrap_or_else(|| PreflightResult::ok("fixture")))
    }

    fn resolve(
        &mut self,
        _inputs: &[Input],
        _declared_env: &std::collections::BTreeMap<String, String>,
    ) -> Result<Vec<ResolvedInput>, ExecutorError> {
        Ok(self.resolved.clone())
    }

    fn start(
        &mut self,
        command: &CommandSpec,
        priority: Priority,
    ) -> Result<ProcessHandle, ExecutorError> {
        if self.panic_on_start {
            panic!("fixture executor panic");
        }
        if let Some(error) = &self.start_failure {
            return Err(error.clone());
        }
        if let Some(error) = self.fail_start_once.take() {
            return Err(error);
        }
        if self
            .fail_program
            .as_ref()
            .is_some_and(|needle| command.program.contains(needle))
        {
            return Err(ExecutorError::new(format!(
                "fixture refuses {}",
                command.program
            )));
        }
        self.start_priority.push(priority);
        let handle = ProcessHandle {
            token: self.next_token,
            pid: self.next_pid,
            pgid: Some(self.next_pid),
        };
        self.next_token += 1;
        self.next_pid += 1;
        self.started.insert(handle.token, handle);
        let mut recorded = command.clone();
        if let Some(watch) = &self.user_input_watch {
            recorded.env.insert(
                "GLANCE_USER_INPUT_WATCH".to_owned(),
                watch.to_string_lossy().into_owned(),
            );
        }
        self.commands.push(recorded);
        if let Some((_, queue)) = self
            .arg_executions
            .iter_mut()
            .find(|(needle, _)| command.args.iter().any(|arg| arg == needle))
            && let Some(execution) = queue.pop_front()
        {
            self.token_executions.insert(handle.token, execution);
        }
        if self.scenario_output_from_start
            && command_program(command).ends_with("vsession-scenario")
        {
            let expect = command
                .args
                .iter()
                .find_map(|arg| arg.strip_prefix("--expect-fail="))
                .map(|targets| targets.split(',').map(str::to_owned).collect::<Vec<_>>())
                .unwrap_or_default();
            let output = if expect.is_empty() {
                write_scenario_output(&[("fixture", true)], true)
            } else {
                let checks: Vec<(&str, bool)> =
                    expect.iter().map(|id| (id.as_str(), false)).collect();
                write_scenario_output(&checks, false)
            };
            self.started_outputs.insert(handle.token, output);
        }
        if let Some(clock) = &self.clock {
            self.started_at.insert(handle.token, clock.now());
        }
        Ok(handle)
    }

    fn poll(&mut self, handle: &ProcessHandle) -> Result<Poll, ExecutorError> {
        if let Some(execution) = self.token_executions.get(&handle.token).cloned() {
            if execution.running_polls > 0 {
                if let Some(saved) = self.token_executions.get_mut(&handle.token) {
                    saved.running_polls -= 1;
                }
                return Ok(Poll::Running);
            }
            return Ok(Poll::Finished(execution.exit));
        }
        let index = (handle.token - 1) as usize;
        let execution = self
            .executions
            .get(index)
            .cloned()
            .unwrap_or_else(|| FakeExecution::pass(""));
        if execution.running_polls > 0 {
            // Mutate the scripted execution so later polls progress.
            if let Some(saved) = self.executions.get_mut(index) {
                saved.running_polls -= 1;
            }
            Ok(Poll::Running)
        } else {
            if let Some(clock) = &self.clock
                && !self.finished_at.contains_key(&handle.token)
            {
                self.finished_at.insert(handle.token, clock.now());
            }
            Ok(Poll::Finished(execution.exit))
        }
    }

    fn output(&mut self, _handle: &ProcessHandle) -> Result<String, ExecutorError> {
        if let Some(execution) = self.token_executions.get(&_handle.token) {
            return Ok(execution.output.clone());
        }
        if let Some(output) = self.started_outputs.get(&_handle.token) {
            return Ok(output.clone());
        }
        if let Some(output) = &self.output_override {
            return Ok(output.clone());
        }
        let index = (_handle.token - 1) as usize;
        Ok(self
            .executions
            .get(index)
            .map(|execution| execution.output.clone())
            .unwrap_or_default())
    }

    fn artifact(
        &mut self,
        _check: &glance_gate::stage::ArtifactCheck,
    ) -> Result<Vec<glance_gate::stage::CheckFinding>, ExecutorError> {
        if let Some(error) = &self.check_error {
            return Err(error.clone());
        }
        if self.check_findings.is_empty() {
            return Ok(vec![glance_gate::stage::CheckFinding {
                warn: false,
                id: "fixture".to_owned(),
                ok: true,
                detail: "fixture pass".to_owned(),
            }]);
        }
        Ok(self.check_findings.clone())
    }

    fn write_text(&mut self, path: &str, text: &str) -> Result<(), ExecutorError> {
        self.written.push((path.to_owned(), text.to_owned()));
        if self.write_to_disk {
            if let Some(parent) = std::path::Path::new(path).parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| ExecutorError::new(error.to_string()))?;
            }
            std::fs::write(path, text).map_err(|error| ExecutorError::new(error.to_string()))?;
        }
        Ok(())
    }

    fn evidence(&mut self, paths: &[String]) -> Result<Vec<EvidenceDigest>, ExecutorError> {
        if let Some(error) = &self.evidence_error {
            return Err(error.clone());
        }
        Ok(paths
            .iter()
            .map(|path| EvidenceDigest {
                path: path.clone(),
                digest: self
                    .evidence_digests
                    .get(path)
                    .cloned()
                    .unwrap_or_else(|| format!("fixture:{path}")),
            })
            .collect())
    }

    fn stop(&mut self, handle: &ProcessHandle, mode: StopMode) -> Result<(), ExecutorError> {
        if !self.started.contains_key(&handle.token) {
            return Err(ExecutorError::new(format!(
                "refusing to stop unknown process token {}",
                handle.token
            )));
        }
        self.stop_calls.push((*handle, mode));
        Ok(())
    }

    fn cleanup_all(&mut self) -> Result<(), ExecutorError> {
        self.cleanup_calls += 1;
        self.started.clear();
        Ok(())
    }

    fn set_user_input_watch(&mut self, watch: &std::path::Path) {
        self.user_input_watch = Some(watch.to_path_buf());
    }

    fn clear_user_input_watch(&mut self) {
        self.user_input_watch = None;
    }

    fn session_stop(&mut self, command: &CommandSpec) -> Result<(), ExecutorError> {
        self.session_stop_calls.push(command.clone());
        if let Some(error) = &self.session_stop_error {
            return Err(error.clone());
        }
        Ok(())
    }

    fn dropped_environment(&mut self) -> Vec<String> {
        self.dropped_env.clone()
    }

    fn interrupted(&mut self) -> Option<Interrupt> {
        self.interrupt_calls += 1;
        if self.interrupt_calls <= self.interrupt_after_calls {
            return None;
        }
        self.interrupt_once.take()
    }
}

pub struct ScriptedGuard {
    pub samples: Vec<GuardSnapshot>,
    pub index: usize,
    pub error: Option<GuardError>,
    pub requested: Vec<GuardSample>,
    /// Set by `start_user_input`; the hidden chain reads it like the real guard's watch.
    pub user_input: Option<PathBuf>,
    /// False models a detector that exited (or never started). A dead detector cannot excuse.
    pub user_input_alive: bool,
    /// When set, `start_user_input` creates the watch file with these exact detector lines,
    /// exactly as the real listen-only detector does. The runner only passes the path to stages
    /// when the file exists.
    pub user_input_lines: Option<String>,
    /// False models an adapter (or a host without Accessibility) that cannot start a detector.
    pub user_input_startable: bool,
    /// The detector exits at the first hidden end sample, like a tap that died mid-run.
    pub user_input_exits_on_hidden_end: bool,
    /// Every path passed to `start_user_input`, in order.
    pub user_input_starts: Vec<PathBuf>,
    /// The paths that actually became the one running detector. A start beside a live detector is
    /// a no-op, exactly like `SystemGuard::start_user_input`, so this never grows twice at once.
    pub user_input_spawns: Vec<PathBuf>,
}

impl ScriptedGuard {
    pub fn healthy() -> Self {
        Self {
            samples: vec![healthy()],
            index: 0,
            error: None,
            requested: Vec::new(),
            user_input: None,
            user_input_alive: true,
            user_input_lines: None,
            user_input_startable: true,
            user_input_exits_on_hidden_end: false,
            user_input_starts: Vec::new(),
            user_input_spawns: Vec::new(),
        }
    }

    pub fn with_samples(samples: Vec<GuardSnapshot>) -> Self {
        Self {
            samples,
            index: 0,
            error: None,
            requested: Vec::new(),
            user_input: None,
            user_input_alive: true,
            user_input_lines: None,
            user_input_startable: true,
            user_input_exits_on_hidden_end: false,
            user_input_starts: Vec::new(),
            user_input_spawns: Vec::new(),
        }
    }

    /// A guard whose detector is not running and cannot be started. Its watch file may still
    /// exist, like a detector that died mid-run; only `user_input_alive` tells the truth.
    pub fn with_dead_detector(mut self) -> Self {
        self.user_input_alive = false;
        self.user_input_startable = false;
        self.user_input = None;
        self
    }

    /// A detector that starts, then exits at the first hidden end sample. The next
    /// `start_user_input` starts a fresh one, like a replacement for a dead tap.
    pub fn with_detector_exiting_on_hidden_end(mut self) -> Self {
        self.user_input_exits_on_hidden_end = true;
        self
    }

    /// Make `start_user_input` write the real detector's JSONL lines to the path it is given.
    pub fn with_user_input_lines(mut self, lines: impl Into<String>) -> Self {
        self.user_input_lines = Some(lines.into());
        self
    }
}

impl Guard for ScriptedGuard {
    fn sample(&mut self, kind: GuardSample) -> Result<GuardSnapshot, GuardError> {
        self.requested.push(kind);
        if self.user_input_exits_on_hidden_end && kind == GuardSample::HiddenEnd {
            self.user_input = None;
            self.user_input_alive = false;
        }
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        let sample = self
            .samples
            .get(self.index)
            .cloned()
            .or_else(|| self.samples.last().cloned())
            .unwrap_or_else(healthy);
        self.index += 1;
        Ok(sample)
    }

    fn start_user_input(&mut self, watch: &Path) -> Result<(), GuardError> {
        self.user_input_starts.push(watch.to_path_buf());
        if !self.user_input_startable {
            return Ok(());
        }
        // SystemGuard keeps the one running detector and its file: a second start is a no-op.
        if self.user_input_alive && self.user_input.is_some() {
            return Ok(());
        }
        if let Some(lines) = &self.user_input_lines {
            if let Some(parent) = watch.parent() {
                std::fs::create_dir_all(parent).map_err(|error| {
                    GuardError::new(format!("create {}: {error}", parent.display()))
                })?;
            }
            std::fs::write(watch, lines)
                .map_err(|error| GuardError::new(format!("write {}: {error}", watch.display())))?;
        }
        self.user_input = Some(watch.to_path_buf());
        self.user_input_alive = true;
        self.user_input_spawns.push(watch.to_path_buf());
        Ok(())
    }

    fn user_input_watch(&self) -> Option<&Path> {
        self.user_input.as_deref()
    }

    fn user_input_alive(&mut self) -> bool {
        self.user_input_alive
    }
}

pub fn healthy() -> GuardSnapshot {
    GuardSnapshot {
        discord_process: None,
        microphone: glance_gate::guard::DeviceUse::Idle,
        camera: glance_gate::guard::DeviceUse::Idle,
        screen_locked: false,
        video_playing: false,
        real_input_since_last: false,
        hidden_watcher: WatcherHealth::NotRequired,
        hid_idle: Some(1_000),
    }
}

#[derive(Default)]
pub struct RecordingJournal {
    pub events: Vec<JournalEvent>,
}

impl Journal for RecordingJournal {
    fn record(&mut self, event: JournalEvent) -> Result<(), JournalError> {
        self.events.push(event);
        Ok(())
    }
}

pub fn write_scenario_output(checks: &[(&str, bool)], ok: bool) -> String {
    let checks: Vec<serde_json::Value> = checks
        .iter()
        .map(|(id, passed)| {
            serde_json::json!({
                "id": id,
                "ok": passed,
                "detail": {},
            })
        })
        .collect();
    let pass = checks
        .iter()
        .filter(|check| check["ok"].as_bool() == Some(true))
        .count();
    let fail = checks.len() - pass;
    serde_json::to_string_pretty(&serde_json::json!({
        "ok": ok,
        "scenario": "fixture",
        "session": "/tmp/fixture",
        "pid": 42,
        "pass": pass,
        "fail": fail,
        "checks": checks,
        "setup_direct": [],
    }))
    .expect("fixture JSON")
}

/// Render a value exactly the way the Swift scenario tool prints it: `JSONSerialization` with
/// `.prettyPrinted` and `.sortedKeys`. Keys are sorted at every level and the separator is
/// `" : "`, so fixtures exercise the same bytes the Mac writes, not serde's pretty format.
pub fn swift_pretty(value: &serde_json::Value) -> String {
    fn write(value: &serde_json::Value, indent: usize, out: &mut String) {
        match value {
            serde_json::Value::Object(fields) => {
                if fields.is_empty() {
                    out.push_str("{}");
                    return;
                }
                let mut keys: Vec<&String> = fields.keys().collect();
                keys.sort();
                out.push_str("{\n");
                for (index, key) in keys.iter().enumerate() {
                    out.push_str(&"  ".repeat(indent + 1));
                    out.push_str(&serde_json::to_string(key).expect("key"));
                    out.push_str(" : ");
                    write(&fields[*key], indent + 1, out);
                    if index + 1 != keys.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                out.push_str(&"  ".repeat(indent));
                out.push('}');
            }
            serde_json::Value::Array(items) => {
                if items.is_empty() {
                    out.push_str("[]");
                    return;
                }
                out.push_str("[\n");
                for (index, item) in items.iter().enumerate() {
                    out.push_str(&"  ".repeat(indent + 1));
                    write(item, indent + 1, out);
                    if index + 1 != items.len() {
                        out.push(',');
                    }
                    out.push('\n');
                }
                out.push_str(&"  ".repeat(indent));
                out.push(']');
            }
            other => out.push_str(&serde_json::to_string(other).expect("scalar")),
        }
    }
    let mut out = String::new();
    write(value, 0, &mut out);
    out
}

pub fn scenario_stage(
    id: &str,
    app: AppRole,
    scenario: &str,
    expectation: ScenarioExpectation,
) -> Stage {
    let mut stage = stage(id, Tier::Hidden, Phase::Normal, 5, 100);
    stage.inputs.push(Input::App(app));
    stage.inputs.push(Input::Scenario(scenario.to_owned()));
    let mut spec = command("/bin/vsession-scenario");
    spec.args.push(scenario.to_owned());
    if let ScenarioExpectation::Canary { must_fail } = &expectation {
        spec.args
            .push(format!("--expect-fail={}", must_fail.join(",")));
    }
    stage.action = Action::Scenario {
        command: spec,
        scenario: scenario.to_owned(),
        expectation,
    };
    stage
}

/// A fake user-app seam. It records the exact pids it was asked to quit or reopen.
pub struct FakeUserGlance {
    pub state: UserGlanceState,
    pub inspect_calls: usize,
    pub quit_calls: usize,
    pub reopen_calls: usize,
    pub quit_pids: Vec<u32>,
    pub reopen_pids: Vec<u32>,
    pub quit_error: Option<UserGlanceError>,
    pub reopen_error: Option<UserGlanceError>,
    pub inspect_error: Option<UserGlanceError>,
    /// When true, a failed quit leaves the app running (the slow-quit case).
    pub quit_leaves_running: bool,
    /// The executable a reopen reports; defaults to the one it was asked to reopen.
    pub reopen_executable: Option<PathBuf>,
    pub reopen_pid: u32,
}

impl Default for FakeUserGlance {
    fn default() -> Self {
        Self {
            state: UserGlanceState::NotRunning,
            inspect_calls: 0,
            quit_calls: 0,
            reopen_calls: 0,
            quit_pids: Vec::new(),
            reopen_pids: Vec::new(),
            quit_error: None,
            reopen_error: None,
            inspect_error: None,
            quit_leaves_running: false,
            reopen_executable: None,
            reopen_pid: 4243,
        }
    }
}

impl FakeUserGlance {
    pub fn not_running() -> Self {
        Self::default()
    }

    pub fn running(running: RunningUserGlance) -> Self {
        Self {
            state: UserGlanceState::Running(running),
            ..Self::default()
        }
    }
}

impl UserGlance for FakeUserGlance {
    fn inspect(&mut self) -> Result<UserGlanceState, UserGlanceError> {
        self.inspect_calls += 1;
        if let Some(error) = &self.inspect_error {
            return Err(error.clone());
        }
        Ok(self.state.clone())
    }

    fn quit(&mut self, running: &RunningUserGlance) -> Result<(), UserGlanceError> {
        self.quit_calls += 1;
        self.quit_pids.push(running.pid);
        if let Some(error) = &self.quit_error {
            if !self.quit_leaves_running {
                self.state = UserGlanceState::NotRunning;
            }
            return Err(error.clone());
        }
        self.state = UserGlanceState::NotRunning;
        Ok(())
    }

    fn reopen(&mut self, running: &RunningUserGlance) -> Result<(), UserGlanceError> {
        self.reopen_calls += 1;
        self.reopen_pids.push(running.pid);
        if let Some(error) = &self.reopen_error {
            return Err(error.clone());
        }
        self.state = UserGlanceState::Running(RunningUserGlance {
            pid: self.reopen_pid,
            executable: self
                .reopen_executable
                .clone()
                .unwrap_or_else(|| running.executable.clone()),
        });
        Ok(())
    }
}
