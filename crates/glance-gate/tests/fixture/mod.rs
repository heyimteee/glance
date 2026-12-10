//! A small checkout that exercises the rehearsal without the Mac. Tests choose the host facts;
//! everything else is real files in a temporary directory.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use glance_gate::away::AwaySettings;
use glance_gate::plan::{AwayApproval, HostOs, Mode, Plan, PlannedStage};
use glance_gate::rehearse::{CalibrationRecord, Fact, HostEnvironment, HostFacts, ProcessFact};
use glance_gate::stage::{
    Action, AppRole, ArtifactCheck, CommandSpec, Exclusivity, Input, Phase, Resources, Stage,
    StageGroup, Storable,
};
use glance_gate::verdict::FailureClass;

pub const VERSION: &str = "1.3.5";
pub const APP_COMMIT: &str = "abc123";

pub fn host(root: PathBuf, home: PathBuf, os: HostOs) -> glance_gate::plan::Host {
    let mut host = glance_gate::plan::Host::for_repo(root.clone());
    host.os = os;
    host.macos_build = Some("15.2".to_owned());
    host.hardware = Some("Mac16,1".to_owned());
    host.display = Some("Built-in Retina".to_owned());
    host.app.fixed = home.join("dev/glance-v13/t84/dist/Glance.app");
    host.app.canary027 = home.join("dev/glance-v13/canary027/dist/GlanceCanary027.app");
    host.app.pre076 = home.join("dev/glance-v13/e2e-pre076/dist/GlanceE2EPre076.app");
    host.app.canary_activation =
        home.join("dev/glance-v13/t85-canary-activation/GlanceActivationCanary.app");
    host.app.release = root.join("dist/Glance.app");
    host.app.identity = root.join("tools/vsession/canaries/identity.json");
    host.tools.dylib = root.join("tools/vsession/build/vpointer.dylib");
    host.tools.ctl = root.join("tools/vsession/build/vsessionctl");
    host.tools.scenario = root.join("tools/vsession/build/vsession-scenario");
    host.tools.focusprobe = home.join("dev/glance-v13/focusprobe");
    host.tools.canary_identity = root.join("scripts/vsession-canary-identity.sh");
    host.tools.footprint = root.join("bin/footprint");
    host.tools.current_session = home.join("Library/Caches/glance-vsession/current");
    host
}

pub struct Fixture {
    pub temp: PathBuf,
    pub root: PathBuf,
    pub home: PathBuf,
    pub facts: FixtureFacts,
    pub now_ms: u64,
    settings: AwaySettings,
    approval: AwayApproval,
}

