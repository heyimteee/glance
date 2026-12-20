//! End-to-end: prepare, rehearse and an away run with stub scripts as real processes. A Discord
//! process appears mid-run, a TERM reaches the runner, and a Settings stage fails. Every path must
//! leave no child behind and must put the fake Glance back.

#![cfg(unix)]

mod fixture;
mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use glance_gate::away::{AwayFacts, AwayRequest, plan_away, run_away};
use glance_gate::clock::SystemClock;
use glance_gate::journal::JournalEvent;
use glance_gate::prepare::{PrepareRequest, prepare};
use glance_gate::process::ProcessExecutor;
use glance_gate::schedule::ScheduleOptions;
use glance_gate::user_app::RunningUserGlance;

use fixture::Fixture;
use support::mac_safe::MacSafe;
use support::{FakeUserGlance, RecordingJournal, ScriptedGuard};

/// The signal test raises SIGTERM for the whole process, so the e2e cases run one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn chmod(path: &Path) {
    let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).expect("chmod");
}

fn write(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent");
    }
    std::fs::write(&path, text).expect("write");
    chmod(&path);
}

struct World {
    fixture: Fixture,
    plist: PathBuf,
    watcher: PathBuf,
    ps: PathBuf,
    pmset: PathBuf,
    ioreg: PathBuf,
    discord_flag: PathBuf,
    settings_fail: PathBuf,
    known_fail: PathBuf,
    settings_pid: PathBuf,
    settings_sleep: PathBuf,
    detector_log: PathBuf,
    safe: MacSafe,
}

impl World {
    fn new() -> Self {
        let fixture = Fixture::mac();
        let root = fixture.root.clone();
        let safe = MacSafe::new(&fixture.temp);
        // Git makes the source-tree input readable. target/ is ignored so the journals the run
        // writes do not change the tree digest between the hidden run and `proved`.
        std::fs::write(root.join(".gitignore"), "target/\ndist/\n").expect("gitignore");
        std::fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../tools/vsession/scenario/Sources/Scenarios.swift"),
            root.join("tools/vsession/scenario/Sources/Scenarios.swift"),
        )
        .expect("copy the real scenario source for the user-path guard");
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .expect("git init");
        Command::new("git")
            .args([
                "-c",
                "user.email=gate@example.invalid",
                "-c",
                "user.name=gate",
                "add",
                "-A",
            ])
            .current_dir(&root)
            .status()
            .expect("git add");
        Command::new("git")
            .args([
                "-c",
                "user.email=gate@example.invalid",
                "-c",
                "user.name=gate",
                "commit",
                "-qm",
                "fixture",
            ])
            .current_dir(&root)
            .status()
            .expect("git commit");

