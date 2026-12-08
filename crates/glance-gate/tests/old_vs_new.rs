//! Old-to-new coverage: run the real old away bundle with recording stubs and match every call
//! to the new hidden run, preparation or away plan, or to an explicit exception. A new old call
//! that nobody matched fails the test. The script-level tests cover the hidden gate and the two
//! final modes; this test is the away bundle and its wrapper calls.

#![cfg(unix)]

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use glance_gate::away::{AwayFacts, AwayRequest, AwaySettings, plan_away};
use glance_gate::catalog::hidden_gate;
use glance_gate::plan::{AwayApproval, HostOs};
use glance_gate::plan::{Host, Request, plan};
use glance_gate::stage::{AppRole, Tool};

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

#[derive(Clone, Debug)]
struct Call {
    program: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
}

fn normalize_program(program: &str, root: &Path, home: &Path) -> String {
    let relative = relative(program, root, home);
    let name = relative.rsplit('/').next().unwrap_or(&relative);
    if matches!(
        name,
        "cp" | "xcrun" | "real-input-gate" | "settings-level-order" | "quit-glance" | "focusprobe"
    ) {
        return name.to_owned();
    }
    if relative.contains('/') {
        relative
    } else {
        name.to_owned()
    }
}

fn normalize_arg(arg: &str, root: &Path, home: &Path) -> String {
    let relative = relative(arg, root, home);
    if let Some(rest) = relative
        .strip_prefix("out/")
        .or_else(|| relative.strip_prefix("prepared/"))
    {
        return format!("@run/{rest}");
    }
    for marker in ["/out/", "/prepared/"] {
        if let Some(index) = relative.find(marker) {
            return format!("@run/{}", &relative[index + marker.len()..]);
        }
    }
    if relative == "out"
        || relative == "prepared"
        || relative.ends_with("/out")
        || relative.ends_with("/prepared")
    {
        return "@run".to_owned();
    }
    relative
}

fn call_from_command(
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    root: &Path,
    home: &Path,
) -> Call {
    let mut program = normalize_program(program, root, home);
    let mut args = args.to_vec();
    if program == "python3"
        && let Some(index) = args.iter().position(|arg| arg.ends_with(".py"))
    {
        program = normalize_program(&args[index], root, home);
        args = args[index + 1..].to_vec();
    }
    Call {
        program,
        args,
        env: env.clone(),
    }
}

fn shared_env(host: &Host) -> Vec<(&'static str, String)> {
    vec![
        ("GLANCE_SETTINGS_ABOVE_DISCORD", "1".to_owned()),
        ("GLANCE_PEER_LEVEL", "4".to_owned()),
        ("GLANCE_PEER_ORIGIN", "40,40".to_owned()),
        ("GLANCE_REAL_INPUT_ABOVE_USER", "1".to_owned()),
        (
            "GLANCE_REAL_INPUT_DYLIB",
            host.root
                .join("tools/vsession/build/vpointer.dylib")
                .to_string_lossy()
                .into_owned(),
        ),
    ]
}

fn add_preflight_calls(
    calls: &mut Vec<Call>,
    plan: &glance_gate::plan::Plan,
    root: &Path,
    home: &Path,
) {
    for check in &plan.preflight {
        use glance_gate::preflight::PreflightSpec;
        let command = match &check.spec {
            PreflightSpec::Command { command }
            | PreflightSpec::CommandIfMissing { command, .. }
            | PreflightSpec::OptionalCommand { command } => command,
            _ => continue,
        };
        calls.push(call_from_command(
            &command.program,
            &command.args,
            &command.env,
            root,
            home,
        ));
    }
}

fn add_stage_calls(
    calls: &mut Vec<Call>,
    plan: &glance_gate::plan::Plan,
    root: &Path,
    home: &Path,
) {
    for planned in &plan.stages {
        let Some(command) = planned.stage.action.command() else {
            continue;
        };
        calls.push(call_from_command(
            &command.program,
            &command.args,
            &command.env,
            root,
            home,
        ));
    }
}

