//! The tools the path uses: existence, age against their sources and the real-input fixture.

use super::support::*;
use super::*;

impl Walk<'_> {
    pub(super) fn check_tools(&mut self) {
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
        let used = used_tools(self.request.plan);
        for (name, tool, source) in tools {
            if !used.contains(&tool) {
                continue;
            }
            if !tool.exists() {
                if produced_by_plan(self.request.plan, &tool) {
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
