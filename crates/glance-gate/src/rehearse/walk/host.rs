//! Host facts read again at the start: approval, the session lock, another Gate, disk, macOS,
//! and the environment the plan was made for.

use super::support::*;
use super::*;

impl Walk<'_> {
    fn check_session_marker(&mut self, marker: &Path) {
        let Some(cache) = marker.parent() else {
            return;
        };
        let lock = cache.join("lock");
        if lock.exists() {
            let owner = std::fs::read_to_string(lock.join("id"))
                .ok()
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty());
            let pointer = owner
                .as_ref()
                .map(|owner| cache.join(format!("current-{owner}")));
            match pointer {
                Some(pointer) => {
                    let run_dir = std::fs::read_to_string(&pointer)
                        .ok()
                        .map(|text| PathBuf::from(text.trim().to_owned()))
                        .filter(|path| !path.as_os_str().is_empty());
                    match run_dir {
                        Some(run_dir) => self.check_session(&run_dir, &pointer, "session lock"),
                        None => self.finding(
                            "lock.stale",
                            format!(
                                "{} says session {} is active, but its current pointer is missing",
                                lock.display(),
                                owner.as_deref().unwrap_or("?")
                            ),
                            format!(
                                "remove {} after confirming no virtual session is running",
                                lock.display()
                            ),
                        ),
                    }
                }
                None => self.finding(
                    "lock.stale",
                    format!("{} exists without an owner id", lock.display()),
                    format!(
                        "remove {} after confirming no virtual session is running",
                        lock.display()
                    ),
                ),
            }
        }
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
        if !text.is_empty() {
            self.check_session(Path::new(text), marker, "current session marker");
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
        let temp = std::env::temp_dir().to_string_lossy().into_owned();
        if let Some(process) = processes.iter().find(|process| {
            process.pid != own
                && runs_a_gate(&process.command)
                // A coverage test runs the same scripts from a temporary fixture root; that is
                // not a Gate on this checkout.
                && !process.command.contains(&temp)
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
        super::approvals::check_user_glance(self.request, &processes, self.findings, self.notes);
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

    pub(super) fn check_environment(&mut self) {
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
                let fields = [
                    (
                        "macOS build",
                        plan.macos_build.as_deref(),
                        environment.macos_build.as_str(),
                    ),
                    (
                        "hardware",
                        plan.hardware.as_deref(),
                        environment.hardware.as_str(),
                    ),
                    (
                        "display profile",
                        plan.display.as_deref(),
                        environment.display.as_str(),
                    ),
                ];
                let mut missing = false;
                for (label, planned, live) in fields {
                    match planned {
                        Some(planned) if planned != live => self.finding(
                            "host.plan-stale",
                            format!("the plan was made for {label} {planned}, the host is {live}"),
                            format!("re-plan with the current {label}"),
                        ),
                        Some(_) => {}
                        None => missing = true,
                    }
                }
                if missing {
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
}

pub(crate) fn check_runtime(
    request: &Request<'_>,
    findings: &mut Vec<Finding>,
    notes: &mut Vec<Note>,
) {
    super::approvals::check_approval(request, findings);
    let marker = &request.plan.host.tools.current_session;
    let mut walk = Walk {
        request,
        facts: request.facts,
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
    walk.check_disk(request.root);
}

pub(crate) fn check_host_facts(
    request: &Request<'_>,
    findings: &mut Vec<Finding>,
    notes: &mut Vec<Note>,
) {
    check_runtime(request, findings, notes);
    let mut walk = Walk {
        request,
        facts: request.facts,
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

/// Whether a process really runs a Gate: its program, or the script its interpreter runs. A shell
/// command, an editor or a search that only mentions a script's name isn't one.
fn runs_a_gate(command: &str) -> bool {
    let mut words = command.split_whitespace();
    while let Some(word) = words.next() {
        match word.rsplit('/').next().unwrap_or(word) {
            "sh" | "bash" | "zsh" | "-zsh" | "-bash" | "nohup" | "caffeinate" => {}
            "nice" => {
                // `nice -n 19 program`
                let mut rest = words.clone();
                if rest.next() == Some("-n") {
                    words.next();
                    words.next();
                }
            }
            "glance-gate" => return words.next() == Some("run"),
            "vsession-mac-gate.sh"
            | "vsession-away-bundle.sh"
            | "verify-release-gate.sh"
            | "settings-interaction-matrix.sh"
            | "vsession-soak.sh"
            | "vsession-final-calibration.sh"
            | "vsession-hidden-consistency.sh" => return true,
            _ => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::runs_a_gate;

    #[test]
    fn only_a_process_that_runs_a_gate_counts() {
        for command in [
            "/bin/bash ./scripts/verify-release-gate.sh --final",
            "sh /Users/x/dev/r135/scripts/vsession-soak.sh 10",
            "nice -n 19 ./scripts/vsession-mac-gate.sh",
            "/Users/x/target/release/glance-gate run --mode hidden",
            "/usr/bin/nohup /Users/x/glance-gate run --mode away",
        ] {
            assert!(runs_a_gate(command), "{command}");
        }
        for command in [
            "/usr/bin/zsh -c grep -n x scripts/verify-release-gate.sh",
            "vim scripts/vsession-soak.sh",
            "grep -rn glance-gate run",
            "/Users/x/glance-gate rehearse --for away",
            "sh mac-lock.sh gates-away ./gates-away.sh",
        ] {
            assert!(!runs_a_gate(command), "{command}");
        }
    }
}
