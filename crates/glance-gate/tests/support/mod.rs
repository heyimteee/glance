//! Shared fakes and fixtures for the glance-gate integration tests.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use glance_gate::clock::Clock;
use glance_gate::executor::{
    Executor, ExecutorError, ExitStatus, Interrupt, Poll, Priority, ProcessHandle, StopMode,
};
use glance_gate::guard::{Guard, GuardError, GuardSample, GuardSnapshot, WatcherHealth};
use glance_gate::journal::{Journal, JournalError, JournalEvent};
use glance_gate::plan::{AppPaths, Host, HostOs, ToolPaths};
use glance_gate::preflight::{PreflightCheck, PreflightResult};
use glance_gate::stage::{
    Action, AppRole, CommandSpec, Exclusivity, Input, Phase, ScenarioExpectation, Stage,
    StageGroup, Storable, Tier,
};
use glance_gate::stored::ResolvedInput;
use glance_gate::verdict::FailureClass;

pub fn host(os: HostOs) -> Host {
    host_with(PathBuf::from("/repo"), PathBuf::from("/Users/test"), os)
}

pub fn host_with(root: PathBuf, home: PathBuf, os: HostOs) -> Host {
    Host {
        os,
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
        inputs: vec![Input::Constant("test/v1".to_owned())],
        cost_ms,
        likelihood,
        exclusivity: if matches!(tier, Tier::Visible | Tier::RealCursor) {
            Exclusivity::VISIBLE_SERIAL
        } else {
            Exclusivity::HIDDEN_SERIAL
        },
        timeout_ms: 5_000,
        repeats: 1,
        starts_session: true,
        proves: "test".to_owned(),
        failure_class: FailureClass::Product,
        covers: Vec::new(),
        optional: false,
        evidence_only: false,
        storable: Storable::Storable,
        action: Action::Command {
            command: command("/bin/true"),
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
    pub start_priority: Vec<Priority>,
    pub stop_calls: Vec<(ProcessHandle, StopMode)>,
    pub cleanup_calls: usize,
    pub next_token: u64,
    pub next_pid: u32,
    pub start_failure: Option<ExecutorError>,
    pub fail_start_once: Option<ExecutorError>,
    pub output_override: Option<String>,
    pub session_stop_calls: Vec<CommandSpec>,
    pub interrupt_once: Option<Interrupt>,
    pub interrupt_after_calls: usize,
    pub interrupt_calls: usize,
    pub dropped_env: Vec<String>,
}

impl Default for FakeExecutor {
    fn default() -> Self {
        Self {
            preflight: BTreeMap::new(),
            resolved: vec![ResolvedInput::fact("test", "fixture")],
            executions: Vec::new(),
            started: BTreeMap::new(),
            start_priority: Vec::new(),
            stop_calls: Vec::new(),
            cleanup_calls: 0,
            next_token: 1,
            next_pid: 100,
            start_failure: None,
            fail_start_once: None,
            output_override: None,
            session_stop_calls: Vec::new(),
            interrupt_once: None,
            interrupt_after_calls: 0,
            interrupt_calls: 0,
            dropped_env: Vec::new(),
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
        _command: &CommandSpec,
        priority: Priority,
    ) -> Result<ProcessHandle, ExecutorError> {
        if let Some(error) = &self.start_failure {
            return Err(error.clone());
        }
        if let Some(error) = self.fail_start_once.take() {
            return Err(error);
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
        Ok(handle)
    }

    fn poll(&mut self, handle: &ProcessHandle) -> Result<Poll, ExecutorError> {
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
            Ok(Poll::Finished(execution.exit))
        }
    }

    fn output(&mut self, _handle: &ProcessHandle) -> Result<String, ExecutorError> {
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

    fn session_stop(&mut self, command: &CommandSpec) -> Result<(), ExecutorError> {
        self.session_stop_calls.push(command.clone());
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
}

impl ScriptedGuard {
    pub fn healthy() -> Self {
        Self {
            samples: vec![healthy()],
            index: 0,
            error: None,
            requested: Vec::new(),
        }
    }

    pub fn with_samples(samples: Vec<GuardSnapshot>) -> Self {
        Self {
            samples,
            index: 0,
            error: None,
            requested: Vec::new(),
        }
    }
}

impl Guard for ScriptedGuard {
    fn sample(&mut self, kind: GuardSample) -> Result<GuardSnapshot, GuardError> {
        self.requested.push(kind);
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
}

pub fn healthy() -> GuardSnapshot {
    GuardSnapshot {
        discord_process: None,
        microphone: glance_gate::guard::DeviceUse::Idle,
        camera: glance_gate::guard::DeviceUse::Idle,
        screen_locked: false,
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
