//! Shared helpers: paths, plists, mtimes, git facts and the fake executor/report backend.

use super::*;

impl Walk<'_> {
    pub(super) fn repo_program(&self, value: &str) -> Option<PathBuf> {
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

    pub(super) fn out_dir_normalized(&self) -> Option<PathBuf> {
        self.request.plan.out_dir.as_ref().map(|out| normalize(out))
    }

    pub(super) fn under_out(&self, path: &Path) -> Option<PathBuf> {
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

    pub(super) fn is_out_dir(&self, path: &Path) -> bool {
        let Some(out) = self.out_dir_normalized() else {
            return false;
        };
        normalize(path) == out || normalize(&self.request.root.join(path)) == out
    }
}

pub(super) fn dedupe_notes(notes: &mut Vec<Note>) {
    let mut seen = BTreeSet::new();
    notes.retain(|note| seen.insert((note.code.clone(), note.detail.clone())));
}

pub(super) fn action_command(action: &Action) -> Option<&CommandSpec> {
    match action {
        Action::Command { command } | Action::Scenario { command, .. } => Some(command),
        Action::Check { .. } => None,
    }
}

pub(super) fn artifact_paths(check: &ArtifactCheck) -> Vec<PathBuf> {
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

pub(super) fn run_dir_arg(args: &[String]) -> Option<PathBuf> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--run-dir" {
            return iter.next().map(PathBuf::from);
        }
    }
    None
}

pub(super) fn is_script(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|value| value.to_str()),
        Some("sh" | "bash" | "py" | "swift")
    )
}

pub(super) fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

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

pub(super) fn is_output_argument(args: &[String], index: usize) -> bool {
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

pub(super) fn plist_value(app: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(app.join("Contents/Info.plist")).ok()?;
    let marker = format!("<key>{key}</key>");
    let start = text.find(&marker)? + marker.len();
    let tail = &text[start..];
    let value_start = tail.find("<string>")? + "<string>".len();
    let value_end = tail[value_start..].find("</string>")? + value_start;
    Some(tail[value_start..value_end].trim().to_owned())
}

pub(super) fn read_trim(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

pub(super) fn read_json(path: &Path) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

pub(super) fn newest_mtime(
    facts: &dyn HostFacts,
    path: &Path,
    exclude: Option<&Path>,
) -> Option<u64> {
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

/// The fake executor used for the walk's report. It never starts a process: `start` returns a
/// synthetic handle, `poll` finishes at once, and the captured output is a typed scenario
/// document built from the stage's own `--expect-fail` argument.
pub(super) struct RehearsalExecutor {
    pub(super) next: u64,
    pub(super) outputs: BTreeMap<u64, String>,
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
pub(super) struct StepClock {
    pub(super) now: u64,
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
pub(super) struct HealthyGuard;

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
