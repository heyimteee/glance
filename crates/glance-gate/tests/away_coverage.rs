//! Mechanical away coverage test: run the real `scripts/vsession-away-bundle.sh` from a
//! temporary root whose tools are recording stubs, then compare every recorded invocation with
//! the typed away plan. The bundle keeps its own order; the plan's order is asserted separately.

#![cfg(unix)]

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use glance_gate::away::{AwayFacts, AwayRequest, AwaySettings, plan_away};
use glance_gate::environment;
use glance_gate::plan::{AwayApproval, HostOs};
use glance_gate::stage::Action;

use support::host_with;

const RECORDER: &str = r#"record="${GLANCE_GATE_RECORD:?}"
{
    printf 'CMD\t%s' "$0"
    for arg in "$@"; do printf '\t%s' "$arg"; done
    printf '\n'
    env | sort | while IFS='=' read -r key value; do
        case "$key" in
            VSESSION_*|GLANCE_*) printf 'ENV\t%s\t%s\n' "$key" "$value" ;;
        esac
    done
} >> "$record"
"#;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn temp_root() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "glance-gate-away-coverage-{}-{nanos}",
        std::process::id()
    ))
}

fn write_file(path: &Path, text: &str, executable: bool) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, text).expect("write file");
    if executable {
        let mut permissions = fs::metadata(path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).expect("chmod");
    }
}

fn shell_stub() -> String {
    format!("#!/bin/sh\n{RECORDER}\nexit 0\n")
}

fn python_stub(body: &str) -> String {
    let recorder = r#"
import os, sys
record = os.environ.get("GLANCE_GATE_RECORD")
if record:
    with open(record, "a") as handle:
        handle.write("CMD\tpython3" + "".join("\t" + arg for arg in sys.argv) + "\n")
        for key in sorted(os.environ):
            if key.startswith(("GLANCE_", "VSESSION_")):
                handle.write(f"ENV\t{key}\t{os.environ[key]}\n")
"#;
    format!("#!/usr/bin/env python3\n{recorder}\n{body}\n")
}

fn copy_script(source: &Path, plist_stub: &Path) -> String {
    let text = fs::read_to_string(source).expect("read real script");
    text.replace("/usr/libexec/PlistBuddy", &plist_stub.to_string_lossy())
}

#[derive(Clone, Debug)]
struct Recorded {
    program: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
}

fn parse_records(path: &Path) -> Vec<Recorded> {
    let text = fs::read_to_string(path).expect("read record file");
    let mut records: Vec<Recorded> = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("CMD\t") {
            let mut parts = rest.split('\t');
            records.push(Recorded {
                program: parts.next().unwrap_or_default().to_owned(),
                args: parts.map(str::to_owned).collect(),
                env: BTreeMap::new(),
            });
        } else if let Some(rest) = line.strip_prefix("ENV\t") {
            let Some((key, value)) = rest.split_once('\t') else {
                continue;
            };
            if let Some(record) = records.last_mut() {
                record.env.insert(key.to_owned(), value.to_owned());
            }
        }
    }
    records
}

fn relative(program: &str, root: &Path, home: &Path) -> String {
    for base in [root, home] {
        if let Ok(rest) = Path::new(program).strip_prefix(base) {
            return rest.to_string_lossy().into_owned();
        }
    }
    program.to_owned()
}

/// Every directory under `base`, excluding `base` itself.
fn directories(base: &Path) -> std::collections::BTreeSet<PathBuf> {
    let mut found = std::collections::BTreeSet::new();
    let mut pending = vec![base.to_path_buf()];
    while let Some(next) = pending.pop() {
        let Ok(entries) = fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.insert(path.clone());
                pending.push(path);
            }
        }
    }
    found
}