        let temp = fixture.temp.clone();
        let out = fixture.settings().out_dir.clone();
        std::fs::create_dir_all(&out).expect("out");
        let plist = temp.join("PlistBuddy");
        write(
            &temp,
            "PlistBuddy",
            "#!/bin/sh\ncase \"$*\" in *CFBundleIdentifier*) echo com.heyimteee.glance.dev ;; *CFBundleExecutable*) echo Glance ;; *) echo 1 ;; esac\n",
        );
        let watcher = temp.join("watcher");
        std::fs::create_dir_all(&watcher).expect("watcher");
        write(
            &watcher,
            "hidden-watch",
            &format!(
                "#!/bin/sh\necho $$ > \"{}/watch.pid\"\nwhile [ ! -e \"{}/STOP\" ]; do sleep 0.03; done\n",
                watcher.display(),
                watcher.display()
            ),
        );
        let ps = temp.join("ps");
        write(
            &temp,
            "ps",
            &format!(
                "#!/bin/sh\nif [ -e \"{}\" ]; then echo '  4242 /Applications/Discord.app/Contents/MacOS/Discord'; fi\nexit 0\n",
                temp.join("discord").display()
            ),
        );
        let pmset = temp.join("pmset");
        write(
            &temp,
            "pmset",
            "#!/bin/sh\nprintf 'Assertion status system-wide:\\n'\n",
        );
        let ioreg = temp.join("ioreg");
        write(
            &temp,
            "ioreg",
            "#!/bin/sh\necho '\"IOConsoleUsers\" = ({\"kCGSSessionOnConsoleKey\"=Yes})'\n",
        );
        write(
            &root,
            "bin/xcrun",
            r#"#!/bin/sh
out=""
prev=""
for arg in "$@"; do
    if [ "$prev" = "-o" ]; then out="$arg"; fi
    prev="$arg"
done
[ -n "$out" ] || exit 0
if [ "$(basename "$out")" = "real-input-gate" ]; then
    cat > "$out" <<'GATE'
#!/bin/sh
rep=""
prev=""
for arg in "$@"; do
    if [ "$prev" = "--report-out" ]; then rep="$arg"; fi
    prev="$arg"
done
printf 'REAL_SUMMARY runs=10 keeps=10 takes=10 click=10 row2=10 row0=10 switch=10 popup=10 speed=10 preview=10 rekey=10 tab=10 esc=10 gear=10 menu=10\n'
printf 'REAL restored cursor=10.0,20.0 cursor_now=10.0,20.0 user_windows_unchanged=true user_ok=true\n'
printf 'front=com.test.front\n'
[ -n "$rep" ] && printf 'report\n' > "$rep"
exit 0
GATE
elif [ "$(basename "$out")" = "settings-level-order" ]; then
    cat > "$out" <<'ORDER'
#!/bin/sh
printf '%s\n' "${GLANCE_USER_INPUT_WATCH:-}"
exit 0
ORDER
else
    cat > "$out" <<'TOOL'
#!/bin/sh
exit 0
TOOL
fi
chmod +x "$out"
rm -f "${out%/*}/$(basename "$out").ready"
exit 0
"#,
        );
        write(
            &root,
            "scripts/gate-settings.sh",
            r#"#!/bin/sh
out=${GLANCE_GATE_OUT:?}
mkdir -p "$(dirname "$out")"
[ -n "${GLANCE_GATE_APP_PID:-}" ] && echo $$ > "$GLANCE_GATE_APP_PID"
if [ "$1" = "--hidden" ]; then
    art=${GLANCE_GATE_ARTIFACTS:?}
    mkdir -p "$art"
    printf '{"structural_failures": []}\n' > "$art/summary.json"
    printf 'GATE_LOAD_SUMMARY samples=10 busy_samples=0\n' > "$art/load.log"
    printf 'GATE done\n' > "$out"
    exit 0
fi
base=$(dirname "$out")
temp=$(dirname "$base")
sleep "$(cat "$temp/settings-sleep" 2>/dev/null || echo 0.2)"
printf 'GATE done\nGATE memory_open_mb=27.1\nGATE close10_mb=23.9\n' > "$out"
if [ -e "$temp/settings-fail" ]; then
    printf 'GATE fail=target3 tab=slow\n' >> "$out"
    exit 1
fi
if [ -e "$temp/known-fail" ]; then
    printf 'GATE fail=target5 pane=idle\n' >> "$out"
    exit 1
fi
exit 0
"#,
        );
        let verify_release_gate = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--final\" ]; then printf 'RELEASE GATE PASSED: All Glance v{} Apple M4 ceilings verified; focus/cursor/key contract unchanged.\\n'; fi\nexit 0\n",
            env!("CARGO_PKG_VERSION")
        );
        write(
            &root,
            "scripts/verify-release-gate.sh",
            &verify_release_gate,
        );
        write(
            &root,
            "tools/vsession/build/vsession-scenario",
            r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
if args and args[0] == "chain":
    checks = [{"id": c, "ok": True} for c in
              ["gear_opens_settings", "menu_opens_settings", "tab_moves_focus",
               "esc_closes_settings", "sidebar_hover_changes"]]
    print(json.dumps({"scenarios": [{"checks": checks}]}))
    sys.exit(0)
expect = []
for arg in args:
    if arg.startswith("--expect-fail="):
        expect = [part for part in arg.split("=", 1)[1].split(",") if part]
checks = [{"id": target, "ok": False,
           "detail": {"attribution": "none", "real_events": 0}} for target in expect]
if not checks:
    checks = [{"id": "fixture", "ok": True,
               "detail": {"attribution": "none", "real_events": 0}}]
print(json.dumps({"ok": not expect, "scenario": "stub",
                  "pass": len(checks) - len(expect), "fail": len(expect),
                  "checks": checks}))
"#,
        );
        write(
            &root,
            "tools/vsession/build/vsessionctl",
            "#!/bin/sh\ncase \"$1\" in focus) echo '{\"front_pid\":7,\"front_bundle\":\"com.test.front\"}' ;; esac\nexit 0\n",
        );
        write(
            &root,
            "tools/vsession/user-input/build/user-input-detect",
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\ncase \"$1\" in --seconds) sleep 0.05; exit 0 ;; --watch-out) exec sleep 30 ;; esac\nexit 0\n",
                temp.join("detector.log").display()
            ),
        );
        write(
            &root,
            "scripts/vsession-fidelity.py",
            "#!/usr/bin/env python3\nimport sys\nargs=sys.argv[1:]\nif \"--hidden-only\" in args:\n    out=args[args.index(\"--out\")+1]\n    open(out,\"w\").write('{\"pass\": true}\\n')\nprint('fidelity ok')\n",
        );
        write(
            &root,
            "scripts/vsession-calibration-evidence.py",
            "#!/usr/bin/env python3\nimport sys\nargs=sys.argv[1:]\nout=args[args.index(\"--out\")+1]\nopen(out+\"/calibration-evidence.json\",\"w\").write('{\"calibration\": {\"real_cursor\": true}}\\n')\nprint('evidence ok')\n",
        );
        write(
            &root,
            "scripts/vsession-calibration.py",
            "#!/usr/bin/env python3\nimport os, sys, json\nargs=sys.argv[1:]\nroot=args[args.index('--root')+1]\nd=os.path.join(root,'tools/vsession/calibration')\nos.makedirs(d,exist_ok=True)\nopen(os.path.join(d,'e2e-record.json'),'w').write(json.dumps({'ok': True})+'\\n')\nprint('record written')\n",
        );
        write(
            &root,
            "scripts/vsession-visible-oracle.py",
            "#!/usr/bin/env python3\nprint('oracle ok')\n",
        );
        write(
            &root,
            "scripts/vsession-peer-tie.py",
            "#!/usr/bin/env python3\nprint('peer tie ok')\n",
        );
        write(&root, "tools/vsession/peer/build.sh", "#!/bin/sh\nexit 0\n");
        write(
            &root,
            "scripts/bundle-macos.sh",
            "#!/bin/bash\nset -euo pipefail\nVERSION=\"1.3.5\"\ncat > Info.plist <<'PLIST'\n<key>CFBundleShortVersionString</key>\n<string>${VERSION}</string>\n<key>CFBundleVersion</key>\n<string>${VERSION}</string>\nPLIST\n",
        );
        // The real compiled tool paths exist before prepare and are replaced by the xcrun stub.
        for tool in ["real-input-gate", "settings-level-order", "quit-glance"] {
            write(
                &fixture.settings().prepared_dir,
                tool,
                "#!/bin/sh\nexit 0\n",
            );
        }
        let temp = fixture.temp.clone();
        let settings_pid = fixture.settings().out_dir.join("settings-app-pid");
        safe.assert_complete();
        Self {
            fixture,
            plist,
            watcher,
            ps,
            pmset,
            ioreg,
            discord_flag: temp.join("discord"),
            settings_fail: temp.join("settings-fail"),
            known_fail: temp.join("known-fail"),
            settings_pid,
            settings_sleep: temp.join("settings-sleep"),
            detector_log: temp.join("detector.log"),
            safe,
        }
    }

    fn host(&self) -> glance_gate::plan::Host {
        let mut host = fixture::host(
            self.fixture.root.clone(),
            self.fixture.home.clone(),
            self.fixture.facts.os,
        );
        host.app.fixed = self.fixture.root.join("dist/Glance Dev.app");
        host
    }

    fn facts(&self) -> AwayFacts {
        AwayFacts {
            app_commit: fixture::APP_COMMIT.to_owned(),
            app_code_sha256: "fixed-sha".to_owned(),
            app_bundle_id: "com.heyimteee.glance.dev".to_owned(),
            settings_open_mb: "28.0".to_owned(),
            settings_closed_mb: "24.4".to_owned(),
        }
    }

    fn away_plan(&self) -> glance_gate::away::AwayPlan {
        plan_away(
            &self.host(),
            &AwayRequest {
                approval: self
                    .fixture
                    .approval()
                    .clone()
                    .allowing_quitting_user_glance(),
                settings: self.fixture.settings().clone(),
                facts: self.facts(),
                run_id: "e2e".to_owned(),
                require_facts: true,
                now_ms: self.fixture.now_ms,
            },
        )
        .expect("away plan")
    }

    fn prepare(&self) -> glance_gate::prepare::PrepareOutcome {
        let host = self.host();
        let facts = self.facts();
        let outcome = prepare(
            &PrepareRequest {
                host: &host,
                settings: self.fixture.settings(),
                approval: self.fixture.approval(),
                facts: &facts,
                run_id: "e2e".to_owned(),
                now_ms: self.fixture.now_ms,
                token_path: self.fixture.temp.join("rehearsal-away.json"),
                schedule: ScheduleOptions::default(),
                quit_helper_source: self.fixture.root.join("scripts/quit-glance.swift"),
            },
            &mut ProcessExecutor::with_parent_environment(host.clone(), self.safe.parent_env())
                .with_plist_buddy(&self.plist),
            &mut SystemClock::new(),
            &mut ScriptedGuard::healthy(),
            &mut glance_gate::journal::VecJournal::default(),
            &self.fixture.facts,
        );
        assert!(outcome.ready, "{:#?}", outcome.findings);
        outcome
    }

    fn start_watcher(&self) {
        Command::new("/bin/sh")
            .arg("-c")
            .arg(format!(
                "\"{}\" >/dev/null 2>&1 &",
                self.watcher.join("hidden-watch").display()
            ))
            .status()
            .expect("watcher");
        let deadline = Instant::now() + Duration::from_secs(2);
        while !self.watcher.join("watch.pid").exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn stop_watcher(&self) {
        drop(std::fs::remove_file(self.watcher.join("STOP")));
        if let Ok(text) = std::fs::read_to_string(self.watcher.join("watch.pid"))
            && let Ok(pid) = text.trim().parse::<i32>()
        {
            drop(Command::new("/bin/kill").arg(pid.to_string()).status());
        }
    }

    fn run(
        &self,
        prepare: bool,
    ) -> (
        glance_gate::away::AwayReport,
        RecordingJournal,
        FakeUserGlance,
    ) {
        if prepare {
            let _ = self.prepare();
        }
        let host = self.host();
        let plan = self.away_plan();
        let mut executor =
            ProcessExecutor::with_parent_environment(host.clone(), self.safe.parent_env())
                .with_plist_buddy(&self.plist);
        let mut guard = glance_gate::mac::SystemGuard::with_watcher_dir(
            host.root.clone(),
            self.watcher.clone(),
        )
        .with_commands(&self.ps, &self.pmset, &self.ioreg);
        let mut user = FakeUserGlance::running(RunningUserGlance {
            pid: 4242,
            executable: PathBuf::from("/Applications/Glance.app/Contents/MacOS/Glance"),
        });
        let mut journal = RecordingJournal::default();
        let mut clock = SystemClock::new();
        let report = run_away(
            glance_gate::away::AwayRun {
                plan: &plan.plan,
                approval: &plan.approval,
                facts: plan.facts.clone(),
                out_dir: plan.settings.out_dir.clone(),
                estimate_ms: plan.estimate_ms,
                now_ms: self.fixture.now_ms,
                diagnostic: false,
                watch: None,
            },
            &mut executor,
            &mut clock,
            &mut guard,
            &mut journal,
            &mut user,
        );
        (report, journal, user)
    }
}

