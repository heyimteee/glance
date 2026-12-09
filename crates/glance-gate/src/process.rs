//! Thin process adapter. It owns every child it starts and can stop only those handles, by
//! exact pid or by the process group created for that child.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use crate::environment;
use crate::executor::{
    Executor, ExecutorError, ExitStatus, Interrupt, Poll, Priority, ProcessHandle, StopMode,
};
use crate::plan::Host;
use crate::preflight::{PreflightCheck, PreflightResult, PreflightSpec};
use crate::stage::{Input, Stage};
use crate::stored::ResolvedInput;

struct ChildRecord {
    child: Child,
    handle: ProcessHandle,
    done: bool,
    finished: Option<ExitStatus>,
    /// The start time written with this child's watch-runner start record. `None` when no watch
    /// file is configured or `ps` could not read the child. The end record carries the exact
    /// same value, so a reused pid is never protected by another process's end.
    watch_start: Option<String>,
}

/// The hidden-stage background lane. `nice` adjusts the inherited value upward, so this is the
/// strongest non-root priority the runner can request.
pub const BACKGROUND_NICE: i32 = 19;

/// Spawns the existing Gate scripts and tools unchanged.
/// The pid of a process whose command starts with `prefix`, from `ps -axo pid=,command=`.
pub fn running_under(prefix: &str, output: &str) -> Option<u32> {
    output.lines().find_map(|line| {
        let line = line.trim_start();
        let (pid, command) = line.split_once(char::is_whitespace)?;
        let command = command.trim();
        command
            .starts_with(prefix)
            .then(|| pid.parse::<u32>().ok())
            .flatten()
    })
}

pub struct ProcessExecutor {
    root: PathBuf,
    host: Host,
    next_token: u64,
    children: BTreeMap<u64, ChildRecord>,
    /// The output file of every token this executor started and has not retired. `Drop` removes
    /// the remaining ones; a kept failure is removed from this map by `retire`.
    outputs: BTreeMap<u64, PathBuf>,
    stop_grace_ms: u64,
    session_stop_timeout_ms: u64,
    instance: u64,
    /// Content digests read during this run. Each unique path is hashed once; a huge app bundle
    /// would otherwise be read again for every scenario stage.
    digests: BTreeMap<String, Option<String>>,
    /// The runner's own executable. The judge logic is an input: a stored pass proven by another
    /// runner binary must not be reused, even when every stage artifact is unchanged.
    runner_digest: Option<String>,
    /// The environment stages inherit from, filtered through the allowlist. Collected once so a
    /// test or a rehearsal can inject a known parent environment.
    parent_env: BTreeMap<String, String>,
    /// Parent `GLANCE_*`/`VSESSION_*` names a stage was denied.
    dropped: BTreeSet<String>,
    /// The source-tree digest, computed once per run. `None` means not computed yet; an inner
    /// `None` means the tree could not be read.
    source_tree: Option<Option<String>>,
    /// Toolchain reports keyed by the effective `PATH`, computed once per distinct path.
    toolchains: BTreeMap<Option<String>, String>,
    /// The plist reader. A test can point it at a stub; the Mac uses `/usr/libexec/PlistBuddy`.
    plist_buddy: PathBuf,
    /// The watch-runner stage log. Every started stage appends its pid and start time.
    watch_stages: Option<PathBuf>,
    /// The one listen-only user-input detector's JSONL file, passed to every stage.
    user_input_watch: Option<PathBuf>,
}

impl ProcessExecutor {
    pub fn new(host: Host) -> Self {
        let parent_env = std::env::vars().collect();
        Self::with_parent_environment(host, parent_env)
    }

    /// A runner with an explicit parent environment. Used by tests and by the rehearsal path
    /// (#162) so a stage environment can be exercised without changing the process environment.
    pub fn with_parent_environment(host: Host, parent_env: BTreeMap<String, String>) -> Self {
        let _installed = crate::signal::install();
        Self {
            root: host.root.clone(),
            host,
            next_token: 1,
            children: BTreeMap::new(),
            outputs: BTreeMap::new(),
            stop_grace_ms: 10_000,
            session_stop_timeout_ms: 10_000,
            instance: next_instance(),
            digests: BTreeMap::new(),
            runner_digest: std::env::current_exe()
                .ok()
                .and_then(|path| crate::digest::file(&path)),
            parent_env,
            dropped: BTreeSet::new(),
            source_tree: None,
            toolchains: BTreeMap::new(),
            plist_buddy: PathBuf::from("/usr/libexec/PlistBuddy"),
            watch_stages: None,
            user_input_watch: None,
        }
    }