fn fixture(root: &Path, home: &Path) -> String {
    let plist = root.join("stubs/PlistBuddy");
    write_file(
        &plist,
        "#!/bin/sh\ncase \"$*\" in *CFBundleExecutable*) echo Glance ;; *CFBundleIdentifier*) echo com.heyimteee.glance.dev ;; *) echo 1 ;; esac\n",
        true,
    );
    let fixed = home.join("dev/glance-v13/t84/dist/Glance.app");
    fs::create_dir_all(fixed.join("Contents/MacOS")).expect("fixed app");
    fs::create_dir_all(fixed.join("Contents/Resources")).expect("fixed resources");
    write_file(&fixed.join("Contents/MacOS/Glance"), "fixed binary", false);
    write_file(
        &fixed.join("Contents/Resources/GlanceCommit"),
        "abc123\n",
        false,
    );
    let old = root.join("old/Glance Dev.app");
    fs::create_dir_all(old.join("Contents/MacOS")).expect("old app");
    write_file(&old.join("Contents/MacOS/Glance"), "old binary", false);

    let bin = root.join("bin");
    write_file(&bin.join("shasum"), "#!/bin/sh\necho 'fixedsha  -'\n", true);
    write_file(
        &bin.join("cp"),
        "#!/bin/sh\nprintf 'CMD\\t/bin/cp' >> \"$GLANCE_GATE_RECORD\"\nfor arg in \"$@\"; do printf '\\t%s' \"$arg\" >> \"$GLANCE_GATE_RECORD\"; done\nprintf '\\n' >> \"$GLANCE_GATE_RECORD\"\nenv | sort | while IFS='=' read -r key value; do case \"$key\" in VSESSION_*|GLANCE_*) printf 'ENV\\t%s\\t%s\\n' \"$key\" \"$value\" >> \"$GLANCE_GATE_RECORD\";; esac; done\nexec /bin/cp \"$@\"\n",
        true,
    );
    write_file(
        &bin.join("python3"),
        "#!/bin/sh\nif [ \"${1:-}\" = \"-\" ]; then printf 'CMD\\tpython3\\t-\\n' >> \"$GLANCE_GATE_RECORD\"; fi\nexec /usr/bin/python3 \"$@\"\n",
        true,
    );
    write_file(
        &bin.join("xcrun"),
        &format!(
            r#"#!/bin/sh
printf 'CMD\t/usr/bin/xcrun' >> "$GLANCE_GATE_RECORD"
for arg in "$@"; do printf '\t%s' "$arg" >> "$GLANCE_GATE_RECORD"; done
printf '\n' >> "$GLANCE_GATE_RECORD"
env | sort | while IFS='=' read -r key value; do case "$key" in VSESSION_*|GLANCE_*) printf 'ENV\t%s\t%s\n' "$key" "$value" >> "$GLANCE_GATE_RECORD";; esac; done
out=""
prev=""
for arg in "$@"; do
    if [ "$prev" = "-o" ]; then out="$arg"; fi
    prev="$arg"
done
mkdir -p "$(dirname "$out")"
cat > "$out" <<'GATE'
#!/bin/sh
{N}
runs="${{3:-0}}"
# scripts/real_input_gate.swift:1540 today prints runs=...key=...; renewal/integration:1581
# prints runs=...keeps=...takes=.... The bundle in this tree matches one form, so the stub
# prints both: today's first, the renewal form second. Both must parse.
printf 'REAL_SUMMARY runs=%s key=%s click=%s row2=%s row0=%s switch=%s popup=%s speed=%s preview=%s rekey=%s tab=%s esc=%s gear=%s menu=%s\n' "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs"
printf 'REAL_SUMMARY runs=%s keeps=%s takes=%s click=%s row2=%s row0=%s switch=%s popup=%s speed=%s preview=%s rekey=%s tab=%s esc=%s gear=%s menu=%s\n' "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs" "$runs"
printf 'REAL restored cursor=10.0,20.0 cursor_now=10.0,20.0 user_windows_unchanged=true user_ok=true\n'
printf 'front=com.test.front\n'
printf 'REAL_SUMMARY runs=%s key=%s click=%s switch=%s\n' "$runs" "$runs" "$runs" "$runs"
printf 'REAL_SUMMARY runs=%s keeps=%s takes=%s click=%s switch=%s\n' "$runs" "$runs" "$runs" "$runs" "$runs"
GATE
chmod +x "$out"
exit 0
"#,
            N = RECORDER
        ),
        true,
    );

    let detect = root.join("tools/vsession/user-input/build/user-input-detect");
    write_file(&detect, &shell_stub(), true);
    write_file(
        &root.join("tools/vsession/user-input/build.sh"),
        &shell_stub(),
        true,
    );
    write_file(
        &root.join("tools/vsession/build/vsessionctl"),
        &format!(
            "#!/bin/sh\n{RECORDER}\nif [ \"${{1:-}}\" = focus ]; then printf '{{\"front_pid\":7,\"front_bundle\":\"com.test.front\"}}\\n'; fi\nexit 0\n"
        ),
        true,
    );
    write_file(
        &root.join("tools/vsession/build/vsession-scenario"),
        &format!(
            "#!/bin/sh\n{RECORDER}\nif [ \"${{1:-}}\" = chain ]; then cat <<'JSON'\n\n{{\n  \"scenarios\": [{{\"checks\": [\n    {{\"id\": \"gear_opens_settings\", \"ok\": true}},\n    {{\"id\": \"menu_opens_settings\", \"ok\": true}},\n    {{\"id\": \"tab_moves_focus\", \"ok\": true}},\n    {{\"id\": \"esc_closes_settings\", \"ok\": true}},\n    {{\"id\": \"sidebar_hover_changes\", \"ok\": true}}\n  ]}}]\n}}\nJSON\nfi\nexit 0\n"
        ),
        true,
    );
    write_file(
        &root.join("tools/vsession/peer/build.sh"),
        &shell_stub(),
        true,
    );
    write_file(&home.join("dev/glance-v13/focusprobe"), &shell_stub(), true);
    let scripts = root.join("scripts");
    write_file(
        &scripts.join("vsession-visible-oracle.py"),
        &python_stub("print('ORACLE ok')"),
        false,
    );
    write_file(
        &scripts.join("vsession-peer-tie.py"),
        &python_stub("print('PEER_TIE ok')"),
        false,
    );
    write_file(
        &scripts.join("vsession-fidelity.sh"),
        &format!("#!/bin/sh\n{RECORDER}\nprintf 'TIMING first_frame_ms=10\\n'\nexit 0\n"),
        true,
    );
    write_file(
        &scripts.join("gate-settings.sh"),
        &format!(
            r#"#!/bin/sh
{RECORDER}
hidden=0
for arg in "$@"; do if [ "$arg" = "--hidden" ]; then hidden=1; fi; done
out="${{GLANCE_GATE_OUT:-/tmp/glance-gate-settings.log}}"
mkdir -p "$(dirname "$out")"
printf 'GATE PASS\nGATE done\nGATE memory_open_mb=10\nGATE close10_mb=9\n' > "$out"
if [ "$hidden" = 1 ]; then
    mkdir -p "${{GLANCE_GATE_ARTIFACTS:?}}"
    printf '{{"passed":true,"structural":[],"failures":[],"load_flagged":false}}\n' > "$GLANCE_GATE_ARTIFACTS/summary.json"
    printf 'GATE_LOAD_SUMMARY samples=10 busy_samples=0\n' > "$GLANCE_GATE_ARTIFACTS/load.log"
fi
exit 0
"#
        ),
        true,
    );
    write_file(
        &scripts.join("vsession-settings-compare.py"),
        &python_stub(
            r#"out = None
for index, arg in enumerate(sys.argv):
    if arg == "--out":
        out = sys.argv[index + 1]
open(out, "w").write('{"passed": true, "load_flagged": false, "failures": [], "rows": [], "memory": {"tier": "deferred-to-visible", "certified": false}}')
print("COMPARE PASS")"#,
        ),
        false,
    );
    write_file(
        &scripts.join("vsession-calibration.py"),
        &python_stub("print('calibration written')"),
        false,
    );

    let away_text = copy_script(&repo_root().join("scripts/vsession-away-bundle.sh"), &plist);
    write_file(&scripts.join("vsession-away-bundle.sh"), &away_text, true);
    fs::copy(
        repo_root().join("scripts/evidence-archive.sh"),
        scripts.join("evidence-archive.sh"),
    )
    .expect("copy evidence archive");
    fixed.to_string_lossy().into_owned()
}