fn pid_alive(pid: u32) -> bool {
    Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn started_ids(journal: &RecordingJournal) -> Vec<String> {
    journal
        .events
        .iter()
        .filter_map(|event| match event {
            JournalEvent::StageStarted { stage_id, .. } => Some(stage_id.clone()),
            _ => None,
        })
        .collect()
}

fn wait_for_settings_pid(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !path.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(path.exists(), "the slow Settings process did not start");
    std::thread::sleep(Duration::from_millis(50));
}

#[test]
fn prepare_rehearse_and_a_passing_away_run_leave_the_fake_glance_back() {
    let _serial = serial();
    let world = World::new();
    world.start_watcher();
    world.prepare();
    let (report, journal, user) = world.run(false);
    assert_eq!(report.report.exit_code, 0, "{:#?}", report.report.verdict);
    assert!(report.certified, "{:#?}", report.warnings);
    assert!(report.not_run.is_empty(), "{:?}", report.not_run);
    assert!(report.away_ms > 0);
    assert_eq!(user.reopen_calls, 1, "the fake Glance is back");
    assert_eq!(
        user.state,
        glance_gate::user_app::UserGlanceState::Running(RunningUserGlance {
            pid: 4243,
            executable: PathBuf::from("/Applications/Glance.app/Contents/MacOS/Glance"),
        })
    );
    let started = started_ids(&journal);
    for stage in [
        "away.quiet",
        "away.settings.visible",
        "away.settings.check",
        "away.window-order",
        "away.real.current",
        "away.oracle",
        "away.peer.tie",
        "away.fidelity.visible",
        "away.record.calibration",
        "away.final",
    ] {
        assert!(
            started.contains(&stage.to_owned()),
            "{stage} did not run: {started:?}"
        );
    }
    if let Ok(text) = std::fs::read_to_string(&world.settings_pid)
        && let Ok(pid) = text.trim().parse::<u32>()
    {
        assert!(
            !pid_alive(pid),
            "the Settings process {pid} is still running"
        );
    }
    assert!(
        !world.watcher.join("STOP").exists(),
        "the watcher's STOP file is removed on exit"
    );
    world.stop_watcher();
    drop(std::fs::remove_dir_all(&world.fixture.temp));
}

#[test]
fn the_away_order_stage_receives_the_live_persistent_detector_watch() {
    let _serial = serial();
    let world = World::new();
    world.start_watcher();
    world.prepare();
    let (report, journal, _user) = world.run(false);
    assert_eq!(report.report.exit_code, 0, "{:#?}", report.report.verdict);
    assert!(
        started_ids(&journal).contains(&"away.window-order".to_owned()),
        "the order stage did not run"
    );

    let path = world.fixture.settings().out_dir.join("window-order.txt");
    let reported = std::fs::read_to_string(&path)
        .expect("the order stage must write the watch path it saw")
        .trim()
        .to_owned();
    assert!(
        !reported.is_empty(),
        "away.window-order ran without GLANCE_USER_INPUT_WATCH"
    );
    assert!(
        Path::new(&reported).is_file(),
        "the stage got {reported}, which is not the running detector's file"
    );

    // The pre-start sample starts exactly one persistent detector; the stage must receive the
    // file that same detector writes. No second detector is started for away stages.
    let log = std::fs::read_to_string(&world.detector_log).expect("detector log");
    let watchers: Vec<&str> = log
        .lines()
        .filter(|line| line.starts_with("--watch-out "))
        .collect();
    assert_eq!(
        watchers.len(),
        1,
        "an away run must start exactly one persistent detector: {log}"
    );
    let spawned = watchers[0]
        .split_whitespace()
        .nth(1)
        .expect("the detector's watch path");
    assert_eq!(
        reported, spawned,
        "away.window-order saw a different watch file than the detector writes"
    );

    world.stop_watcher();
    drop(std::fs::remove_file(&reported));
    drop(std::fs::remove_dir_all(&world.fixture.temp));
}

#[test]
fn discord_appearing_mid_run_stops_within_a_second_and_restores_glance() {
    let _serial = serial();
    let world = World::new();
    world.start_watcher();
    world.prepare();
    std::fs::write(&world.settings_sleep, "3").expect("slow settings");
    let flag = world.discord_flag.clone();
    let settings_pid = world.settings_pid.clone();
    let started = Arc::new(AtomicBool::new(false));
    let started_for_thread = started.clone();
    std::thread::spawn(move || {
        wait_for_settings_pid(&settings_pid);
        std::fs::write(&flag, "discord").expect("discord flag");
        started_for_thread.store(true, Ordering::SeqCst);
    });
    let (report, journal, user) = world.run(false);
    assert!(started.load(Ordering::SeqCst));
    assert!(
        report.report.verdict.is_environment(),
        "{:#?}",
        report.report.verdict
    );
    assert_eq!(user.reopen_calls, 1);
    let started = started_ids(&journal);
    assert!(
        !started.contains(&"away.window-order".to_owned()),
        "a later stage started after the Discord stop: {started:?}"
    );
    if let Ok(text) = std::fs::read_to_string(&world.settings_pid)
        && let Ok(pid) = text.trim().parse::<u32>()
    {
        assert!(
            !pid_alive(pid),
            "the stopped Settings process {pid} survived"
        );
    }
    world.stop_watcher();
    drop(std::fs::remove_dir_all(&world.fixture.temp));
}

#[test]
fn a_term_to_the_runner_stops_the_children_and_restores_glance() {
    let _serial = serial();
    let world = World::new();
    world.start_watcher();
    world.prepare();
    std::fs::write(&world.settings_sleep, "3").expect("slow settings");
    let settings_pid = world.settings_pid.clone();
    std::thread::spawn(move || {
        wait_for_settings_pid(&settings_pid);
        // The real ProcessExecutor installs the handler; the run loop takes the pending signal.
        // SAFETY: the runner installed its signal handler; this only records SIGTERM for the
        // run loop and never terminates the test process.
        #[allow(unsafe_code)]
        unsafe {
            libc::kill(libc::getpid(), libc::SIGTERM);
        }
    });
    let (report, journal, user) = world.run(false);
    assert!(
        report.report.verdict.is_environment(),
        "{:#?}",
        report.report.verdict
    );
    assert_eq!(user.reopen_calls, 1);
    let started = started_ids(&journal);
    assert!(
        !started.contains(&"away.window-order".to_owned()),
        "{started:?}"
    );
    if let Ok(text) = std::fs::read_to_string(&world.settings_pid)
        && let Ok(pid) = text.trim().parse::<u32>()
    {
        assert!(
            !pid_alive(pid),
            "the interrupted Settings process {pid} survived"
        );
    }
    world.stop_watcher();
    drop(std::fs::remove_dir_all(&world.fixture.temp));
}

#[test]
fn an_unknown_settings_failure_stops_after_that_stage_and_restores_glance() {
    let _serial = serial();
    let world = World::new();
    world.start_watcher();
    world.prepare();
    std::fs::write(&world.settings_fail, "unknown").expect("settings fail");
    let (report, journal, user) = world.run(false);
    assert_eq!(report.report.exit_code, glance_gate::verdict::EXIT_PRODUCT);
    assert_eq!(user.reopen_calls, 1);
    let started = started_ids(&journal);
    assert!(
        started.contains(&"away.settings.check".to_owned()),
        "{started:?}"
    );
    assert!(
        !started.contains(&"away.window-order".to_owned()),
        "the run continued after an unknown Settings failure: {started:?}"
    );
    assert!(
        report
            .not_run
            .iter()
            .any(|stage| stage.contains("away.window-order")),
        "the final block names what did not run: {:?}",
        report.not_run
    );
    world.stop_watcher();
    drop(std::fs::remove_dir_all(&world.fixture.temp));
}

#[test]
fn the_two_known_settings_failures_are_printed_as_known_and_do_not_block() {
    let _serial = serial();
    let world = World::new();
    world.start_watcher();
    world.prepare();
    std::fs::write(&world.known_fail, "known").expect("known fail");
    let (report, journal, _user) = world.run(false);
    let started = started_ids(&journal);
    assert!(
        started.contains(&"away.final".to_owned()),
        "a known failure must not block the certification: {started:?}"
    );
    assert_eq!(report.report.exit_code, 0, "{:#?}", report.report.verdict);
    let block = glance_gate::away::render_final_block(&report);
    assert!(
        block.contains("known (v1.3.4, not blocking): fail=target5 pane=idle"),
        "{block}"
    );
    world.stop_watcher();
    drop(std::fs::remove_dir_all(&world.fixture.temp));
}