fn new_calls(host: &Host, away: &glance_gate::away::AwayPlan) -> Vec<Call> {
    let root = &host.root;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.clone());
    let mut calls = Vec::new();
    let hidden =
        plan(&hidden_gate(host), &Request::hidden("old-vs-new"), host).expect("hidden plan");
    add_preflight_calls(&mut calls, &hidden, root, &home);
    add_preflight_calls(&mut calls, &away.plan, root, &home);
    add_stage_calls(&mut calls, &hidden, root, &home);
    add_stage_calls(&mut calls, &away.plan, root, &home);

    let shared = shared_env(host);
    fn with_shared(
        calls: &mut Vec<Call>,
        shared: &[(&'static str, String)],
        program: &str,
        args: Vec<String>,
        root: &Path,
        home: &Path,
    ) {
        let env: BTreeMap<String, String> = shared
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect();
        calls.push(call_from_command(program, &args, &env, root, home));
    }
    let prepared = away.settings.prepared_dir.to_string_lossy().into_owned();
    for (source, binary) in [
        (
            root.join("scripts/real_input_gate.swift"),
            prepared.clone() + "/real-input-gate",
        ),
        (
            root.join("scripts/settings-level-order.swift"),
            prepared.clone() + "/settings-level-order",
        ),
        (
            root.join("scripts/quit-glance.swift"),
            prepared.clone() + "/quit-glance",
        ),
    ] {
        calls.push(Call {
            program: "xcrun".to_owned(),
            args: vec![
                "swiftc".to_owned(),
                "-O".to_owned(),
                source.to_string_lossy().into_owned(),
                "-o".to_owned(),
                binary,
            ],
            env: BTreeMap::new(),
        });
    }
    calls.push(Call {
        program: "cp".to_owned(),
        args: vec![
            prepared.clone() + "/real-input-gate",
            root.join("tools/vsession/build/real-input-gate")
                .to_string_lossy()
                .into_owned(),
        ],
        env: BTreeMap::new(),
    });
    for (name, bundle, production) in [
        ("Glance Dev", "com.heyimteee.glance.dev", false),
        ("Glance", "com.heyimteee.glance", true),
        ("GlanceProduction", "com.heyimteee.glance", true),
    ] {
        let mut env = BTreeMap::new();
        env.insert("GLANCE_APP_NAME".to_owned(), name.to_owned());
        env.insert("GLANCE_BUNDLE_ID".to_owned(), bundle.to_owned());
        calls.push(Call {
            program: "scripts/bundle-macos.sh".to_owned(),
            args: if production {
                vec!["--production".to_owned()]
            } else {
                Vec::new()
            },
            env,
        });
    }
    calls.push(Call {
        program: "scripts/vsession-app-identity.py".to_owned(),
        args: vec![
            "--dev-app".to_owned(),
            root.join("dist/Glance Dev.app")
                .to_string_lossy()
                .into_owned(),
            "--prod-app".to_owned(),
            root.join("dist/GlanceProduction.app")
                .to_string_lossy()
                .into_owned(),
            "--out".to_owned(),
            prepared.clone() + "/app-identity.json",
        ],
        env: BTreeMap::new(),
    });
    calls.push(Call {
        program: "tools/vsession/peer/build.sh".to_owned(),
        args: Vec::new(),
        env: BTreeMap::new(),
    });
    with_shared(
        &mut calls,
        &shared,
        &host.tool(Tool::Scenario),
        vec![
            "chain".to_owned(),
            "--app".to_owned(),
            host.app(AppRole::Fixed),
            "--activation-debug".to_owned(),
            "immediate".to_owned(),
            "--id".to_owned(),
            "prepare-hidden-chain".to_owned(),
        ],
        root,
        &home,
    );
    with_shared(
        &mut calls,
        &shared,
        "python3",
        vec![
            root.join("scripts/vsession-fidelity.py")
                .to_string_lossy()
                .into_owned(),
            "--hidden-only".to_owned(),
            "--out".to_owned(),
            prepared + "/fidelity-hidden.json",
        ],
        root,
        &home,
    );
    calls
}

fn required_env(program: &str) -> bool {
    let name = program.rsplit('/').next().unwrap_or(program);
    matches!(
        name,
        "gate-settings.sh"
            | "vsession-scenario"
            | "vsession-fidelity.py"
            | "vsession-fidelity.sh"
            | "vsession-visible-oracle.py"
            | "vsession-peer-tie.py"
            | "real-input-gate"
            | "vsession-calibration.py"
    )
}

fn matches(old: &Call, new: &Call, root: &Path, home: &Path) -> bool {
    let old_name = old.program.rsplit('/').next().unwrap_or(&old.program);
    let new_name = new.program.rsplit('/').next().unwrap_or(&new.program);
    let fidelity_pair =
        old_name.starts_with("vsession-fidelity") && new_name.starts_with("vsession-fidelity");
    if old.program != new.program && !fidelity_pair {
        return false;
    }
    // The quiet window is a setting; the same detector call with a different duration still
    // covers the same check.
    if old_name == "user-input-detect" && old.args.first().map(String::as_str) == Some("--seconds")
    {
        return new.args.first().map(String::as_str) == Some("--seconds");
    }
    // The chain's id is a label; the chain itself is the hidden reference.
    if old_name == "vsession-scenario" && old.args.first().map(String::as_str) == Some("chain") {
        return new.args.first().map(String::as_str) == Some("chain");
    }
    // The visible gate now receives --quiet-done instead of waiting --idle-floor s.
    if old_name == "gate-settings.sh"
        && old.args.iter().any(|arg| arg == "--user-approved-away")
        && !old.args.iter().any(|arg| arg == "--hidden")
    {
        return new.args.iter().any(|arg| arg == "--user-approved-away")
            && new.args.iter().any(|arg| arg == "--quiet-done");
    }
    let mut index = 0;
    for arg in &old.args {
        let normalized = normalize_arg(arg, root, home);
        let mut found = false;
        while index < new.args.len() {
            let candidate = normalize_arg(&new.args[index], root, home);
            if candidate == normalized {
                found = true;
                index += 1;
                break;
            }
            index += 1;
        }
        if !found {
            return false;
        }
    }
    if required_env(&old.program) {
        for (key, value) in &old.env {
            // The Settings gate runs with the shipped window levels. The old override kept the
            // panel at level 4 in every state, so its target4 always failed and was ignored.
            if old.program.ends_with("gate-settings.sh")
                && matches!(
                    key.as_str(),
                    "GLANCE_SETTINGS_ABOVE_DISCORD" | "GLANCE_PEER_LEVEL"
                )
            {
                assert!(
                    !new.env.contains_key(key) || new.program != old.program,
                    "{key}"
                );
                continue;
            }
            if matches!(
                key.as_str(),
                "GLANCE_SETTINGS_ABOVE_DISCORD"
                    | "GLANCE_PEER_LEVEL"
                    | "GLANCE_PEER_ORIGIN"
                    | "GLANCE_REAL_INPUT_ABOVE_USER"
                    | "GLANCE_REAL_INPUT_DYLIB"
            ) && new.env.get(key) != Some(value)
            {
                return false;
            }
        }
    }
    true
}

/// The old calls that have no new counterpart, with the reason. The list is part of the report
/// and is checked by the test: a new old call that is not here fails the coverage.
fn exception(call: &Call) -> Option<&'static str> {
    let name = call.program.rsplit('/').next().unwrap_or(&call.program);
    if name == "git" {
        return Some("REG-154: the old app is no longer cloned");
    }
    if name == "real-input-gate"
        && call
            .env
            .get("GLANCE_REAL_INPUT_APP")
            .is_some_and(|app| app.contains("E2EPre") || app.contains("Glance Dev"))
    {
        return Some("REG-154: the old-build rounds left the away run");
    }
    if name == "cp"
        && call
            .args
            .iter()
            .any(|arg| arg.contains("/tmp/opencode/glance-real-input-report.txt"))
    {
        return Some("the report path is --report-out now");
    }
    if name == "user-input-detect" && call.args.iter().any(|arg| arg == "--watch-out") {
        return Some("the guard's detector replaces the bundle's second detector");
    }
    if name == "vsessionctl" && call.args.first().map(String::as_str) == Some("stop") {
        return Some("session cleanup is after the plan");
    }
    if name == "shasum" || name == "PlistBuddy" || name == "-" {
        return Some("input hashing is the runner's typed input, not a shell call");
    }
    if name == "python3" && call.args.first().map(String::as_str) == Some("-") {
        return Some("the bundle's inline Python is a typed check or script now");
    }
    None
}