    /// Record every started stage for the detached watch-runner.
    pub fn with_watch_stages(mut self, path: impl Into<PathBuf>) -> Self {
        self.watch_stages = Some(path.into());
        self
    }

    /// Pass the one user-input watch file to every stage.
    pub fn with_user_input_watch(mut self, path: impl Into<PathBuf>) -> Self {
        self.user_input_watch = Some(path.into());
        self
    }

    /// Replace the plist reader. The integration test uses a fixture stub on Linux.
    pub fn with_plist_buddy(mut self, path: impl Into<PathBuf>) -> Self {
        self.plist_buddy = path.into();
        self
    }

    /// The captured output file of a handle this executor still owns. `retire` releases it.
    pub fn output_path(&self, handle: &ProcessHandle) -> Option<&Path> {
        self.outputs.get(&handle.token).map(PathBuf::as_path)
    }

    /// Shorten the TERM grace window for process tests.
    pub fn with_stop_grace(mut self, milliseconds: u64) -> Self {
        self.stop_grace_ms = milliseconds;
        self
    }

    /// Bound `vsessionctl stop` so a hung cleanup cannot keep the user's app away.
    pub fn with_session_stop_timeout(mut self, milliseconds: u64) -> Self {
        self.session_stop_timeout_ms = milliseconds;
        self
    }

    fn resolve_program(&self, program: &str) -> Result<PathBuf, ExecutorError> {
        let path = Path::new(program);
        if path.is_absolute() {
            if path.exists() {
                Ok(path.to_path_buf())
            } else {
                Err(ExecutorError::missing_program(format!(
                    "missing program: {program}"
                )))
            }
        } else if program.contains('/') {
            let joined = self.root.join(program);
            if joined.exists() {
                Ok(joined)
            } else {
                Err(ExecutorError::missing_program(format!(
                    "missing program: {}",
                    joined.display()
                )))
            }
        } else {
            Ok(PathBuf::from(program))
        }
    }

    /// A command for preflight and cleanup helpers. Unlike a stage, these keep today's inherited
    /// parent environment: they build tools or stop a session rather than produce a stage verdict.
    fn command(&self, spec: &crate::stage::CommandSpec) -> Result<Command, ExecutorError> {
        let program = self.resolve_program(&spec.program)?;
        let mut command = Command::new(program);
        command.args(&spec.args);
        command.envs(&spec.env);
        let cwd = spec
            .cwd
            .as_ref()
            .map(|cwd| self.root.join(cwd))
            .unwrap_or_else(|| self.root.clone());
        if cwd.exists() {
            command.current_dir(cwd);
        }
        Ok(command)
    }

    /// The allowlisted parent environment plus the stage's declared values. Dropped
    /// `GLANCE_*`/`VSESSION_*` names accumulate for one report at the end of the run.
    fn stage_environment(
        &mut self,
        declared: &BTreeMap<String, String>,
    ) -> BTreeMap<String, String> {
        let environment = environment::stage_environment(&self.parent_env, declared);
        self.dropped.extend(environment.dropped);
        environment.values
    }

    /// The one environment a spawned stage gets: the allowlisted parent environment, the stage's
    /// declared values, the run's single user-input watch file, and the stage's own spawn
    /// instant. `Priority::Normal` and `Priority::Background` both build their command here, so
    /// the `nice` branch cannot silently drop a name the normal branch adds. The watch is added
    /// after the declared values: the runner's live detector is the authority, and a declared
    /// copy cannot point a stage at another file. `resolve` deliberately does not use this
    /// helper, so the watch and the timestamp stay out of every stage key.
    fn apply_spawn_environment(
        &mut self,
        command: &mut Command,
        declared: &BTreeMap<String, String>,
    ) {
        let values = self.stage_environment(declared);
        command.env_clear();
        command.envs(values);
        if let Some(watch) = &self.user_input_watch {
            // A path, not a lossy string: an unusual checkout can hold non-UTF-8 bytes.
            command.env("GLANCE_USER_INPUT_WATCH", watch);
        }
        // `Scenarios.swift` filters detector events from this Unix epoch millisecond timestamp.
        // Without it the scenario falls back to its own `Date()`, which is later than the stage
        // spawn, so a detector event between spawn and scenario start is invisible. Every
        // spawned stage gets its own instant, captured here immediately before `spawn`.
        command.env(
            "GLANCE_STAGE_STARTED_MS",
            crate::watch::now_unix_ms().to_string(),
        );
    }

