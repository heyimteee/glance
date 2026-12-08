//! Mechanical Gate-coverage test: run the real shell Gate from a temporary root whose tools are
//! recording stubs, then compare the recorded argv/env with the typed catalog. This executes the
//! scripts; it does not grep their source.

#![cfg(unix)]

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use glance_gate::catalog::hidden_gate;
use glance_gate::plan::{HostOs, Request, plan};
use glance_gate::stage::StageGroup;

use support::host_with;

const RECORD_STUB: &str = r#"#!/bin/sh
record="${GLANCE_GATE_RECORD:?}"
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
name=$(basename "$0")
if [ "$name" = "vsession-scenario" ]; then
    printf '{\n  "ok": true,\n  "scenario": "stub",\n  "pass": 1,\n  "fail": 0,\n  "checks": [{"id": "stub", "ok": true, "detail": {}}]\n}\n'
fi
if [ "$name" = "vsessionctl" ]; then
    if [ "${1:-}" = "focus" ]; then
        printf '{"front_pid":1,"front_bundle":"com.test.front","front":"Test"}\n'
    fi
fi
exit 0
"#;

#[derive(Clone, Debug)]
struct Recorded {
    program: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn temp_root() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "glance-gate-coverage-{}-{nanos}",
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

fn copy_script(source: &Path, plist_stub: &Path) -> String {
    let text = fs::read_to_string(source).expect("read real script");
    text.replace("/usr/libexec/PlistBuddy", &plist_stub.to_string_lossy())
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
            if key == "GLANCE_GATE_RECORD" {
                continue;
            }
            let Some(record) = records.last_mut() else {
                continue;
            };
            record.env.insert(key.to_owned(), value.to_owned());
        }
    }
    records
}

fn relative(program: &str, root: &Path) -> String {
    program
        .strip_prefix(&root.to_string_lossy().into_owned())
        .unwrap_or(program)
        .trim_start_matches('/')
        .to_owned()
}

fn setup(temp: &Path) -> (PathBuf, PathBuf) {
    let repo = repo_root();
    let home = temp.join("home");
    let root = temp.join("root");
    let apps = home.join("dev/glance-v13");
    for app in [
        "t84/dist/Glance.app",
        "canary027/dist/GlanceCanary027.app",
        "e2e-pre076/dist/GlanceE2EPre076.app",
        "t85-canary-activation/GlanceActivationCanary.app",
    ] {
        fs::create_dir_all(apps.join(app).join("Contents")).expect("app dir");
        fs::write(apps.join(app).join("Contents/Info.plist"), "").expect("plist");
    }
    fs::create_dir_all(root.join("dist/Glance.app/Contents")).expect("release app");
    fs::write(root.join("dist/Glance.app/Contents/Info.plist"), "").expect("release plist");
    let identity = serde_json::json!({
        "canary027": {"bundle_id": "com.heyimteee.glance.dev.canary027", "sha256": "0"},
        "e2e_pre076": {"bundle_id": "com.heyimteee.glance.dev.e2epre076", "sha256": "0"},
        "activation": {"bundle_id": "com.heyimteee.glance.dev.actcanary", "sha256": "0"},
    });
    write_file(
        &root.join("tools/vsession/canaries/identity.json"),
        &serde_json::to_string_pretty(&identity).expect("identity"),
        false,
    );

    let plist = root.join("stubs/PlistBuddy");
    write_file(
        &plist,
        "#!/bin/sh\nprintf 'com.heyimteee.glance.dev\\n'\n",
        true,
    );
    for stub in [
        "tools/vsession/build/vsession-scenario",
        "tools/vsession/build/vsessionctl",
        "tools/vsession/dylib/build.sh",
        "tools/vsession/ctl/build.sh",
        "tools/vsession/scenario/build.sh",
        "scripts/vsession-hidden-consistency.sh",
        "scripts/vsession-settings-seam.sh",
        "scripts/vsession-settings-clipping-repro.sh",
        "scripts/settings-interaction-matrix.sh",
        "scripts/vsession-canary-identity.sh",
    ] {
        write_file(&root.join(stub), RECORD_STUB, true);
    }
    fs::create_dir_all(root.join("tools/vsession/scenario/Sources")).expect("scenario sources");
    fs::copy(
        repo.join("tools/vsession/scenario/Sources/Scenarios.swift"),
        root.join("tools/vsession/scenario/Sources/Scenarios.swift"),
    )
    .expect("copy scenarios");

    let gate_source = std::env::var_os("GLANCE_GATE_COVERAGE_GATE_SCRIPT")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.join("scripts/vsession-mac-gate.sh"));
    let gate_text = copy_script(&gate_source, &plist);
    write_file(&root.join("scripts/vsession-mac-gate.sh"), &gate_text, true);

    let soak_source = std::env::var_os("GLANCE_GATE_COVERAGE_SOAK_SCRIPT")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.join("scripts/vsession-soak.sh"));
    let soak_text = copy_script(&soak_source, &plist);
    write_file(&root.join("scripts/vsession-soak.sh"), &soak_text, true);
    fs::copy(
        repo.join("scripts/evidence-archive.sh"),
        root.join("scripts/evidence-archive.sh"),
    )
    .expect("copy evidence archive");
    (root, home)
}