#[test]
fn the_typed_away_plan_covers_every_invocation_in_the_real_bundle() {
    let temp = temp_root();
    let root = temp.join("root");
    let home = temp.join("home");
    let out = temp.join("out");
    fs::create_dir_all(&out).expect("out");
    let fixed = fixture(&root, &home);
    let old = root
        .join("old/Glance Dev.app")
        .to_string_lossy()
        .into_owned();
    let record = temp.join("record.txt");
    let fixed_path = PathBuf::from(&fixed);

    let status = Command::new("/bin/bash")
        .arg(root.join("scripts/vsession-away-bundle.sh"))
        .arg("--user-approved-away")
        .arg("coffee break")
        .arg("--idle-floor")
        .arg("180")
        .current_dir(&root)
        .env("HOME", &home)
        .env(
            "PATH",
            format!(
                "{}:{}",
                root.join("bin").display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .env("VSESSION_FIXED", &fixed_path)
        .env("GLANCE_453E07B_APP", &old)
        .env("GLANCE_453E07B_BID", "com.heyimteee.glance.dev.e2epre")
        .env("GLANCE_453E07B_COMMIT", "453e07b")
        .env("GLANCE_AWAY_RUNS", "10")
        .env("GLANCE_AWAY_REG154_RUNS", "6")
        .env("GLANCE_AWAY_ALLOW_PRODUCTION_GLANCE", "1")
        .env("GLANCE_AWAY_OUT", &out)
        .env("GLANCE_GATE_RECORD", &record)
        .env_remove("GLANCE_AB_EVIDENCE")
        .output()
        .expect("run the real away bundle");
    assert!(
        status.status.success(),
        "away bundle failed: {}\n{}",
        String::from_utf8_lossy(&status.stdout),
        String::from_utf8_lossy(&status.stderr)
    );

    let host = host_with(root.clone(), home.clone(), HostOs::Linux);
    let settings = AwaySettings {
        quiet_seconds: 180,
        out_dir: out.clone(),
        ..AwaySettings::default()
    };
    let facts = AwayFacts {
        app_commit: "abc123".to_owned(),
        app_code_sha256: "fixedsha".to_owned(),
        app_bundle_id: "com.heyimteee.glance.dev".to_owned(),
        old_app: Some(PathBuf::from(&old)),
        old_app_bundle_id: "com.heyimteee.glance.dev.e2epre".to_owned(),
        old_app_code_sha256: Some("fixedsha".to_owned()),
        settings_open_mb: "28.0".to_owned(),
        settings_closed_mb: "24.4".to_owned(),
    };
    let away = plan_away(
        &host,
        &AwayRequest {
            approval: AwayApproval::new_at("coffee break", 1_766_000_000_000).expect("approval"),
            settings,
            facts,
            run_id: "coverage".to_owned(),
            require_facts: true,
            now_ms: 1_766_000_000_000,
        },
    )
    .expect("away plan");

    let mut recorded: Vec<Recorded> = parse_records(&record)
        .into_iter()
        .filter(|record| {
            let program = relative(&record.program, &root, &home);
            !program.contains("stubs/PlistBuddy")
                && !program.contains("bin/shasum")
                && !program.contains("bin/python3")
                && !(program == "python3" && record.args == vec!["-".to_owned()])
        })
        .collect();

    // The bundle's trap stops the virtual session and its second detector is deliberately a
    // deferred item; both are asserted here rather than counted as plan stages.
    let stops: Vec<Recorded> = recorded
        .iter()
        .filter(|record| {
            relative(&record.program, &root, &home).ends_with("vsessionctl")
                && record.args.first().map(String::as_str) == Some("stop")
        })
        .cloned()
        .collect();
    assert_eq!(stops.len(), 1, "the bundle stops its session on exit");
    recorded.retain(|record| {
        !(relative(&record.program, &root, &home).ends_with("vsessionctl")
            && record.args.first().map(String::as_str) == Some("stop"))
    });

    let watches: Vec<Recorded> = recorded
        .iter()
        .filter(|record| {
            relative(&record.program, &root, &home).ends_with("user-input-detect")
                && record.args.first().map(String::as_str) == Some("--watch-out")
        })
        .cloned()
        .collect();
    assert_eq!(watches.len(), 1, "the bundle starts its second detector");
    // The second detector is not a stage: SystemGuard's live detector sees a gap before the
    // next stage and the final visible sample covers the end of the run.
    recorded.retain(|record| {
        !(relative(&record.program, &root, &home).ends_with("user-input-detect")
            && record.args.first().map(String::as_str) == Some("--watch-out"))
    });

    // The report copy is not part of the record write; the install copy is.
    recorded.retain(|record| {
        let program = relative(&record.program, &root, &home);
        !(program == "bin/cp"
            || record.program == "/bin/cp"
                && !record
                    .args
                    .get(1)
                    .is_some_and(|arg| arg.contains("tools/vsession/build")))
    });

    let ignored_env = [
        "GLANCE_GATE_RECORD",
        "GLANCE_AWAY_OUT",
        "GLANCE_453E07B_APP",
        "GLANCE_453E07B_BID",
        "GLANCE_453E07B_COMMIT",
        "GLANCE_AWAY_RUNS",
        "GLANCE_AWAY_REG154_RUNS",
        "GLANCE_AWAY_ALLOW_PRODUCTION_GLANCE",
        "GLANCE_WRAPPER_QUIET",
    ];
    let base_env: BTreeMap<String, String> = BTreeMap::from([
        (
            "GLANCE_USER_APPROVED_AWAY".to_owned(),
            "coffee break".to_owned(),
        ),
        ("GLANCE_SETTINGS_ABOVE_DISCORD".to_owned(), "1".to_owned()),
        ("GLANCE_PEER_LEVEL".to_owned(), "4".to_owned()),
        ("GLANCE_PEER_ORIGIN".to_owned(), "40,40".to_owned()),
        ("GLANCE_REAL_INPUT_ABOVE_USER".to_owned(), "1".to_owned()),
        (
            "GLANCE_REAL_INPUT_DYLIB".to_owned(),
            root.join("tools/vsession/build/vpointer.dylib")
                .to_string_lossy()
                .into_owned(),
        ),
    ]);

    let mut expected: Vec<(String, Vec<String>, BTreeMap<String, String>)> = away
        .plan
        .stages
        .iter()
        .filter_map(|planned| {
            let Action::Command { command } = &planned.stage.action else {
                return None;
            };
            let mut env = base_env.clone();
            env.extend(command.env.clone());
            let effective = environment::stage_environment(
                &std::env::vars().collect::<BTreeMap<_, _>>(),
                &command.env,
            );
            assert_eq!(
                effective.values.get("PATH"),
                std::env::var("PATH").ok().as_ref(),
                "the controlled environment keeps PATH"
            );
            let effective_glance: BTreeMap<String, String> = effective
                .values
                .iter()
                .filter(|(key, _)| key.starts_with("GLANCE_") || key.starts_with("VSESSION_"))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            Some((
                relative(&command.program, &root, &home),
                command.args.clone(),
                effective_glance,
            ))
        })
        .collect();
    let command_stages = expected.len();
    let check_stages = away
        .plan
        .stages
        .iter()
        .filter(|planned| matches!(planned.stage.action, Action::Check { .. }))
        .count();
    assert!(check_stages >= 6, "the bundle's inline checks are typed");

    let mut unmatched_tail = Vec::new();
    for record in recorded {
        let program = relative(&record.program, &root, &home);
        let position = expected.iter().position(|(expected_program, args, env)| {
            *expected_program == program
                && *args == record.args
                && env.iter().all(|(key, value)| {
                    record.env.get(key).map(String::as_str) == Some(value.as_str())
                })
        });
        match position {
            Some(index) => {
                let (_, _, expected_env) = expected.remove(index);
                let unexpected: Vec<&String> = record
                    .env
                    .keys()
                    .filter(|key| {
                        !ignored_env.contains(&key.as_str()) && !expected_env.contains_key(*key)
                    })
                    .collect();
                assert!(
                    unexpected.is_empty(),
                    "{program} {:?} has unexpected env keys {unexpected:?}",
                    record.args
                );
            }
            None => unmatched_tail.push((program, record.args, record.env)),
        }
    }
    assert!(
        unmatched_tail.is_empty(),
        "the real bundle makes invocations the typed plan does not: {unmatched_tail:?}; \
         typed plan still expects: {expected:?}"
    );
    assert!(
        expected.is_empty(),
        "the typed plan has invocations the real bundle does not make: {expected:?}"
    );
    assert_eq!(
        command_stages + check_stages,
        away.plan.stages.len(),
        "every stage is either a typed invocation or a typed check"
    );

    let ids: Vec<&str> = away
        .plan
        .stages
        .iter()
        .map(|planned| planned.stage.id.as_str())
        .collect();
    assert_eq!(ids[0], "away.quiet");
    assert_eq!(ids[1], "away.settings.visible");

    // Every directory the real bundle creates must be declared by the plan (the bundle's own
    // mkdir -p lines). The bug: {out}/settings-hidden was created by the bundle but not by the
    // plan, so the real hidden Settings gate could not write its log after a resume.
    let actual_dirs: std::collections::BTreeSet<PathBuf> = directories(&out)
        .into_iter()
        .filter_map(|path| path.strip_prefix(&out).ok().map(Path::to_path_buf))
        .collect();
    let expected_dirs: std::collections::BTreeSet<PathBuf> = away
        .plan
        .artifact_dirs
        .iter()
        .map(PathBuf::from)
        .filter_map(|path| path.strip_prefix(&out).ok().map(Path::to_path_buf))
        .collect();
    assert_eq!(
        actual_dirs, expected_dirs,
        "the real bundle and the plan must create the same directories"
    );
    assert!(out.join("settings-hidden").is_dir());
    let tools_build = PathBuf::from(&away.plan.host.root).join("tools/vsession/build");
    assert!(
        away.plan
            .artifact_dirs
            .iter()
            .any(|dir| Path::new(dir) == tools_build),
        "the real bundle creates tools/vsession/build (line 140); the plan must too"
    );
    assert!(
        tools_build.is_dir(),
        "the real bundle created {tools_build:?}"
    );

    // And the files the hidden Settings gate writes into that directory are exactly the plan's
    // declared evidence there.
    let actual_files: std::collections::BTreeSet<String> =
        fs::read_dir(out.join("settings-hidden"))
            .expect("settings-hidden exists")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
    let planned_files: std::collections::BTreeSet<String> = away
        .plan
        .stages
        .iter()
        .flat_map(|planned| planned.stage.evidence.iter())
        .filter_map(|path| {
            Path::new(path)
                .strip_prefix(out.join("settings-hidden"))
                .ok()
                .map(|rest| rest.to_string_lossy().into_owned())
        })
        .collect();
    assert_eq!(
        actual_files, planned_files,
        "the hidden Settings files the real bundle writes and the plan's evidence must agree"
    );
    let _removed = fs::remove_dir_all(&temp);
}