    /// One stage process at either priority. Normal stages run directly; background stages run
    /// under `nice -n 19`. Both take the environment from the helper above, and a stage never
    /// inherits the parent environment.
    fn spawn_stage_command(
        &mut self,
        spec: &crate::stage::CommandSpec,
        priority: Priority,
    ) -> Result<Command, ExecutorError> {
        let mut command = if priority == Priority::Background {
            let resolved = self.resolve_program(&spec.program)?;
            let mut nice = Command::new("/usr/bin/nice");
            nice.args(["-n", &BACKGROUND_NICE.to_string()])
                .arg(resolved);
            nice.args(&spec.args);
            nice
        } else {
            self.command(spec)?
        };
        self.apply_spawn_environment(&mut command, &spec.env);
        let cwd = spec
            .cwd
            .as_ref()
            .map(|cwd| self.root.join(cwd))
            .unwrap_or_else(|| self.root.clone());
        if cwd.exists() {
            command.current_dir(cwd);
        }
        Ok(command)
    }

    /// The source tree digest, computed once per run.
    fn source_tree_value(&mut self) -> Option<String> {
        if self.source_tree.is_none() {
            self.source_tree = Some(crate::digest::source_tree(&self.root));
        }
        self.source_tree.clone().flatten()
    }

    /// The toolchain report for one effective `PATH`, computed once per distinct path.
    fn toolchain_value(&mut self, path: Option<&OsStr>) -> String {
        let key = path.map(|path| path.to_string_lossy().into_owned());
        if let Some(report) = self.toolchains.get(&key) {
            return report.clone();
        }
        let report = crate::digest::toolchain_report(path);
        self.toolchains.insert(key, report.clone());
        report
    }

    /// One input resolved to a content fingerprint. A path input keeps its literal path as the
    /// reference so the key can canonicalise it away; the key itself sees only the digest.
    fn resolve_input(
        &mut self,
        input: &Input,
        index: usize,
        toolchain_path: Option<&OsStr>,
    ) -> ResolvedInput {
        match input {
            Input::App(role) => {
                let path = self.host.app(*role);
                self.path_input(format!("app.{}", role.as_str()), path)
            }
            Input::Tool(tool) => {
                let path = self.host.tool(*tool);
                self.path_input(format!("tool.{}", tool.as_str()), path)
            }
            Input::Script(script) => {
                let path = self.root.join(script).to_string_lossy().into_owned();
                self.path_input(format!("script.{script}"), path)
            }
            Input::Scenario(scenario) => {
                ResolvedInput::fact(format!("scenario.{scenario}"), scenario.clone())
            }
            Input::Path { key, path } => self.path_input(format!("path.{key}"), path.clone()),
            Input::HostOs => ResolvedInput::fact("host.os", self.host.os.as_str()),
            Input::MacosBuild => optional_fact(
                "host.macos_build",
                &self.host.macos_build,
                "the macOS build is not set",
            ),
            Input::Display => optional_fact(
                "host.display",
                &self.host.display,
                "the display profile is not set",
            ),
            Input::Hardware => optional_fact(
                "host.hardware",
                &self.host.hardware,
                "the hardware model is not set",
            ),
            Input::HarnessProtocol => {
                ResolvedInput::fact("harness.protocol", self.host.harness_protocol.to_string())
            }
            Input::Ceilings => {
                if self.host.ceilings_digest.is_empty() {
                    ResolvedInput::unreadable("ceilings", None, "release.toml could not be read")
                } else {
                    ResolvedInput::fact("ceilings", self.host.ceilings_digest.clone())
                }
            }
            Input::SourceTree => match self.source_tree_value() {
                Some(digest) => ResolvedInput::content("source.tree", None, digest),
                None => ResolvedInput::unreadable(
                    "source.tree",
                    None,
                    "the source tree could not be read with git",
                ),
            },
            Input::Toolchain => {
                ResolvedInput::fact("toolchain", self.toolchain_value(toolchain_path))
            }
            Input::Constant(value) => {
                ResolvedInput::fact(format!("constant.{index}"), value.clone())
            }
        }
    }

    fn path_input(&mut self, key: String, path: String) -> ResolvedInput {
        match self.path_digest(&path) {
            Some(digest) => ResolvedInput::content(key, Some(path), digest),
            None => ResolvedInput::unreadable(
                key,
                Some(path.clone()),
                format!("{path} is missing or unreadable"),
            ),
        }
    }

    fn path_digest(&mut self, path: &str) -> Option<String> {
        if let Some(cached) = self.digests.get(path) {
            return cached.clone();
        }
        let digest = crate::digest::path(Path::new(path));
        self.digests.insert(path.to_owned(), digest.clone());
        digest
    }

