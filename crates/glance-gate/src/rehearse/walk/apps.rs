//! The app bundles the path uses: identity, version, commit, quick marker.

use super::support::*;
use super::*;

impl Walk<'_> {
    pub(super) fn check_apps(&mut self) {
        let host = self.request.plan.host.clone();
        let used = used_app_roles(self.request.plan);
        let table = [
            (AppRole::Fixed, "fixed test app", true),
            (AppRole::Release, "release app", true),
            (AppRole::Canary027, "REG-027 canary", false),
            (AppRole::Pre076, "REG-076 canary", false),
            (AppRole::CanaryActivation, "activation canary", false),
        ];
        let cargo_version = crate::rehearse::versions::workspace_version(self.request.root).ok();
        let fixed_commit = read_trim(&host.app.fixed.join("Contents/Resources/GlanceCommit"));
        for (role, label, required) in table {
            if used.contains(&role) {
                self.check_app(
                    label,
                    host.app.get(role),
                    required,
                    cargo_version.as_deref(),
                    fixed_commit.as_deref(),
                );
            }
        }
        if let Some(old) = old_app(self.request.plan) {
            self.check_app(
                "old-build REG-154 app",
                &old,
                true,
                cargo_version.as_deref(),
                fixed_commit.as_deref(),
            );
        }
    }

    fn check_app(
        &mut self,
        role: &str,
        path: &Path,
        required: bool,
        cargo_version: Option<&str>,
        fixed_commit: Option<&str>,
    ) {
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
                    format!(
                        "the {role} path is <unset>; this host cannot read the facts that fill it"
                    ),
                );
            }
            return;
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
            return;
        }
        if path.starts_with("/Applications/") {
            self.finding(
                "app.production-path",
                format!("the {role} {} is under /Applications", path.display()),
                "point the plan at a test app outside /Applications".to_owned(),
            );
        }
        let release_only = matches!(
            role,
            "fixed test app" | "release app" | "old-build REG-154 app"
        );
        if release_only && crate::quick::build_kind(path) == crate::quick::BuildKind::Quick {
            self.findings.push(
                Finding::new(
                    "app.quick-build",
                    format!(
                        "the {role} {} is marked GlanceBuildKind=quick (a fast test build)",
                        path.display()
                    ),
                    format!("rebuild the {role} with the shipping profile"),
                )
                .incident("2026-12-08: a quick build is never used for memory, latency or a release (#171)"),
            );
        }
        let bundle = plist_value(path, "CFBundleIdentifier");
        match plist_value(path, "CFBundleExecutable") {
            Some(executable) if path.join("Contents/MacOS").join(&executable).is_file() => {}
            _ => self.finding(
                "app.executable",
                format!(
                    "the {role} {} has no Contents/MacOS executable",
                    path.display()
                ),
                format!("rebuild {}", path.display()),
            ),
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
                cargo_version,
                plist_value(path, "CFBundleShortVersionString"),
            )
            && expected != actual
        {
            self.finding(
                "version.app-plist",
                format!("the {role} announces {actual}, Cargo.toml says {expected}"),
                format!("rebuild the {role} from this checkout"),
            );
        }
        if role == "fixed test app"
            && let Some(commit) = fixed_commit
            && let Some(planned) = plan_app_commit(self.request.plan)
            && commit != planned
        {
            self.finding(
                "app.commit-plan",
                format!("the fixed test app is commit {commit}, the plan records {planned}"),
                "re-plan with the app's commit, or rebuild the app from the planned commit"
                    .to_owned(),
            );
        }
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

fn plan_app_commit(plan: &Plan) -> Option<&str> {
    plan.stages.iter().find_map(|planned| {
        if planned.stage.id != "away.record.calibration" {
            return None;
        }
        let Action::Command { command } = &planned.stage.action else {
            return None;
        };
        let mut iter = command.args.iter();
        while let Some(arg) = iter.next() {
            if arg == "--app-commit" {
                return iter.next().map(String::as_str);
            }
        }
        None
    })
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
