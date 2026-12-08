//! The detached watch-runner. It is started before Glance is quit and outlives the runner: if
//! the runner is SIGKILLed or crashes, it ends only the stage processes the runner recorded (by
//! exact pid and start time), reopens Glance in the background and restarts the hidden watcher.
//!
//! The helper is a separate process in its own nohup session. It never guesses a pid: a stage
//! line is acted on only when the process's start time still matches, and only when no later
//! end record matches the same recorded stage. The end record matters because `ps -o lstart=`
//! has one-second resolution: a pid reused inside that second has the same identity as the stage
//! that ended. It ends after 40 minutes.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const WATCH_STATE: &str = "watch-state.json";
pub const WATCH_STAGES: &str = "watch-stages.jsonl";
pub const MAX_WATCH_SECONDS: u64 = 40 * 60;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WatchState {
    pub runner_pid: u32,
    pub restored: bool,
    /// Set just before the runner quits the user's Glance.
    pub reopen: bool,
    pub app: Option<String>,
    pub watcher: String,
    pub started_unix_ms: u64,
}

/// The runner's side of the state file. `reopen` is written before the quit and `restored` after
/// the reopen, so a helper that sees a dead runner can tell whether it must act.
pub struct Watch {
    state_path: PathBuf,
    stages_path: PathBuf,
    state: WatchState,
}

impl Watch {
    pub fn create(out_dir: &Path, runner_pid: u32, watcher: PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(out_dir)?;
        let state_path = out_dir.join(WATCH_STATE);
        let stages_path = out_dir.join(WATCH_STAGES);
        drop(std::fs::remove_file(&stages_path));
        let state = WatchState {
            runner_pid,
            restored: false,
            reopen: false,
            app: None,
            watcher: watcher.to_string_lossy().into_owned(),
            started_unix_ms: now_unix_ms(),
        };
        let watch = Self {
            state_path,
            stages_path,
            state,
        };
        watch.write_state()?;
        Ok(watch)
    }

    pub fn stages_path(&self) -> &Path {
        &self.stages_path
    }

    fn write_state(&self) -> std::io::Result<()> {
        crate::journal::ensure_parent(&self.state_path)?;
        let text = serde_json::to_string_pretty(&self.state)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        std::fs::write(&self.state_path, format!("{text}\n"))
    }

    /// The runner is about to quit this exact app; a helper must reopen it if the runner dies.
    /// The helper's liveness check and `open -g -a` take a bundle, so an executable path is
    /// normalized to its `.app` root rather than written to the state as given.
    pub fn reopen(&mut self, app: &Path) -> std::io::Result<()> {
        let bundle = app_bundle_of(app);
        self.state.reopen = true;
        self.state.app = Some(bundle.to_string_lossy().into_owned());
        self.write_state()
    }

    /// The user's Glance is back; the helper may exit without acting.
    pub fn restored(&mut self) -> std::io::Result<()> {
        self.state.restored = true;
        self.write_state()
    }
}

/// The `.app` bundle root of a path inside `Contents/MacOS`, or the path unchanged when it is not
/// an executable inside a bundle. `Watch::reopen` stores only a bundle so the helper's
/// `"{app}/Contents/MacOS/"` liveness prefix and `open -g -a {app}` are always correct.
fn app_bundle_of(app: &Path) -> PathBuf {
    let text = app.to_string_lossy();
    let marker = "/Contents/MacOS";
    if let Some(index) = text.find(marker)
        && index > 0
    {
        let rest = &text[index + marker.len()..];
        if rest.is_empty() || rest.starts_with('/') {
            return PathBuf::from(&text[..index]);
        }
    }
    app.to_path_buf()
}

pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

/// Record one started stage with its exact start time. The helper compares the time again
/// before it ends the pid, so a reused pid is never touched. The returned start time is kept on
/// the executor's child record and written back by [`append_stage_end`]; `None` when `ps` could
/// not read it.
pub fn append_stage(path: &Path, pid: u32, stage: &str) -> Option<String> {
    let start = process_start_time(pid, Path::new("/bin/ps")).unwrap_or_default();
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let line = serde_json::json!({
            "kind": "start",
            "pid": pid,
            "start": start,
            "stage": stage,
        });
        drop(writeln!(file, "{line}"));
    }
    (!start.is_empty()).then_some(start)
}

/// Record that the stage with this exact `(pid, start)` ended. The helper pairs records in file
/// order, so this only excuses the start it belongs to, never a later stage that reuses the same
/// pid inside the same start-time second. An empty start cannot be matched and is not written.
pub fn append_stage_end(path: &Path, pid: u32, start: &str) {
    if start.is_empty() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let line = serde_json::json!({
            "kind": "end",
            "pid": pid,
            "start": start,
        });
        drop(writeln!(file, "{line}"));
    }
}