impl Fixture {
    pub fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let temp = std::env::temp_dir().join(format!(
            "glance-gate-rehearse-{}-{nanos}",
            std::process::id()
        ));
        let root = temp.join("root");
        let home = temp.join("home");
        fs::create_dir_all(&root).expect("root");
        fs::create_dir_all(&home).expect("home");
        let now_ms = 1_766_000_000_000;
        let settings = AwaySettings {
            quiet_seconds: 30,
            real_cursor_rounds: 10,
            out_dir: temp.join("out"),
            prepared_dir: temp.join("prepared"),
        };
        let approval = AwayApproval::new_at("coffee break", now_ms).expect("approval");
        let mut fixture = Self {
            temp,
            root,
            home,
            facts: FixtureFacts::default(),
            now_ms,
            settings,
            approval,
        };
        fixture.write_checkout();
        fixture.facts.os = HostOs::Linux;
        fixture.facts.environment =
            Fact::Unreadable("the Linux host has no macOS facts".to_owned());
        fixture.facts.calibration = Fact::Known(vec![CalibrationRecord {
            path: fixture
                .root
                .join("tools/vsession/calibration/15.2-deadbeef.json"),
            app_commit: Some(APP_COMMIT.to_owned()),
        }]);
        fixture.facts.programs.insert(
            "/usr/bin/xcrun".to_owned(),
            Fact::Known(fixture.root.join("bin/xcrun")),
        );
        fixture
    }

    /// A fixture whose host facts are all readable, as on the Mac.
    pub fn mac() -> Self {
        let mut fixture = Self::new();
        fixture.facts.os = HostOs::MacOs;
        fixture.facts.environment = Fact::Known(HostEnvironment {
            macos_build: "15.2".to_owned(),
            hardware: "Mac16,1".to_owned(),
            display: "Built-in Retina".to_owned(),
        });
        fixture
    }

    pub fn settings(&self) -> &AwaySettings {
        &self.settings
    }

    pub fn settings_mut(&mut self) -> &mut AwaySettings {
        &mut self.settings
    }

    pub fn approval(&self) -> &AwayApproval {
        &self.approval
    }

    pub fn plan(&self) -> Plan {
        self.plan_with_stages(self.clean_stages())
    }

    pub fn plan_with_stages(&self, stages: Vec<Stage>) -> Plan {
        let host = host(self.root.clone(), self.home.clone(), self.facts.os);
        let stages = stages
            .into_iter()
            .enumerate()
            .map(|(index, stage)| PlannedStage {
                sequence: (index + 1) as u32,
                stage,
            })
            .collect();
        Plan {
            schema: 2,
            run_id: "rehearsal".to_owned(),
            mode: Mode::Away,
            host,
            away_approved: true,
            approval: Some(self.approval.clone()),
            out_dir: Some(self.settings.out_dir.clone()),
            artifact_dirs: Vec::new(),
            preflight: Vec::new(),
            stages,
            deferred: Vec::new(),
            lanes: 1,
            session_slots: 1,
        }
    }

    /// A plan without the calibration tail, for tests that only care about one earlier problem.
    pub fn away_plan(&self) -> Plan {
        self.plan()
    }

    pub fn clean_stages(&self) -> Vec<Stage> {
        let out = self.settings.out_dir.to_string_lossy().into_owned();
        let mut step = command(&self.root.join("scripts/step.sh").to_string_lossy());
        step.env
            .insert("GLANCE_OUT".to_owned(), format!("{out}/step.log"));
        step.env
            .insert("GLANCE_RAW".to_owned(), format!("{out}/step.raw"));
        let step = stage(
            "away.step",
            1,
            Action::Command { command: step },
            Some(format!("{out}/step.log")),
        );
        let check = check_stage(
            "away.step.check",
            2,
            ArtifactCheck::Contains {
                path: format!("{out}/step.log"),
                needles: vec!["step".to_owned()],
            },
        );
        let evidence: Vec<String> = [
            "real-current.txt",
            "settings-visible.log",
            "oracle.txt",
            "fidelity.txt",
            "hidden-chain.json",
            "calibration-evidence.json",
        ]
        .iter()
        .map(|name| format!("{out}/{name}"))
        .collect();
        let evidence_stage = Stage {
            evidence: evidence.clone(),
            ..stage(
                "away.evidence",
                3,
                Action::Command {
                    command: command(true_program()),
                },
                None,
            )
        };
        let record = record_stage(&self.root, &out, 4);
        vec![step, check, evidence_stage, record]
    }

    pub fn write(&self, relative: &str, text: &str, executable: bool) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("parent");
        }
        fs::write(&path, text).expect("write");
        if executable {
            let mut permissions = fs::metadata(&path).expect("metadata").permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&path, permissions).expect("chmod");
        }
    }

    fn write_checkout(&mut self) {
        self.write(
            "Cargo.toml",
            "[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"1.3.5\"\n",
            false,
        );
        let mut lock = String::new();
        for name in [
            "glance-app",
            "glance-core",
            "glance-e2e",
            "glance-gate",
            "glance-macos",
            "glance-ui",
        ] {
            lock.push_str(&format!(
                "[[package]]\nname = \"{name}\"\nversion = \"1.3.5\"\n\n"
            ));
        }
        self.write("Cargo.lock", &lock, false);
        self.write("release.toml", "schema = 1\n", false);
        self.write(
            "CHANGELOG.md",
            "## v1.3.5 — unreleased\n\n- rehearsal fixture\n",
            false,
        );
        self.write(
            "README.md",
            "badge: Status-Active%20Development%20%28v1.3.5%29\n",
            false,
        );
        self.write(
            "crates/glance-core/src/settings.rs",
            "pub const APP_VERSION_LABEL: &str = \"1.3.5\";\n",
            false,
        );
        self.write(
            "scripts/bundle-macos.sh",
            "#!/bin/bash\nset -euo pipefail\nVERSION=\"1.3.5\"\ncat > Info.plist <<'PLIST'\n<key>CFBundleShortVersionString</key>\n<string>${VERSION}</string>\n<key>CFBundleVersion</key>\n<string>${VERSION}</string>\nPLIST\n",
            true,
        );
        self.write(
            "scripts/package-dmg.sh",
            "#!/bin/bash\nset -euo pipefail\nVERSION=\"1.3.5\"\n",
            true,
        );
        self.write(
            "scripts/verify-release-gate.sh",
            "#!/bin/bash\nset -euo pipefail\necho \"==> Running Apple M4 v1.3.5 memory release gate\"\necho \"RELEASE GATE PASSED: All Glance v1.3.5 ceilings verified\"\n",
            true,
        );
        self.write(
            "scripts/check-release.sh",
            "#!/bin/bash\nset -euo pipefail\n",
            true,
        );
        self.write(
            "scripts/check-regressions.sh",
            "#!/bin/bash\nset -euo pipefail\n",
            true,
        );
        self.write("scripts/release_ceilings.py", "print('ceilings')\n", false);
        self.write(
            "scripts/step.sh",
            "#!/bin/sh\nset -u\necho step > \"$GLANCE_OUT\"\necho raw > \"$GLANCE_RAW\"\n",
            true,
        );
        self.write(
            "scripts/needs-out.sh",
            "#!/bin/sh\nset -u\necho \"$GLANCE_OUT\" > \"$GLANCE_OUT\"\n",
            true,
        );
        self.write(
            "scripts/vsession-calibration.py",
            "#!/usr/bin/env python3\nprint('record')\n",
            false,
        );
        self.write(
            "scripts/vsession-canary-identity.sh",
            "#!/bin/sh\nset -eu\n",
            true,
        );
        self.write(
            "scripts/vsession-hidden-consistency.sh",
            "#!/bin/sh\nset -eu\n",
            true,
        );
        self.write(
            "scripts/vsession-settings-seam.sh",
            "#!/bin/sh\nset -eu\n",
            true,
        );
        self.write(
            "scripts/vsession-settings-clipping-repro.sh",
            "#!/bin/sh\nset -eu\n",
            true,
        );
        self.write(
            "scripts/settings-interaction-matrix.sh",
            "#!/bin/sh\nset -eu\n",
            true,
        );
        self.write("scripts/vsession-soak.sh", "#!/bin/sh\nset -eu\n", true);
        self.write(
            "scripts/real_input_gate.swift",
            "// --reg-t156-fixtures\n",
            false,
        );
        self.write("scripts/vsession-load.py", "print('load')\n", false);
        self.write("scripts/gate-settings.sh", "#!/bin/sh\nset -eu\n", true);
        self.write(
            "scripts/vsession-visible-oracle.py",
            "print('oracle')\n",
            false,
        );
        self.write("scripts/vsession-peer-tie.py", "print('peer')\n", false);
        self.write(
            "scripts/vsession-fidelity.py",
            "#!/usr/bin/env python3\nprint('fidelity')\n",
            false,
        );
        self.write(
            "scripts/vsession-calibration-evidence.py",
            "#!/usr/bin/env python3\nprint('evidence')\n",
            false,
        );
        self.write(
            "scripts/vsession-settings-compare.py",
            "#!/usr/bin/env python3\nimport json,sys\nargs=sys.argv[1:]\nout=args[args.index('--out')+1]\nopen(out,'w').write('{\"passed\": true, \"memory\": {\"tier\": \"deferred-to-visible\", \"certified\": false}}\\n')\nprint('compare')\n",
            false,
        );
        self.write(
            "scripts/vsession-app-identity.py",
            "#!/usr/bin/env python3\nimport sys\nprint('identity')\nargs=sys.argv[1:]\nif '--out' in args:\n    open(args[args.index('--out')+1],'w').write('{\"passed\": true}\\n')\n",
            false,
        );
        self.write(
            "scripts/settings-level-order.swift",
            "// level order\n",
            false,
        );
        self.write("scripts/quit-glance.swift", "// quit helper\n", false);
        self.write("bin/footprint", "#!/bin/sh\nexit 0\n", true);
        self.write("bin/xcrun", "#!/bin/sh\nexit 0\n", true);
        for (path, source) in [
            (
                "tools/vsession/dylib/build.sh",
                "tools/vsession/dylib/source.c",
            ),
            (
                "tools/vsession/ctl/build.sh",
                "tools/vsession/ctl/source.swift",
            ),
            (
                "tools/vsession/scenario/build.sh",
                "tools/vsession/scenario/source.swift",
            ),
            (
                "tools/vsession/user-input/build.sh",
                "tools/vsession/user-input/source.swift",
            ),
            (
                "tools/vsession/peer/build.sh",
                "tools/vsession/peer/source.swift",
            ),
        ] {
            self.write(path, "#!/bin/sh\nset -eu\n", true);
            self.write(source, "// source\n", false);
        }
        for tool in [
            "tools/vsession/build/vpointer.dylib",
            "tools/vsession/build/vsessionctl",
            "tools/vsession/build/vsession-scenario",
            "tools/vsession/user-input/build/user-input-detect",
            "tools/vsession/build/real-input-gate",
        ] {
            self.write(
                tool,
                "#!/bin/sh\ncase \"$*\" in *--reg-t156-fixtures*) exit 0;; esac\nexit 0\n",
                true,
            );
        }
        fs::create_dir_all(
            self.root
                .join("tools/vsession/peer/dist/GlancePeer.app/Contents/MacOS"),
        )
        .expect("peer");
        self.write(
            "tools/vsession/peer/dist/GlancePeer.app/Contents/MacOS/GlancePeer",
            "#!/bin/sh\nexit 0\n",
            true,
        );
        self.write(
            "tools/vsession/peer/dist/GlancePeer.app/Contents/Info.plist",
            "<plist><dict><key>CFBundleIdentifier</key><string>com.heyimteee.glance.dev.peer</string><key>CFBundleShortVersionString</key><string>1.3.5</string></dict></plist>\n",
            false,
        );
        let prepared = self.settings.prepared_dir.clone();
        fs::create_dir_all(&prepared).expect("prepared dir");
        for tool in ["settings-level-order", "real-input-gate", "quit-glance"] {
            let path = prepared.join(tool);
            fs::write(&path, "#!/bin/sh\nexit 0\n").expect("prepared tool");
            let mut permissions = fs::metadata(&path).expect("metadata").permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&path, permissions).expect("chmod");
        }
        fs::write(prepared.join("hidden-chain.json"), "{\"scenarios\": []}\n")
            .expect("hidden chain");
        fs::write(prepared.join("fidelity-hidden.json"), "{\"pass\": true}\n")
            .expect("hidden fidelity");
        fs::write(prepared.join("app-identity.json"), "{\"passed\": true}\n")
            .expect("app identity");
        self.write(
            "target/glance-gate/hidden-settings/gate.log",
            "GATE done\n",
            false,
        );
        self.write(
            "target/glance-gate/hidden-settings/summary.json",
            "{\"structural_failures\": [], \"load_flagged\": false}\n",
            false,
        );
        self.write(
            "target/glance-gate/hidden-settings/load.log",
            "GATE_LOAD_SUMMARY samples=1 busy_samples=0\n",
            false,
        );
        self.write("tools/vsession/calibration/.keep", "", false);
        self.write_app(
            "release app",
            &self.root.join("dist/Glance.app"),
            "com.heyimteee.glance.dev",
        );
        self.write_app(
            "fixed app",
            &self.root.join("dist/Glance Dev.app"),
            "com.heyimteee.glance.dev",
        );
        self.write_app(
            "production app",
            &self.root.join("dist/GlanceProduction.app"),
            "com.heyimteee.glance",
        );
        self.write_app(
            "fixed",
            &self.home.join("dev/glance-v13/t84/dist/Glance.app"),
            "com.heyimteee.glance.dev",
        );
        self.write_app(
            "old",
            &self
                .home
                .join("dev/glance-v13/e2e-pre/dist/GlanceE2EPre.app"),
            "com.heyimteee.glance.dev.e2epre",
        );
        self.write_app(
            "canary027",
            &self
                .home
                .join("dev/glance-v13/canary027/dist/GlanceCanary027.app"),
            "com.heyimteee.glance.dev.canary027",
        );
        self.write_app(
            "pre076",
            &self
                .home
                .join("dev/glance-v13/e2e-pre076/dist/GlanceE2EPre076.app"),
            "com.heyimteee.glance.dev.e2epre076",
        );
        self.write_app(
            "activation",
            &self
                .home
                .join("dev/glance-v13/t85-canary-activation/GlanceActivationCanary.app"),
            "com.heyimteee.glance.dev.actcanary",
        );
        let focusprobe = self.home.join("dev/glance-v13/focusprobe");
        if let Some(parent) = focusprobe.parent() {
            fs::create_dir_all(parent).expect("focusprobe parent");
        }
        fs::write(&focusprobe, "#!/bin/sh\nexit 0\n").expect("focusprobe");
        let mut permissions = fs::metadata(&focusprobe).expect("metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&focusprobe, permissions).expect("chmod");
        self.write(
            "tools/vsession/scenario/Sources/Scenarios.swift",
            "// scenario sources\n",
            false,
        );
        let identity = serde_json::json!({
            "canary027": {"bundle_id": "com.heyimteee.glance.dev.canary027", "sha256": self.sha256(&self.home.join("dev/glance-v13/canary027/dist/GlanceCanary027.app"))},
            "e2e_pre076": {"bundle_id": "com.heyimteee.glance.dev.e2epre076", "sha256": self.sha256(&self.home.join("dev/glance-v13/e2e-pre076/dist/GlanceE2EPre076.app"))},
            "activation": {"bundle_id": "com.heyimteee.glance.dev.actcanary", "sha256": self.sha256(&self.home.join("dev/glance-v13/t85-canary-activation/GlanceActivationCanary.app"))},
        });
        self.write(
            "tools/vsession/canaries/identity.json",
            &serde_json::to_string_pretty(&identity).expect("identity"),
            false,
        );
        // Make every tool newer than its source.
        let now = SystemTime::now();
        for tool in [
            "tools/vsession/build/vpointer.dylib",
            "tools/vsession/build/vsessionctl",
            "tools/vsession/build/vsession-scenario",
            "tools/vsession/user-input/build/user-input-detect",
            "tools/vsession/build/real-input-gate",
        ] {
            set_mtime(&self.root.join(tool), now);
        }
        let _ = &mut self.home;
    }

    pub fn write_app(&self, label: &str, app: &Path, bundle: &str) {
        let executable = "Glance";
        fs::create_dir_all(app.join("Contents/MacOS")).expect("app binary dir");
        fs::create_dir_all(app.join("Contents/Resources")).expect("app resources");
        let binary = app.join("Contents/MacOS").join(executable);
        fs::write(&binary, format!("#!/bin/sh\n# {label}\nexit 0\n")).expect("binary");
        let mut permissions = fs::metadata(&binary).expect("metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&binary, permissions).expect("chmod");
        fs::write(
            app.join("Contents/Info.plist"),
            format!(
                "<plist><dict><key>CFBundleIdentifier</key><string>{bundle}</string><key>CFBundleExecutable</key><string>{executable}</string><key>CFBundleShortVersionString</key><string>1.3.5</string><key>CFBundleVersion</key><string>1.3.5</string></dict></plist>\n"
            ),
        )
        .expect("plist");
        fs::write(app.join("Contents/Resources/GlanceCommit"), "abc123\n").expect("commit");
    }

    fn sha256(&self, app: &Path) -> String {
        let binary = app.join("Contents/MacOS/Glance");
        for program in ["sha256sum", "shasum"] {
            let args: Vec<&str> = if program == "shasum" {
                vec!["-a", "256"]
            } else {
                Vec::new()
            };
            if let Ok(output) = Command::new(program).args(args).arg(&binary).output()
                && output.status.success()
            {
                return String::from_utf8_lossy(&output.stdout)
                    .split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .to_owned();
            }
        }
        String::new()
    }
}