fn fixture_away(host: &Host) -> glance_gate::away::AwayPlan {
    let now = 1_766_000_000_000;
    plan_away(
        host,
        &AwayRequest {
            approval: AwayApproval::new_at("coffee break", now).expect("approval"),
            settings: AwaySettings {
                out_dir: host.root.join("out"),
                prepared_dir: host.root.join("prepared"),
                ..AwaySettings::default()
            },
            facts: AwayFacts {
                app_commit: "abc123".to_owned(),
                app_code_sha256: "fixedsha".to_owned(),
                app_bundle_id: "com.heyimteee.glance.dev".to_owned(),
                settings_open_mb: "28.0".to_owned(),
                settings_closed_mb: "24.4".to_owned(),
            },
            run_id: "old-vs-new".to_owned(),
            require_facts: true,
            now_ms: now,
        },
    )
    .expect("away plan")
}

#[test]
fn every_old_away_call_is_matched_or_explained() {
    let temp = temp_root();
    let root = temp.join("root");
    let home = temp.join("home");
    let out = temp.join("out");
    fs::create_dir_all(&out).expect("out");
    let fixed = fixture(&root, &home);
    let old_app = root
        .join("old/Glance Dev.app")
        .to_string_lossy()
        .into_owned();
    let record = temp.join("record.txt");
    let fixed_path = PathBuf::from(&fixed);
    let status = Command::new("/bin/bash")
        .arg(root.join("scripts/vsession-away-bundle.sh"))
        .args([
            "--user-approved-away",
            "coffee break",
            "--idle-floor",
            "180",
        ])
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
        .env("GLANCE_453E07B_APP", &old_app)
        .env("GLANCE_453E07B_BID", "com.heyimteee.glance.dev.e2epre")
        .env("GLANCE_453E07B_COMMIT", "453e07b")
        .env("GLANCE_AWAY_RUNS", "10")
        .env("GLANCE_AWAY_REG154_RUNS", "6")
        .env("GLANCE_AWAY_ALLOW_PRODUCTION_GLANCE", "1")
        .env("GLANCE_AWAY_OUT", &out)
        .env("GLANCE_GATE_RECORD", &record)
        .env_remove("GLANCE_AB_EVIDENCE")
        .output()
        .expect("run the old away bundle");
    assert!(
        status.status.success(),
        "old bundle failed: {}\n{}",
        String::from_utf8_lossy(&status.stdout),
        String::from_utf8_lossy(&status.stderr)
    );

    let recorded = parse_records(&record);
    let host = host_with(root.clone(), home.clone(), HostOs::Linux);
    let async_host = host;
    let away = fixture_away(&async_host);
    let new = new_calls(&async_host, &away);
    let mut unmatched = Vec::new();
    let mut exceptions = Vec::new();
    for call in recorded {
        let old = call_from_command(&call.program, &call.args, &call.env, &root, &home);
        if let Some(reason) = exception(&old) {
            exceptions.push((old.program.clone(), reason));
            continue;
        }
        if !new
            .iter()
            .any(|candidate| matches(&old, candidate, &root, &home))
        {
            unmatched.push(old.clone());
        }
    }
    assert!(
        unmatched.is_empty(),
        "old calls with no new counterpart: {unmatched:#?}\nexceptions: {exceptions:#?}"
    );
    let _removed = fs::remove_dir_all(&temp);
}