pub fn process_start_time(pid: u32, ps: &Path) -> Option<String> {
    let output = Command::new(ps)
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn process_alive(pid: u32, ps: &Path) -> bool {
    Command::new(ps)
        .args(["-o", "pid=", "-p", &pid.to_string()])
        .output()
        .map(|output| output.status.success() && !output.stdout.is_empty())
        .unwrap_or(false)
}

fn kill(pid: u32, signal: &str, kill: &Path) -> bool {
    Command::new(kill)
        .args([signal, &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[derive(Clone, Debug)]
pub struct WatchRunnerOptions {
    pub runner_pid: u32,
    pub state: PathBuf,
    pub stages: PathBuf,
    pub ps: PathBuf,
    pub kill: PathBuf,
    pub open: PathBuf,
    pub watcher_bin: Option<PathBuf>,
    pub timeout_seconds: u64,
}

impl Default for WatchRunnerOptions {
    fn default() -> Self {
        Self {
            runner_pid: 0,
            state: PathBuf::new(),
            stages: PathBuf::new(),
            ps: PathBuf::from("/bin/ps"),
            kill: PathBuf::from("/bin/kill"),
            open: PathBuf::from("/usr/bin/open"),
            watcher_bin: None,
            timeout_seconds: MAX_WATCH_SECONDS,
        }
    }
}

/// The helper's main. It waits for the runner; on a dead runner it acts once and exits.
pub fn run_watch_runner(options: &WatchRunnerOptions) -> i32 {
    let deadline = Instant::now() + Duration::from_secs(options.timeout_seconds);
    while Instant::now() < deadline {
        if !process_alive(options.runner_pid, &options.ps) {
            return act(options);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    0
}

/// One start line from `watch-stages.jsonl` and whether a later end line matched it.
struct RecordedStage {
    pid: u32,
    start: String,
    ended: bool,
}

fn act(options: &WatchRunnerOptions) -> i32 {
    let state: WatchState = match std::fs::read_to_string(&options.state)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
    {
        Some(state) => state,
        None => return 1,
    };
    if state.restored {
        return 0;
    }
    // End only the stages whose pid and start time both still match and which never wrote an
    // end record. Records are paired in file order: an end marks the most recent unmatched start
    // with the same `(pid, start)`. That keeps a legitimate end from protecting a later stage
    // that reuses the same pid inside the same start-time second, and an end written before any
    // start (a forged line) cannot excuse a stage at all.
    if let Ok(text) = std::fs::read_to_string(&options.stages) {
        let mut stages: Vec<RecordedStage> = Vec::new();
        for line in text.lines() {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let Some(pid) = value.get("pid").and_then(serde_json::Value::as_u64) else {
                continue;
            };
            let pid = pid as u32;
            let start = value
                .get("start")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if value.get("kind").and_then(serde_json::Value::as_str) == Some("end") {
                if let Some(stage) = stages
                    .iter_mut()
                    .rev()
                    .find(|stage| !stage.ended && stage.pid == pid && stage.start == start)
                {
                    stage.ended = true;
                }
                continue;
            }
            stages.push(RecordedStage {
                pid,
                start,
                ended: false,
            });
        }
        for stage in stages.iter().filter(|stage| !stage.ended) {
            let pid = stage.pid;
            let recorded = stage.start.as_str();
            if recorded.is_empty()
                || process_start_time(pid, &options.ps).as_deref() != Some(recorded)
            {
                continue;
            }
            if kill(pid, "-TERM", &options.kill) {
                let until = Instant::now() + Duration::from_secs(3);
                while Instant::now() < until && process_alive(pid, &options.ps) {
                    std::thread::sleep(Duration::from_millis(100));
                }
                if process_alive(pid, &options.ps)
                    && process_start_time(pid, &options.ps).as_deref() == Some(recorded)
                {
                    let _ = kill(pid, "-KILL", &options.kill);
                }
            }
        }
    }
    // Reopen the exact app if it is gone. `reopen` is only true after the runner decided to
    // quit it, so a not-running app the runner never touched is left alone.
    if state.reopen
        && let Some(app) = &state.app
    {
        let prefix = format!("{app}/Contents/MacOS/");
        let running = Command::new(&options.ps)
            .args(["-axo", "pid=,command="])
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).contains(&prefix))
            .unwrap_or(false);
        if !running {
            drop(
                Command::new(&options.open)
                    .args(["-g", "-a", app])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status(),
            );
        }
    }
    restart_watcher(&state.watcher, options);
    0
}

fn restart_watcher(watcher: &str, options: &WatchRunnerOptions) {
    let dir = Path::new(watcher);
    drop(std::fs::remove_file(dir.join("STOP")));
    let pid = std::fs::read_to_string(dir.join("watch.pid"))
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok());
    if pid.is_some_and(|pid| process_alive(pid, &options.ps)) {
        return;
    }
    let bin = options
        .watcher_bin
        .clone()
        .unwrap_or_else(|| dir.join("hidden-watch"));
    if let Ok(child) = Command::new(&bin)
        .args(["--interval", "0.1", "--seconds", "43200"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .spawn()
    {
        drop(std::fs::write(
            dir.join("watch.pid"),
            format!("{}\n", child.id()),
        ));
    }
}

/// Start the helper in its own session before Glance is quit. The parent returns at once; the
/// helper survives a SIGKILL of the runner and a closed terminal.
pub fn spawn_helper(
    exe: &Path,
    out_dir: &Path,
    runner_pid: u32,
    watcher: &Path,
) -> std::io::Result<()> {
    std::fs::create_dir_all(out_dir)?;
    let state = out_dir.join(WATCH_STATE);
    let stages = out_dir.join(WATCH_STAGES);
    // A new session has no controlling terminal, so closing the terminal cannot SIGHUP the
    // helper. Python does the setsid+exec without an unsafe block in this crate.
    let mut command = Command::new("python3");
    command
        .args([
            "-c",
            "import os,sys\ntry: os.setsid()\nexcept OSError: pass\nos.execv(sys.argv[1], sys.argv[1:])",
        ])
        .arg(exe)
        .args([
            "watch-runner",
            "--runner-pid",
            &runner_pid.to_string(),
            "--state",
            &state.to_string_lossy(),
            "--stages",
            &stages.to_string_lossy(),
            "--timeout-seconds",
            &MAX_WATCH_SECONDS.to_string(),
            "--watcher-bin",
            &watcher.join("hidden-watch").to_string_lossy(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    drop(command.spawn()?);
    Ok(())
}

/// The hidden watcher directory the helper restarts. The guard uses the same default.
pub fn default_watcher_dir() -> PathBuf {
    std::env::var_os("GLANCE_GATE_HIDDEN_WATCH")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|home| home.join("dev/glance-v13/hidden-watch"))
        })
        .unwrap_or_else(|| PathBuf::from("hidden-watch"))
}

/// Parse the helper's arguments. Unknown arguments are refused rather than ignored.
pub fn parse_args(args: &[String]) -> Result<WatchRunnerOptions, String> {
    let mut options = WatchRunnerOptions::default();
    let mut index = 0;
    while index < args.len() {
        let value = |index: usize| {
            args.get(index + 1)
                .cloned()
                .ok_or_else(|| format!("{} needs a value", args[index]))
        };
        match args[index].as_str() {
            "--runner-pid" => {
                options.runner_pid = value(index)?
                    .parse()
                    .map_err(|_| "--runner-pid needs a number".to_owned())?;
                index += 2;
            }
            "--state" => {
                options.state = PathBuf::from(value(index)?);
                index += 2;
            }
            "--stages" => {
                options.stages = PathBuf::from(value(index)?);
                index += 2;
            }
            "--ps" => {
                options.ps = PathBuf::from(value(index)?);
                index += 2;
            }
            "--kill" => {
                options.kill = PathBuf::from(value(index)?);
                index += 2;
            }
            "--open" => {
                options.open = PathBuf::from(value(index)?);
                index += 2;
            }
            "--watcher-bin" => {
                options.watcher_bin = Some(PathBuf::from(value(index)?));
                index += 2;
            }
            "--timeout-seconds" => {
                options.timeout_seconds = value(index)?
                    .parse()
                    .map_err(|_| "--timeout-seconds needs a number".to_owned())?;
                index += 2;
            }
            other => return Err(format!("watch-runner: unknown argument {other}")),
        }
    }
    if options.runner_pid == 0 {
        return Err("watch-runner needs --runner-pid".to_owned());
    }
    if options.state.as_os_str().is_empty() {
        return Err("watch-runner needs --state".to_owned());
    }
    Ok(options)
}

/// Read a stage file for tests and the helper; one JSON object per line.
pub fn read_stages(path: &Path) -> Vec<BTreeMap<String, serde_json::Value>> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str::<BTreeMap<String, serde_json::Value>>(line).ok())
        .collect()
}