pub fn stage(id: &str, order: u32, action: Action, stdout: Option<String>) -> Stage {
    Stage {
        id: id.to_owned(),
        name: id.to_owned(),
        tier: glance_gate::stage::Tier::Hidden,
        group: StageGroup::AwayVisible,
        phase: Phase::Normal,
        order: Some(order),
        inputs: vec![
            Input::Constant("fixture/v1".to_owned()),
            Input::App(AppRole::Fixed),
        ],
        cost_ms: 1,
        likelihood: 1,
        exclusivity: Exclusivity::HIDDEN,
        timeout_ms: 60_000,
        repeats: 1,
        starts_session: false,
        proves: "fixture".to_owned(),
        failure_class: FailureClass::Harness,
        exit_classes: Vec::new(),
        covers: Vec::new(),
        optional: false,
        evidence_only: false,
        resources: Resources::NONE,
        storable: Storable::Unstorable {
            reason: "fixture".to_owned(),
        },
        evidence: Vec::new(),
        warn_only: false,
        certification: false,
        allowed_exit_codes: Vec::new(),
        stdout_path: stdout,
        action,
    }
}

pub fn check_stage(id: &str, order: u32, check: ArtifactCheck) -> Stage {
    stage(id, order, Action::Check { check }, None)
}

/// `/usr/bin/true` where it exists (macOS 27 has no `/bin/true`), else `/bin/true`. This tree
/// cannot share `tests/support` (each test crate declares its own modules), so the helper is
/// duplicated there.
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
    CommandSpec::new(program)
}