    fn run_capture(
        &self,
        spec: &crate::stage::CommandSpec,
    ) -> Result<PreflightResult, ExecutorError> {
        let mut command = self.command(spec)?;
        let output = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|error| ExecutorError::new(format!("run {}: {error}", spec.program)))?;
        Ok(capture_result(output))
    }

    /// Run a cleanup command with a hard deadline. The exact child gets its own process group;
    /// after the deadline the group is ended, so a hung `vsessionctl stop` cannot block the
    /// away runner's reopen.
    fn run_capture_bounded(
        &self,
        spec: &crate::stage::CommandSpec,
        timeout_ms: u64,
    ) -> Result<PreflightResult, ExecutorError> {
        crate::bounded::output(
            self.command(spec)?,
            std::time::Duration::from_millis(timeout_ms),
        )
        .map(capture_result)
        .map_err(ExecutorError::new)
    }
}

fn capture_result(output: std::process::Output) -> PreflightResult {
    let mut detail = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if !stderr.is_empty() {
        if !detail.is_empty() {
            detail.push_str(" | ");
        }
        detail.push_str(&stderr);
    }
    if detail.len() > 400 {
        detail.truncate(400);
        detail.push_str("...");
    }
    if output.status.success() {
        PreflightResult::ok(if detail.is_empty() {
            "ok".to_owned()
        } else {
            detail
        })
    } else {
        let code = output
            .status
            .code()
            .map(|code| code.to_string())
            .unwrap_or_else(|| "signal".to_owned());
        PreflightResult::failed(format!(
            "exit {code}: {}",
            if detail.is_empty() {
                "<no output>"
            } else {
                &detail
            }
        ))
    }
}

impl Executor for ProcessExecutor {
    fn set_user_input_watch(&mut self, watch: &Path) {
        self.user_input_watch = Some(watch.to_path_buf());
    }

    fn clear_user_input_watch(&mut self) {
        self.user_input_watch = None;
    }