fn base_env(
    fixed: &str,
    canary027: &str,
    pre076: &str,
    activation: &str,
) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("VSESSION_FIXED".to_owned(), fixed.to_owned()),
        ("VSESSION_CANARY027".to_owned(), canary027.to_owned()),
        ("VSESSION_PRE076".to_owned(), pre076.to_owned()),
        ("VSESSION_CANARY_ACT".to_owned(), activation.to_owned()),
    ])
}

fn command_env(expect: &BTreeMap<String, String>, recorded: &Recorded) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    for key in expect.keys() {
        values.insert(
            key.clone(),
            recorded.env.get(key).cloned().unwrap_or_default(),
        );
    }
    values
}

#[test]
fn the_catalog_matches_the_real_hidden_gate_and_soak_scripts() {
    let temp = temp_root();
    let (root, home) = setup(&temp);
    let fixed = home.join("dev/glance-v13/t84/dist/Glance.app");
    let canary027 = home.join("dev/glance-v13/canary027/dist/GlanceCanary027.app");
    let pre076 = home.join("dev/glance-v13/e2e-pre076/dist/GlanceE2EPre076.app");
    let activation = home.join("dev/glance-v13/t85-canary-activation/GlanceActivationCanary.app");
    let base = base_env(
        &fixed.to_string_lossy(),
        &canary027.to_string_lossy(),
        &pre076.to_string_lossy(),
        &activation.to_string_lossy(),
    );
    let host = host_with(root.clone(), home.clone(), HostOs::Linux);
    let plan = plan(&hidden_gate(&host), &Request::hidden("coverage"), &host).expect("hidden plan");

    let gate_record = temp.join("gate.record");
    // Run the real scripts with a closed environment, the way the runner starts a stage: the
    // result must not depend on the developer's shell. `GLANCE_GATE_RECORD` is declared here
    // because this harness needs it; the gate itself never receives it.
    let gate_env = BTreeMap::from([
        ("HOME".to_owned(), home.to_string_lossy().into_owned()),
        ("PATH".to_owned(), std::env::var("PATH").unwrap_or_default()),
        (
            "VSESSION_FIXED".to_owned(),
            fixed.to_string_lossy().into_owned(),
        ),
        (
            "VSESSION_CANARY027".to_owned(),
            canary027.to_string_lossy().into_owned(),
        ),
        (
            "VSESSION_PRE076".to_owned(),
            pre076.to_string_lossy().into_owned(),
        ),
        (
            "VSESSION_CANARY_ACT".to_owned(),
            activation.to_string_lossy().into_owned(),
        ),
        (
            "GLANCE_GATE_RECORD".to_owned(),
            gate_record.to_string_lossy().into_owned(),
        ),
        (
            "VSESSION_CTL".to_owned(),
            root.join("tools/vsession/build/vsessionctl")
                .to_string_lossy()
                .into_owned(),
        ),
        (
            "VSESSION_DYLIB".to_owned(),
            root.join("tools/vsession/build/vpointer.dylib")
                .to_string_lossy()
                .into_owned(),
        ),
        (
            "VSESSION_SCENARIO".to_owned(),
            root.join("tools/vsession/build/vsession-scenario")
                .to_string_lossy()
                .into_owned(),
        ),
    ]);
    let status = Command::new("/bin/sh")
        .arg(root.join("scripts/vsession-mac-gate.sh"))
        .current_dir(&root)
        .env_clear()
        .envs(&gate_env)
        .output()
        .expect("run the real hidden Gate");
    assert!(
        status.status.success(),
        "hidden Gate failed: {}{}",
        String::from_utf8_lossy(&status.stdout),
        String::from_utf8_lossy(&status.stderr)
    );

    let recorded: Vec<Recorded> = parse_records(&gate_record)
        .into_iter()
        .filter(|record| {
            let program = relative(&record.program, &root);
            program == "tools/vsession/build/vsession-scenario"
                || program == "scripts/vsession-hidden-consistency.sh"
                || program == "scripts/vsession-settings-seam.sh"
                || program == "scripts/vsession-settings-clipping-repro.sh"
                || program == "scripts/settings-interaction-matrix.sh"
        })
        .collect();
    let expected: Vec<_> = plan
        .stages
        .iter()
        .filter(|planned| planned.stage.group == StageGroup::HiddenGate)
        .collect();
    assert_eq!(
        recorded.len(),
        expected.len(),
        "the real script and the catalog have different stage counts"
    );

    for stage in expected {
        let Some(command) = stage.stage.action.command() else {
            continue;
        };
        let program = relative(&command.program, &root);
        let index = recorded
            .iter()
            .position(|record| {
                relative(&record.program, &root) == program && record.args == command.args
            })
            .unwrap_or_else(|| {
                panic!(
                    "catalog stage {} has no matching real invocation: {} {:?}",
                    stage.stage.id, program, command.args
                )
            });
        let record = &recorded[index];
        let mut expected_env = base.clone();
        expected_env.extend(command.env.clone());
        let actual_env = command_env(&expected_env, record);
        assert_eq!(
            actual_env, expected_env,
            "catalog stage {} has different env from the real invocation",
            stage.stage.id
        );
        let unexpected: Vec<&String> = record
            .env
            .keys()
            .filter(|key| !expected_env.contains_key(*key))
            .collect();
        assert!(
            unexpected.is_empty(),
            "catalog stage {} misses real env keys {unexpected:?}",
            stage.stage.id
        );
    }

    // Soak: the real script owns the 10-run loop. Compare its chain invocations and app/args.
    let soak_record = temp.join("soak.record");
    let soak_out = temp.join("soak-out");
    let mut soak_env = gate_env.clone();
    soak_env.insert(
        "VSESSION_CTL".to_owned(),
        root.join("tools/vsession/build/vsessionctl")
            .to_string_lossy()
            .into_owned(),
    );
    soak_env.insert(
        "VSESSION_SCENARIO".to_owned(),
        root.join("tools/vsession/build/vsession-scenario")
            .to_string_lossy()
            .into_owned(),
    );
    soak_env.insert("VSESSION_SOAK_MODE".to_owned(), "chained".to_owned());
    soak_env.insert(
        "VSESSION_SOAK_OUT".to_owned(),
        soak_out.to_string_lossy().into_owned(),
    );
    soak_env.insert(
        "GLANCE_GATE_RECORD".to_owned(),
        soak_record.to_string_lossy().into_owned(),
    );
    let soak_status = Command::new("/bin/sh")
        .arg(root.join("scripts/vsession-soak.sh"))
        .arg("10")
        .current_dir(&root)
        .env_clear()
        .envs(&soak_env)
        .output()
        .expect("run the real soak");
    assert!(
        soak_status.status.success(),
        "soak failed: {}{}",
        String::from_utf8_lossy(&soak_status.stdout),
        String::from_utf8_lossy(&soak_status.stderr)
    );
    let chain: Vec<Recorded> = parse_records(&soak_record)
        .into_iter()
        .filter(|record| {
            relative(&record.program, &root) == "tools/vsession/build/vsession-scenario"
                && record.args.first().map(String::as_str) == Some("chain")
        })
        .collect();
    let soak_stage = plan.stage("soak.chained-10").expect("soak stage");
    assert_eq!(chain.len(), soak_stage.stage.repeats as usize);
    for (index, record) in chain.iter().enumerate() {
        assert_eq!(
            record.args,
            vec![
                "chain".to_owned(),
                "--app".to_owned(),
                fixed.to_string_lossy().into_owned(),
                "--activation-debug".to_owned(),
                "immediate".to_owned(),
                "--id".to_owned(),
                format!("soak-{}-chain", index + 1),
            ]
        );
    }
    let _removed = fs::remove_dir_all(&temp);
}