pub fn record_stage(root: &Path, out: &str, order: u32) -> Stage {
    let mut command = command("python3")
        .arg(
            root.join("scripts/vsession-calibration.py")
                .to_string_lossy()
                .into_owned(),
        )
        .args([
            "write",
            "--root",
            &root.to_string_lossy(),
            "--run-dir",
            out,
            "--app-commit",
            APP_COMMIT,
            "--app-code-sha256",
            "deadbeef",
        ]);
    command.env.clear();
    stage(
        "away.record.calibration",
        order,
        Action::Command { command },
        None,
    )
}

fn set_mtime(path: &Path, now: SystemTime) {
    // `touch -d @...` is GNU-only; BSD/macOS touch rejects it. Set the mtime directly.
    let result = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|file| file.set_times(fs::FileTimes::new().set_modified(now)));
    if let Err(error) = result {
        eprintln!("touch {}: {error}", path.display());
    }
}

#[derive(Clone)]
pub struct FixtureFacts {
    pub os: HostOs,
    pub environment: Fact<HostEnvironment>,
    pub disk: Fact<u64>,
    pub tags: Fact<Vec<String>>,
    pub processes: Fact<Vec<ProcessFact>>,
    pub by_pid: BTreeMap<u32, Fact<ProcessFact>>,
    pub calibration: Fact<Vec<CalibrationRecord>>,
    pub mtimes: BTreeMap<PathBuf, Fact<u64>>,
    pub programs: BTreeMap<String, Fact<PathBuf>>,
}