    fn preflight(&mut self, check: &PreflightCheck) -> Result<PreflightResult, ExecutorError> {
        match &check.spec {
            PreflightSpec::EnvUnset { name } => {
                let value = std::env::var_os(name);
                match value {
                    None => Ok(PreflightResult::ok(format!("{name} is unset"))),
                    Some(value) if value.is_empty() => {
                        Ok(PreflightResult::ok(format!("{name} is empty")))
                    }
                    Some(value) => Ok(PreflightResult::failed(format!(
                        "{name}={}",
                        value.to_string_lossy()
                    ))),
                }
            }
            PreflightSpec::PathPrefixRefused { path, prefix } => {
                if Path::new(path).starts_with(prefix) {
                    Ok(PreflightResult::failed(format!(
                        "{path} is under the refused prefix {prefix}"
                    )))
                } else {
                    Ok(PreflightResult::ok(format!("{path} is not under {prefix}")))
                }
            }
            PreflightSpec::PathExists { path } => {
                if Path::new(path).exists() {
                    Ok(PreflightResult::ok(format!("{path} exists")))
                } else {
                    Ok(PreflightResult::failed(format!("{path} is missing")))
                }
            }
            PreflightSpec::PreparedAway { manifest } => {
                match std::fs::read_to_string(manifest)
                    .map_err(|error| error.to_string())
                    .and_then(|text| {
                        serde_json::from_str::<serde_json::Value>(&text)
                            .map_err(|error| error.to_string())
                    }) {
                    Ok(value) if value.get("key").and_then(|key| key.as_str()).is_some() => Ok(
                        PreflightResult::ok(format!("{manifest} is a preparation manifest")),
                    ),
                    Ok(_) => Ok(PreflightResult::failed(format!(
                        "{manifest} is not a preparation manifest"
                    ))),
                    Err(error) => Ok(PreflightResult::failed(format!(
                        "no usable preparation at {manifest}: {error}"
                    ))),
                }
            }
            PreflightSpec::NoRunningAppUnder { app } => {
                let spec = crate::stage::CommandSpec {
                    program: "/bin/ps".to_owned(),
                    args: vec!["-axo".to_owned(), "pid=,command=".to_owned()],
                    env: BTreeMap::new(),
                    cwd: None,
                };
                let result = self.run_capture_bounded(&spec, 2_000)?;
                if !result.ok {
                    return Ok(PreflightResult::failed(format!(
                        "could not read the process list: {}",
                        result.detail
                    )));
                }
                let prefix = format!("{app}/Contents/MacOS/");
                match running_under(&prefix, &result.detail) {
                    Some(pid) => Ok(PreflightResult::failed(format!(
                        "a dev Glance is already running from {app} (pid {pid}); quit it first"
                    ))),
                    None => Ok(PreflightResult::ok(format!(
                        "no process is running from {prefix}"
                    ))),
                }
            }
            PreflightSpec::AppNotQuick { app } => {
                let kind = crate::quick::build_kind(Path::new(app));
                match kind {
                    crate::quick::BuildKind::Release => {
                        Ok(PreflightResult::ok(format!("{app} is not a quick build")))
                    }
                    crate::quick::BuildKind::Quick => Ok(PreflightResult::failed(format!(
                        "{app} is marked {}; memory, latency, calibration and release stages refuse it",
                        crate::quick::BUILD_MARKER_VALUE
                    ))),
                }
            }
            PreflightSpec::BundleIdNot { app, forbidden } => {
                let plist = Path::new(app).join("Contents/Info.plist");
                let spec = crate::stage::CommandSpec {
                    program: self.plist_buddy.to_string_lossy().into_owned(),
                    args: vec![
                        "-c".to_owned(),
                        "Print :CFBundleIdentifier".to_owned(),
                        plist.to_string_lossy().into_owned(),
                    ],
                    env: BTreeMap::new(),
                    cwd: None,
                };
                let result = self.run_capture(&spec)?;
                if result.ok && result.detail.trim() == forbidden {
                    Ok(PreflightResult::failed(format!(
                        "production bundle id: {}",
                        result.detail.trim()
                    )))
                } else if result.ok {
                    Ok(PreflightResult::ok(format!(
                        "bundle id {}",
                        result.detail.trim()
                    )))
                } else {
                    Ok(PreflightResult::failed(format!(
                        "could not read {app}: {}",
                        result.detail
                    )))
                }
            }
            PreflightSpec::CanaryIdentity { app, identity, key } => {
                let text = std::fs::read_to_string(identity).map_err(|error| {
                    ExecutorError::new(format!("read identity {identity}: {error}"))
                })?;
                let data: serde_json::Value = serde_json::from_str(&text)
                    .map_err(|error| ExecutorError::new(format!("parse identity: {error}")))?;
                let bundle = data[key]["bundle_id"].as_str().unwrap_or_default();
                let hash = data[key]["sha256"].as_str().unwrap_or_default();
                if bundle.is_empty() || hash.is_empty() {
                    return Ok(PreflightResult::failed(format!(
                        "identity {identity} has no {key} entry"
                    )));
                }
                let spec = crate::stage::CommandSpec {
                    program: self
                        .host
                        .tools
                        .canary_identity
                        .to_string_lossy()
                        .into_owned(),
                    args: vec![app.clone(), bundle.to_owned(), hash.to_owned()],
                    env: BTreeMap::new(),
                    cwd: None,
                };
                self.run_capture(&spec)
            }
            PreflightSpec::CurrentSessionAbsent { marker } => match std::fs::metadata(marker) {
                Ok(metadata) if metadata.len() > 0 => Ok(PreflightResult::failed(format!(
                    "a current virtual session exists: {marker}"
                ))),
                Ok(_) => Ok(PreflightResult::ok(format!(
                    "no current session at {marker}"
                ))),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(
                    PreflightResult::ok(format!("no current session at {marker}")),
                ),
                Err(error) => Ok(PreflightResult::failed(format!(
                    "cannot read the current-session marker {marker}: {error}"
                ))),
            },
            PreflightSpec::Python {
                program,
                code,
                args,
            } => {
                let spec = crate::stage::CommandSpec {
                    program: program.clone(),
                    args: {
                        let mut all = vec!["-c".to_owned(), code.clone()];
                        all.extend(args.iter().cloned());
                        all
                    },
                    env: BTreeMap::new(),
                    cwd: None,
                };
                self.run_capture(&spec)
            }
            PreflightSpec::Command { command } => self.run_capture(command),
            PreflightSpec::CommandIfMissing { probe, command } => {
                if is_executable(Path::new(probe)) {
                    Ok(PreflightResult::skipped(format!("probe present: {probe}")))
                } else {
                    self.run_capture(command)
                }
            }
            PreflightSpec::OptionalCommand { command } => {
                let path = Path::new(&command.program);
                let absent = if path.is_absolute() {
                    !is_executable(path)
                } else if command.program.contains('/') {
                    !is_executable(&self.root.join(&command.program))
                } else {
                    false
                };
                if absent {
                    Ok(PreflightResult::skipped(format!(
                        "optional program absent: {}",
                        command.program
                    )))
                } else {
                    self.run_capture(command)
                }
            }
        }
    }

