//! Thin process adapter. It owns every child it starts and can stop only those handles, by
//! exact pid or by the process group created for that child.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use crate::executor::{
    Executor, ExecutorError, ExitStatus, Interrupt, Poll, Priority, ProcessHandle, StopMode,
};
use crate::plan::Host;
use crate::preflight::{PreflightCheck, PreflightResult, PreflightSpec};
use crate::stage::{Input, InputValue};

struct ChildRecord {
    child: Child,
    handle: ProcessHandle,
    output: PathBuf,
    done: bool,
    finished: Option<ExitStatus>,
}

/// The hidden-stage background lane. `nice` adjusts the inherited value upward, so this is the
/// strongest non-root priority the runner can request.
pub const BACKGROUND_NICE: i32 = 19;

/// Spawns the existing Gate scripts and tools unchanged.
pub struct ProcessExecutor {
    root: PathBuf,
    host: Host,
    next_token: u64,
    children: BTreeMap<u64, ChildRecord>,
    stop_grace_ms: u64,
    session_stop_timeout_ms: u64,
    instance: u64,
}

impl ProcessExecutor {
    pub fn new(host: Host) -> Self {
        let _installed = crate::signal::install();
        Self {
            root: host.root.clone(),
            host,
            next_token: 1,
            children: BTreeMap::new(),
            stop_grace_ms: 10_000,
            session_stop_timeout_ms: 10_000,
            instance: next_instance(),
        }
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
        let mut command = self.command(spec)?;
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command
            .spawn()
            .map_err(|error| ExecutorError::new(format!("run {}: {error}", spec.program)))?;
        let handle = ProcessHandle {
            token: 0,
            pid: child.id(),
            pgid: Some(child.id()),
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    let output = child.wait_with_output().map_err(|error| {
                        ExecutorError::new(format!("collect {}: {error}", spec.program))
                    })?;
                    return Ok(capture_result(output));
                }
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Ok(None) => {
                    send_signal(&handle, StopMode::ProcessGroup, "TERM");
                    let grace = std::time::Instant::now()
                        + std::time::Duration::from_millis(self.stop_grace_ms.min(500));
                    while std::time::Instant::now() < grace && group_alive(&handle) {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    if group_alive(&handle) {
                        send_signal(&handle, StopMode::ProcessGroup, "KILL");
                    }
                    let _ = child.wait();
                    return Err(ExecutorError::new(format!(
                        "{} timed out after {timeout_ms} ms and was ended",
                        spec.program
                    )));
                }
                Err(error) => {
                    return Err(ExecutorError::new(format!(
                        "poll {}: {error}",
                        spec.program
                    )));
                }
            }
        }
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
            PreflightSpec::BundleIdNot { app, forbidden } => {
                let plist = Path::new(app).join("Contents/Info.plist");
                let spec = crate::stage::CommandSpec {
                    program: "/usr/libexec/PlistBuddy".to_owned(),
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

    fn resolve(&mut self, inputs: &[Input]) -> Result<Vec<InputValue>, ExecutorError> {
        Ok(inputs
            .iter()
            .map(|input| match input {
                Input::App(role) => InputValue {
                    key: format!("app.{}", role.as_str()),
                    value: self.host.app(*role),
                },
                Input::Tool(tool) => InputValue {
                    key: format!("tool.{}", tool.as_str()),
                    value: self.host.tool(*tool),
                },
                Input::Script(script) => InputValue {
                    key: "script".to_owned(),
                    value: self.root.join(script).to_string_lossy().into_owned(),
                },
                Input::Scenario(scenario) => InputValue {
                    key: "scenario".to_owned(),
                    value: scenario.clone(),
                },
                Input::HostOs => InputValue {
                    key: "host.os".to_owned(),
                    value: self.host.os.as_str().to_owned(),
                },
                Input::MacosBuild => InputValue {
                    key: "host.macos_build".to_owned(),
                    value: self
                        .host
                        .macos_build
                        .clone()
                        .unwrap_or_else(|| "<unset>".to_owned()),
                },
                Input::Display => InputValue {
                    key: "host.display".to_owned(),
                    value: self
                        .host
                        .display
                        .clone()
                        .unwrap_or_else(|| "<unset>".to_owned()),
                },
                Input::HarnessProtocol => InputValue {
                    key: "harness.protocol".to_owned(),
                    value: self.host.harness_protocol.to_string(),
                },
                Input::Ceilings => InputValue {
                    key: "ceilings".to_owned(),
                    value: self.host.ceilings_digest.clone(),
                },
                Input::Constant(value) => InputValue {
                    key: "constant".to_owned(),
                    value: value.clone(),
                },
            })
            .collect())
    }

    fn start(
        &mut self,
        command: &crate::stage::CommandSpec,
        priority: Priority,
    ) -> Result<ProcessHandle, ExecutorError> {
        let token = self.next_token;
        self.next_token += 1;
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
        let mut process = if priority == Priority::Background {
            let resolved = self.resolve_program(&command.program)?;
            let mut nice = Command::new("/usr/bin/nice");
            nice.args(["-n", &BACKGROUND_NICE.to_string()])
                .arg(resolved);
            nice.args(&command.args);
            nice.envs(&command.env);
            let cwd = command
                .cwd
                .as_ref()
                .map(|cwd| self.root.join(cwd))
                .unwrap_or_else(|| self.root.clone());
            if cwd.exists() {
                nice.current_dir(cwd);
            }
            nice
        } else {
            self.command(command)?
        };
        process
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(stderr));
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            process.process_group(0);
        }
        let child = process
            .spawn()
            .map_err(|error| ExecutorError::new(format!("spawn {}: {error}", command.program)))?;
        let pid = child.id();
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
                output,
                done: false,
                finished: None,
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
                Ok(Poll::Finished(finished))
            }
            Ok(None) => Ok(Poll::Running),
            Err(error) => Err(ExecutorError::new(format!("poll {}: {error}", handle.pid))),
        }
    }

    fn output(&mut self, handle: &ProcessHandle) -> Result<String, ExecutorError> {
        let record = self
            .children
            .get(&handle.token)
            .ok_or_else(|| ExecutorError::new("output of an unknown process"))?;
        let mut text = String::new();
        File::open(&record.output)
            .and_then(|mut file| file.read_to_string(&mut text))
            .map_err(|error| {
                ExecutorError::new(format!("read {}: {error}", record.output.display()))
            })?;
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