impl Default for FixtureFacts {
    fn default() -> Self {
        Self {
            os: HostOs::Linux,
            environment: Fact::Unreadable("no macOS facts".to_owned()),
            disk: Fact::Known(100 * 1024 * 1024 * 1024),
            tags: Fact::Known(Vec::new()),
            processes: Fact::Known(Vec::new()),
            by_pid: BTreeMap::new(),
            calibration: Fact::Known(Vec::new()),
            mtimes: BTreeMap::new(),
            programs: BTreeMap::new(),
        }
    }
}

pub fn facts_with_gate(command: &str, pid: u32) -> FixtureFacts {
    facts_with_process(ProcessFact {
        pid,
        command: command.to_owned(),
    })
}

pub fn facts_with_process(process: ProcessFact) -> FixtureFacts {
    FixtureFacts {
        processes: Fact::Known(vec![process]),
        ..FixtureFacts::default()
    }
}

pub fn facts_with_pid(pid: u32, process: ProcessFact) -> FixtureFacts {
    let mut facts = FixtureFacts::default();
    facts.by_pid.insert(pid, Fact::Known(process));
    facts
}

impl HostFacts for FixtureFacts {
    fn os(&self) -> HostOs {
        self.os
    }

    fn environment(&self) -> Fact<HostEnvironment> {
        self.environment.clone()
    }