    fn resolve(
        &mut self,
        inputs: &[Input],
        declared_env: &BTreeMap<String, String>,
    ) -> Result<Vec<ResolvedInput>, ExecutorError> {
        let effective = self.stage_environment(declared_env);
        // A stage with no PATH cannot find a compiler; report that state rather than quietly
        // falling back to the runner's own PATH.
        let toolchain_path = effective.get("PATH").cloned().unwrap_or_default();
        let mut resolved: Vec<ResolvedInput> = inputs
            .iter()
            .enumerate()
            .map(|(index, input)| {
                self.resolve_input(input, index, Some(OsStr::new(&toolchain_path)))
            })
            .collect();
        resolved.extend(
            effective
                .iter()
                .filter(|(name, _)| environment::is_keyed(name))
                .map(|(name, value)| ResolvedInput::fact(format!("env.{name}"), value.clone())),
        );
        resolved.push(match &self.runner_digest {
            Some(digest) => ResolvedInput::fact("gate.runner", digest.clone()),
            None => ResolvedInput::unreadable(
                "gate.runner",
                None,
                "the gate runner executable could not be read",
            ),
        });
        Ok(resolved)
    }

    fn forget_inputs(&mut self) {
        self.digests.clear();
        self.source_tree = None;
    }

    fn start(
        &mut self,
        command: &crate::stage::CommandSpec,
        priority: Priority,
    ) -> Result<ProcessHandle, ExecutorError> {
        let token = self.next_token;
        self.next_token += 1;
        let mut process = self.spawn_stage_command(command, priority)?;
        let output = std::env::temp_dir().join(format!(
            "glance-gate-{}-{}-{token}.log",
            std::process::id(),
            self.instance
        ));
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&output)
            .map_err(|error| ExecutorError::new(format!("create {}: {error}", output.display())))?;
        let stderr = file
            .try_clone()
            .map_err(|error| ExecutorError::new(format!("clone output: {error}")))?;
        process
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(stderr));
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            process.process_group(0);
        }
        let child = match process.spawn() {
            Ok(child) => child,
            Err(error) => {
                drop(std::fs::remove_file(&output));
                return Err(ExecutorError::new(format!(
                    "spawn {}: {error}",
                    command.program
                )));
            }
        };
        self.outputs.insert(token, output);
        let pid = child.id();
        // The detached watch helper acts on this log when the runner dies. It is written at
        // spawn, before the stage can become the process the helper must end. The returned
        // start time is kept on the record so the end line names the same (pid, start).
        let watch_start = self
            .watch_stages
            .as_ref()
            .and_then(|path| crate::watch::append_stage(path, pid, &command.program));
        let handle = ProcessHandle {
            token,
            pid,
            pgid: Some(pid),
        };
        self.children.insert(
            token,
            ChildRecord {
                child,
                handle,
                done: false,
                finished: None,
                watch_start,
            },
        );
        Ok(handle)
    }

    fn poll(&mut self, handle: &ProcessHandle) -> Result<Poll, ExecutorError> {
        let record = self
            .children
            .get_mut(&handle.token)
            .ok_or_else(|| ExecutorError::new("poll of an unknown process"))?;
        if let Some(finished) = record.finished {
            return Ok(Poll::Finished(finished));
        }
        match record.child.try_wait() {
            Ok(Some(status)) => {
                let finished = status_from(status);
                record.done = true;
                record.finished = Some(finished);
                append_watch_end(&self.watch_stages, record.handle.pid, &record.watch_start);
                Ok(Poll::Finished(finished))
            }
            Ok(None) => Ok(Poll::Running),
            Err(error) => Err(ExecutorError::new(format!("poll {}: {error}", handle.pid))),
        }
    }

    fn output(&mut self, handle: &ProcessHandle) -> Result<String, ExecutorError> {
        // The path survives a stop until `retire`, so a stopped stage's output can still be
        // captured for evidence before the file is released.
        let path = self
            .outputs
            .get(&handle.token)
            .ok_or_else(|| ExecutorError::new("output of an unknown process"))?;
        let mut text = String::new();
        File::open(path)
            .and_then(|mut file| file.read_to_string(&mut text))
            .map_err(|error| ExecutorError::new(format!("read {}: {error}", path.display())))?;
        Ok(text)
    }

    fn artifact(
        &mut self,
        check: &crate::stage::ArtifactCheck,
    ) -> Result<Vec<crate::stage::CheckFinding>, ExecutorError> {
        let mut documents = BTreeMap::new();
        for path in crate::checks::paths(check) {
            let text = std::fs::read_to_string(self.root.join(path))
                .or_else(|_| std::fs::read_to_string(path))
                .map_err(|error| ExecutorError::new(format!("read artifact {path}: {error}")))?;
            documents.insert(path.to_owned(), text);
        }
        Ok(crate::checks::evaluate(check, &documents))
    }

    fn evidence(
        &mut self,
        paths: &[String],
    ) -> Result<Vec<crate::stored::EvidenceDigest>, ExecutorError> {
        let mut digests = Vec::new();
        for path in paths {
            let full = {
                let candidate = self.root.join(path);
                if candidate.exists() {
                    candidate
                } else {
                    std::path::PathBuf::from(path)
                }
            };
            let digest = crate::digest::file(&full).ok_or_else(|| {
                ExecutorError::new(format!("evidence file is missing: {}", full.display()))
            })?;
            digests.push(crate::stored::EvidenceDigest {
                path: path.clone(),
                digest,
            });
        }
        Ok(digests)
    }

    fn prepare_stage(&mut self, stage: &Stage) -> Result<Vec<String>, ExecutorError> {
        let mut moved = Vec::new();
        let mut paths: Vec<&String> = stage.evidence.iter().collect();
        if let Some(stdout) = &stage.stdout_path
            && !stage.evidence.contains(stdout)
        {
            paths.push(stdout);
        }
        for path in paths {
            let full = if Path::new(path).is_absolute() {
                PathBuf::from(path)
            } else {
                self.root.join(path)
            };
            if !full.exists() {
                continue;
            }
            let stale = PathBuf::from(format!("{}.stale", full.display()));
            if stale.exists() {
                if stale.is_dir() {
                    drop(std::fs::remove_dir_all(&stale));
                } else {
                    drop(std::fs::remove_file(&stale));
                }
            }
            std::fs::rename(&full, &stale).map_err(|error| {
                ExecutorError::new(format!(
                    "move old evidence {} aside: {error}",
                    full.display()
                ))
            })?;
            moved.push(path.clone());
        }
        Ok(moved)
    }

    fn write_text(&mut self, path: &str, text: &str) -> Result<(), ExecutorError> {
        let path = Path::new(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                ExecutorError::new(format!("create {}: {error}", parent.display()))
            })?;
        }
        std::fs::write(path, text)
            .map_err(|error| ExecutorError::new(format!("write {}: {error}", path.display())))
    }

    fn stop(&mut self, handle: &ProcessHandle, mode: StopMode) -> Result<(), ExecutorError> {
        let mut record = self
            .children
            .remove(&handle.token)
            .ok_or_else(|| ExecutorError::new("refusing to stop an unknown process"))?;
        let was_done = record.done;
        if !record.done {
            send_signal(handle, mode, "TERM");
            let deadline =
                std::time::Instant::now() + std::time::Duration::from_millis(self.stop_grace_ms);
            loop {
                match record.child.try_wait() {
                    Ok(Some(status)) => {
                        record.done = true;
                        record.finished = Some(status_from(status));
                        // The leader can exit while a child ignores TERM. Give the group the rest
                        // of the grace period, then end what is left of it.
                        if mode == StopMode::ProcessGroup {
                            while group_alive(handle) && std::time::Instant::now() < deadline {
                                std::thread::sleep(std::time::Duration::from_millis(20));
                            }
                            if group_alive(handle) {
                                send_signal(handle, mode, "KILL");
                            }
                        }
                        break;
                    }
                    Ok(None) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    Ok(None) => {
                        send_signal(handle, mode, "KILL");
                        let _killed = record.child.kill();
                        if let Ok(status) = record.child.wait() {
                            record.done = true;
                            record.finished = Some(status_from(status));
                        }
                        break;
                    }
                    Err(error) => {
                        let message = format!("stop pid {}: {error}", handle.pid);
                        self.children.insert(handle.token, record);
                        return Err(ExecutorError::new(message));
                    }
                }
            }
        }
        // A child reaped here, including by `cleanup_all`, writes its end record exactly once.
        // A child already reaped by `poll` wrote it there.
        if !was_done && record.done {
            append_watch_end(&self.watch_stages, record.handle.pid, &record.watch_start);
        }
        Ok(())
    }

    fn session_stop(&mut self, command: &crate::stage::CommandSpec) -> Result<(), ExecutorError> {
        let result = self.run_capture_bounded(command, self.session_stop_timeout_ms)?;
        if result.ok {
            Ok(())
        } else {
            Err(ExecutorError::new(result.detail))
        }
    }

    fn interrupted(&mut self) -> Option<Interrupt> {
        crate::signal::take().map(Interrupt::new)
    }

    fn dropped_environment(&mut self) -> Vec<String> {
        self.dropped.iter().cloned().collect()
    }

    fn retire(&mut self, handle: &ProcessHandle, keep: bool) -> Option<String> {
        let path = self.outputs.remove(&handle.token)?;
        if !keep {
            drop(std::fs::remove_file(&path));
        }
        Some(path.display().to_string())
    }

    fn cleanup_all(&mut self) -> Result<(), ExecutorError> {
        let tokens: Vec<u64> = self.children.keys().copied().collect();
        let mut first_error = None;
        for token in tokens {
            let handle = match self.children.get(&token) {
                Some(record) => record.handle,
                None => continue,
            };
            if let Err(error) = self.stop(&handle, StopMode::ProcessGroup) {
                first_error.get_or_insert(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

fn optional_fact(key: &str, value: &Option<String>, missing: &str) -> ResolvedInput {
    match value {
        Some(value) => ResolvedInput::fact(key, value.clone()),
        None => ResolvedInput::unreadable(key, None, missing),
    }
}

/// Write the watch-runner end record for a child the executor reaped. `watch_start` is the exact
/// value the start record carries; when no watch file is configured or `ps` could not read the
/// start there is nothing to match, so no end is written (the helper ignores empty starts too).
fn append_watch_end(watch_stages: &Option<PathBuf>, pid: u32, watch_start: &Option<String>) {
    if let (Some(path), Some(start)) = (watch_stages, watch_start) {
        crate::watch::append_stage_end(path, pid, start);
    }
}

fn next_instance() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Whether any member of the stage's own process group is left. Signal 0 only checks.
#[allow(unsafe_code)]
fn group_alive(handle: &ProcessHandle) -> bool {
    let Some(pgid) = handle.pgid.and_then(|pgid| i32::try_from(pgid).ok()) else {
        return false;
    };
    // SAFETY: signal 0 checks existence and permission only; it delivers nothing.
    pgid > 1 && unsafe { libc::kill(-pgid, 0) == 0 }
}

fn send_signal(handle: &ProcessHandle, mode: StopMode, signal: &str) {
    let args = match mode {
        StopMode::ProcessGroup => match handle.pgid {
            Some(pgid) => vec![format!("-{signal}"), "--".to_owned(), format!("-{pgid}")],
            None => return,
        },
        StopMode::ExactPid => vec![format!("-{signal}"), handle.pid.to_string()],
    };
    let _sent = Command::new("/bin/kill").args(args).status();
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

impl Drop for ProcessExecutor {
    fn drop(&mut self) {
        // A panic path never calls cleanup_all. Stop every child this executor still owns before
        // the process ends, with a short bound so unwinding cannot hang. TERM first; a group that
        // ignores it gets KILL.
        for (_, record) in std::mem::take(&mut self.children) {
            let ChildRecord {
                mut child,
                handle,
                done,
                watch_start,
                ..
            } = record;
            if done {
                continue;
            }
            send_signal(&handle, StopMode::ProcessGroup, "TERM");
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
            let mut reaped = false;
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => {
                        if handle.pgid.is_some() {
                            while group_alive(&handle) && std::time::Instant::now() < deadline {
                                std::thread::sleep(std::time::Duration::from_millis(20));
                            }
                            if group_alive(&handle) {
                                send_signal(&handle, StopMode::ProcessGroup, "KILL");
                            }
                        }
                        reaped = true;
                        break;
                    }
                    Ok(None) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    Ok(None) => {
                        send_signal(&handle, StopMode::ProcessGroup, "KILL");
                        let killed = child.kill().is_ok();
                        let waited = child.wait().is_ok();
                        reaped = killed || waited;
                        break;
                    }
                    Err(_) => break,
                }
            }
            // The drop reaped the child; a helper that acts after this process is gone must not
            // end a different process that later reuses the pid. A child we could not reap is
            // left without an end record, so the helper still cleans it up.
            if reaped {
                append_watch_end(&self.watch_stages, handle.pid, &watch_start);
            }
        }
        // Kept failures were removed from `outputs` by `retire`; everything still here belongs
        // to an unjudged or interrupted stage and is not left behind.
        for path in self.outputs.values() {
            drop(std::fs::remove_file(path));
        }
    }
}

fn status_from(status: std::process::ExitStatus) -> ExitStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        ExitStatus {
            code: status.code(),
            signal: status.signal(),
        }
    }
    #[cfg(not(unix))]
    {
        ExitStatus {
            code: status.code(),
            signal: None,
        }
    }
}
