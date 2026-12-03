//! Cold first Settings open through the real status-item menu.
//!
//! Requires a built `dist/Glance.app` (or `GLANCE_APP_BIN`). The child opens Settings by selecting
//! the actual "Settings…" menu item while menu tracking is active, then clicks a sidebar row and
//! a control with synthesized events. Set `GLANCE_COLD_ACTIVE=1` to exercise the active-app path.

// REG-065, REG-069, REG-077, REG-142: see docs/regressions.md
// REG-142: the #84 native redesign dropped the NSButton `mouseDown:` forwarding that the
// v1.3.0 cold-open fix added, so the first click on Auto-Switch Display was dead. This test's
// control probe is the regression: it must toggle through the real window event path.
#[cfg(target_os = "macos")]
fn main() {
    use std::path::PathBuf;
    use std::process::Command;

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .to_path_buf();
    let app = std::env::var_os("GLANCE_APP_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("dist/Glance.app/Contents/MacOS/Glance"));
    if !app.is_file() {
        eprintln!(
            "cold_open_live: {} missing; build dist/Glance.app first",
            app.display()
        );
        return;
    }
    let home = std::env::temp_dir().join(format!("glance-cold-live-{}", std::process::id()));
    let data_root = home.join("data");
    drop(std::fs::create_dir_all(&data_root));
    assert!(
        !glance_core::data_root::is_production_data_dir(&data_root),
        "cold-open data root must not be the production directory: {}",
        data_root.display()
    );
    let mut command = Command::new(&app);
    command
        .arg("--glance-harness=cold-open")
        .env("HOME", &home)
        .env(glance_core::data_root::DATA_DIR_ENV, &data_root)
        .env("MallocSpaceEfficient", "1")
        .env("GLANCE_BACKGROUND", "1");
    if std::env::var_os("GLANCE_COLD_ACTIVE").is_some() {
        command
            .env("GLANCE_COLD_ACTIVE", "1")
            .env_remove("GLANCE_BACKGROUND");
    }
    let output = command.output().expect("spawn cold-open harness");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    eprintln!("{stdout}{stderr}");
    assert!(
        output.status.success(),
        "cold first open failed: status={:?}\n{stdout}\n{stderr}",
        output.status
    );
    assert!(
        stdout.contains("COLD_OPEN_PASS true"),
        "cold first open did not prove tab/control effects:\n{stdout}"
    );
    assert!(
        stdout.contains("COLD_OPEN_PHASE Ok(Some(\"Warm Dormant\"))"),
        "the Settings phase label did not follow the real notch after Preview collapsed:\n{stdout}"
    );
    drop(std::fs::remove_dir_all(home));
}

#[cfg(not(target_os = "macos"))]
fn main() {}