    fn free_disk_bytes(&self, _path: &Path) -> Fact<u64> {
        self.disk.clone()
    }

    fn tags(&self, _root: &Path) -> Fact<Vec<String>> {
        self.tags.clone()
    }

    fn process(&self, pid: u32) -> Fact<ProcessFact> {
        self.by_pid.get(&pid).cloned().unwrap_or(Fact::Missing)
    }

    fn processes(&self) -> Fact<Vec<ProcessFact>> {
        self.processes.clone()
    }

    fn calibration(&self, _root: &Path) -> Fact<Vec<CalibrationRecord>> {
        self.calibration.clone()
    }

    fn program(&self, program: &str) -> Fact<PathBuf> {
        if let Some(fact) = self.programs.get(program) {
            return fact.clone();
        }
        let path = Path::new(program);
        if path.is_absolute() {
            return if path.is_file() {
                Fact::Known(path.to_path_buf())
            } else {
                Fact::Missing
            };
        }
        std::env::var_os("PATH")
            .and_then(|paths| {
                std::env::split_paths(&paths)
                    .map(|dir| dir.join(program))
                    .find(|candidate| candidate.is_file())
            })
            .map_or(Fact::Missing, Fact::Known)
    }

    fn modified_ms(&self, path: &Path) -> Fact<u64> {
        if let Some(fact) = self.mtimes.get(path) {
            return fact.clone();
        }
        match fs::metadata(path) {
            Ok(metadata) => match metadata.modified() {
                Ok(modified) => match modified.duration_since(UNIX_EPOCH) {
                    Ok(duration) => Fact::Known(duration.as_millis() as u64),
                    Err(error) => Fact::Unreadable(error.to_string()),
                },
                Err(error) => Fact::Unreadable(error.to_string()),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Fact::Missing,
            Err(error) => Fact::Unreadable(error.to_string()),
        }
    }
}
