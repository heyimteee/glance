//! Host facts are measured, never inherited. A stale `GLANCE_GATE_*` variable in the parent
//! shell must not change what `proved` and a run see.

use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_root() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!(
        "glance-gate-host-env-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).expect("root");
    std::fs::write(root.join("release.toml"), "open = 28.0\n").expect("ceilings");
    root
}

#[test]
fn a_glance_gate_host_variable_does_not_change_the_measured_host() {
    let root = temp_root();
    let app = root.join("Glance Dev.app");
    std::fs::create_dir_all(app.join("Contents/MacOS")).expect("app");
    std::fs::write(app.join("Contents/MacOS/Glance"), "app").expect("binary");
    let canaries = [
        ("VSESSION_CANARY027", "canary027"),
        ("VSESSION_PRE076", "pre076"),
        ("VSESSION_CANARY_ACT", "activation"),
    ];
    for (variable, name) in canaries {
        let path = root.join(name);
        std::fs::create_dir_all(path.join("Contents/MacOS")).expect("canary");
        std::fs::write(path.join("Contents/MacOS/Glance"), "canary").expect("canary binary");
        std::fs::write(path.join("Contents/Info.plist"), "plist").expect("plist");
        let _ = variable;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_glance-gate"))
        .args([
            "plan",
            "--mode",
            "hidden",
            "--app",
            &app.to_string_lossy(),
            "--root",
            &root.to_string_lossy(),
            "--run-id",
            "host-env",
            "--json",
        ])
        .env("VSESSION_CANARY027", root.join("canary027"))
        .env("VSESSION_PRE076", root.join("pre076"))
        .env("VSESSION_CANARY_ACT", root.join("activation"))
        .env("GLANCE_GATE_MACOS_BUILD", "99.0")
        .env("GLANCE_GATE_HARDWARE", "Evil,1")
        .env("GLANCE_GATE_DISPLAY", "evil-display")
        .output()
        .expect("plan");
    assert!(
        output.status.success(),
        "plan failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).expect("plan JSON");
    let host = &plan["host"];
    assert_ne!(host["macos_build"], "99.0");
    assert_ne!(host["hardware"], "Evil,1");
    assert_ne!(host["display"], "evil-display");
    drop(std::fs::remove_dir_all(root));
}
