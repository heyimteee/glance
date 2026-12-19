#![forbid(unsafe_code)]

//! Dev-only harness binary linking the shipped `glance-app` library (ADR 0009/0010).
//!
//! The shipped `glance-app` binary contains no scene fixtures, headless drivers, soak, probes
//! or live-e2e code. This crate owns them and passes the product library a `HostHooks`
//! implementation through `glance_app::run_with`. On non-macOS hosts only the pure CLI/scene
//! surface is compiled and tested.

use glance_harness::shadow;

mod clock_scenarios;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod scenes;
mod ui_proto;

#[cfg(target_os = "macos")]
mod headless;
#[cfg(target_os = "macos")]
mod live_e2e;
#[cfg(target_os = "macos")]
mod probes;

/// Parsed command-line shape shared by the macOS host and the portable CLI tests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Invocation {
    pub harness: Option<String>,
    pub scene: Option<String>,
    pub snap: Option<String>,
    pub tree: Option<String>,
    pub clock_scenario: Option<String>,
    pub shadow_check: bool,
    pub list_scenes: bool,
    pub list_clock_scenarios: bool,
    pub help: bool,
}

pub(crate) fn parse_invocation(args: &[String]) -> Invocation {
    let mut invocation = Invocation::default();
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        if let Some(name) = arg.strip_prefix("--glance-harness=") {
            if !name.is_empty() {
                invocation.harness = Some(name.to_owned());
            }
        } else {
            match arg.as_str() {
                "--scene" => invocation.scene = iter.next().cloned(),
                "--snap" => invocation.snap = iter.next().cloned(),
                "--tree" => invocation.tree = iter.next().cloned(),
                "--clock-scenario" => invocation.clock_scenario = iter.next().cloned(),
                "--shadow-check" => invocation.shadow_check = true,
                "--list-scenes" => invocation.list_scenes = true,
                "--list-clock-scenarios" => invocation.list_clock_scenarios = true,
                "--help" | "-h" => invocation.help = true,
                _ => {}
            }
        }
    }
    invocation
}

fn usage() -> &'static str {
    "usage: glance-harness [--glance-harness=<mode>] [rune tooling flags]\n\
     \n\
     Harness modes (macOS): release-gate, soak, gate-settings, settings-qa, settings-soak,\n\
     cold-open, close-memory, shell-probe, focus-ab, real-input, pacing, compact-live,\n\
     compact-time, media-time, dormant, wake-autopilot, live-e2e, harness\n\
     Portable harness modes: clock-scenarios (--clock-scenario <name>, --list-clock-scenarios),\n\
     ui-foundation-proto (declarative Settings pages + action/live-binding measurement),\n\
     notch-layer-proto (native Notch host + layer/recording lifecycle + live-binding measurement),\n\
     shadow-check (--shadow-check or --glance-harness=shadow-check; STAGE_SHADOW=1 contract)\n\
     Headless scenes: --scene <name> --snap <png> --tree <json> (--list-scenes)\n"
}

/// Portable UI foundation prototype measurement mode (#131/#132).
fn ui_proto_command(invocation: &Invocation) -> Option<i32> {
    if invocation.harness.as_deref() != Some("ui-foundation-proto") {
        return None;
    }
    match ui_proto::run_ui_foundation_proto("auto") {
        Ok(report) => {
            let json = match serde_json::to_string(&report) {
                Ok(json) => json,
                Err(error) => {
                    println!(
                        "{}",
                        serde_json::json!({"ok": false, "error": error.to_string()})
                    );
                    return Some(1);
                }
            };
            println!("{json}");
            Some(if report.ok { 0 } else { 1 })
        }
        Err(error) => {
            println!("{}", serde_json::json!({"ok": false, "error": error}));
            Some(1)
        }
    }
}

/// Portable native Notch layer prototype measurement mode (#131).
fn notch_layer_proto_command(invocation: &Invocation) -> Option<i32> {
    if invocation.harness.as_deref() != Some("notch-layer-proto") {
        return None;
    }
    match ui_proto::run_notch_layer_proto("auto") {
        Ok(report) => {
            let json = match serde_json::to_string(&report) {
                Ok(json) => json,
                Err(error) => {
                    println!(
                        "{}",
                        serde_json::json!({"ok": false, "error": error.to_string()})
                    );
                    return Some(1);
                }
            };
            println!("{json}");
            Some(if report.ok { 0 } else { 1 })
        }
        Err(error) => {
            println!("{}", serde_json::json!({"ok": false, "error": error}));
            Some(1)
        }
    }
}

/// The portable ManualClock clock-scenario entry point, shared by every host.
fn clock_scenarios_command(invocation: &Invocation) -> Option<i32> {
    if invocation.list_clock_scenarios {
        print!("{}", clock_scenarios::list_names());
        return Some(0);
    }
    if invocation.harness.as_deref() != Some("clock-scenarios") {
        if invocation.clock_scenario.is_some() {
            eprintln!("--clock-scenario requires --glance-harness=clock-scenarios");
            return Some(64);
        }
        return None;
    }
    let outcome = clock_scenarios::run(invocation.clock_scenario.as_deref());
    println!("{}", outcome.json);
    Some(if outcome.ok { 0 } else { 1 })
}

#[cfg(target_os = "macos")]
fn shadow_band_levels() -> (i32, i32) {
    glance_macos::shadow_host::shadow_band_levels()
}

#[cfg(not(target_os = "macos"))]
fn shadow_band_levels() -> (i32, i32) {
    (
        shadow::STANDARD_MACOS_DESKTOP_WINDOW_LEVEL,
        shadow::STANDARD_MACOS_MINIMUM_WINDOW_LEVEL,
    )
}

/// Portable `--shadow-check` self-check: fail-closed env matrix, window-level resolution,
/// atomic heartbeat and prompt clean shutdown, printed as structured evidence JSON.
fn shadow_check_command(active: Option<&shadow::ShadowConfig>) -> i32 {
    #[cfg(target_os = "macos")]
    if active.is_some()
        && let Err(err) = glance_macos::shadow_host::verify_no_vsession_dylib()
    {
        eprintln!("shadow.config_rejected: {err}");
        return 2;
    }
    let (desktop_level, minimum_level) = shadow_band_levels();
    match shadow::self_check(active, desktop_level, minimum_level) {
        Ok(report) => {
            let ok = report.ok;
            match serde_json::to_string(&report) {
                Ok(json) => println!("{json}"),
                Err(err) => {
                    eprintln!("shadow.self_check_failed: {err}");
                    return 1;
                }
            }
            if ok { 0 } else { 1 }
        }
        Err(err) => {
            eprintln!("shadow.self_check_failed: {err}");
            1
        }
    }
}

#[cfg(target_os = "macos")]
fn enter_shadow_mode(config: shadow::ShadowConfig) -> Result<(), i32> {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    if let Err(err) = glance_macos::shadow_host::verify_no_vsession_dylib() {
        eprintln!("shadow.config_rejected: {err}");
        return Err(2);
    }
    let mut heartbeat = match shadow::ShadowHeartbeat::start(
        config.heartbeat_path.clone(),
        shadow::DEFAULT_HEARTBEAT_INTERVAL,
    ) {
        Ok(heartbeat) => heartbeat,
        Err(err) => {
            eprintln!("shadow.config_rejected: heartbeat unavailable: {err}");
            return Err(2);
        }
    };
    let termination = glance_macos::shadow_host::install_termination_flag();
    glance_macos::shadow_host::configure_shadow_app_policy();
    let (desktop_level, minimum_level) = glance_macos::shadow_host::shadow_band_levels();
    let window_level =
        shadow::resolve_shadow_window_level(desktop_level, minimum_level, config.band_top_override);
    glance_macos::shadow_host::set_active_shadow_level(Some(window_level));
    headless::set_shadow_window_level(window_level);
    let spawned = std::thread::Builder::new()
        .name(String::from("glance-shadow-termination"))
        .spawn(move || {
            while !termination.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(20));
            }
            heartbeat.stop();
            glance_macos::shadow_host::set_active_shadow_level(None);
            let (tx, rx) = std::sync::mpsc::channel();
            glance_macos::settings_window::qa_schedule_main(move || {
                glance_macos::shadow_host::close_shadow_windows();
                if tx.send(()).is_err() {
                    // Main queue is already gone; exit promptly anyway.
                }
            });
            if rx.recv_timeout(Duration::from_millis(250)).is_err() {
                // Main queue did not answer in time; process exit still removes windows.
            }
            std::process::exit(0);
        });
    if let Err(err) = spawned {
        glance_macos::shadow_host::set_active_shadow_level(None);
        eprintln!("shadow.config_rejected: termination guard unavailable: {err}");
        return Err(2);
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn dispatch(args: &[String]) -> i32 {
    let _linked: fn() = glance_app::run;
    let invocation = parse_invocation(args);
    if invocation.help {
        print!("{}", usage());
        return 0;
    }
    if let Some(code) = ui_proto_command(&invocation) {
        return code;
    }
    if let Some(code) = notch_layer_proto_command(&invocation) {
        return code;
    }
    if let Some(code) = clock_scenarios_command(&invocation) {
        return code;
    }
    if invocation.list_scenes {
        for name in scenes::SCENE_NAMES {
            println!("{name}");
        }
        return 0;
    }
    eprintln!(
        "glance-harness: the product runtime and scene renderer are macOS-only; \
         this Linux build carries the pure scene fixtures and CLI for tests"
    );
    1
}

#[cfg(target_os = "macos")]
fn dispatch(args: &[String]) -> i32 {
    let invocation = parse_invocation(args);
    if invocation.help && std::env::args().len() <= 2 {
        print!("{}", usage());
        return 0;
    }
    if let Some(code) = ui_proto_command(&invocation) {
        return code;
    }
    if let Some(code) = notch_layer_proto_command(&invocation) {
        return code;
    }
    if let Some(code) = clock_scenarios_command(&invocation) {
        return code;
    }
    headless::run();
    0
}

fn run(args: &[String]) -> i32 {
    let shadow_config = match shadow::ShadowConfig::from_process_env() {
        Ok(config) => config,
        Err(err) => {
            eprintln!("shadow.config_rejected: {err}");
            return 2;
        }
    };
    let invocation = parse_invocation(args);
    if invocation.shadow_check || invocation.harness.as_deref() == Some("shadow-check") {
        return shadow_check_command(shadow_config.as_ref());
    }
    #[cfg(target_os = "macos")]
    let _active_shadow = if let Some(config) = shadow_config {
        if let Err(code) = enter_shadow_mode(config) {
            return code;
        }
        Some(ActiveShadowGuard)
    } else {
        None
    };
    dispatch(args)
}

#[cfg(target_os = "macos")]
struct ActiveShadowGuard;

#[cfg(target_os = "macos")]
impl Drop for ActiveShadowGuard {
    fn drop(&mut self) {
        glance_macos::shadow_host::set_active_shadow_level(None);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let code = run(&args);
    if code != 0 {
        std::process::exit(code);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn cli_parses_headless_scene_and_harness_modes() {
        let parsed = parse_invocation(&args(&[
            "glance-harness",
            "--scene",
            "expanded-music",
            "--snap",
            "/tmp/glance-scene.png",
            "--tree",
            "/tmp/glance-tree.json",
        ]));
        assert_eq!(parsed.scene.as_deref(), Some("expanded-music"));
        assert_eq!(parsed.snap.as_deref(), Some("/tmp/glance-scene.png"));
        assert_eq!(parsed.tree.as_deref(), Some("/tmp/glance-tree.json"));
        assert!(parsed.harness.is_none());

        let parsed = parse_invocation(&args(&[
            "glance-harness",
            "--glance-harness=live-e2e",
            "--list-scenes",
        ]));
        assert_eq!(parsed.harness.as_deref(), Some("live-e2e"));
        assert!(parsed.list_scenes);
    }

    #[test]
    fn scene_fixtures_are_listed_for_headless_mode() {
        assert_eq!(crate::scenes::SCENE_NAMES.len(), 40);
        assert!(crate::scenes::SCENE_NAMES.contains(&"warm-dormant"));
        assert!(crate::scenes::SCENE_NAMES.contains(&"expanded"));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn linux_entrypoint_lists_scenes_and_help_cleanly() {
        assert_eq!(dispatch(&args(&["glance-harness", "--list-scenes"])), 0);
        assert_eq!(dispatch(&args(&["glance-harness", "--help"])), 0);
        assert_eq!(
            dispatch(&args(&["glance-harness", "--scene", "expanded"])),
            1
        );
    }

    #[test]
    fn cli_parses_clock_scenario_flags() {
        let parsed = parse_invocation(&args(&[
            "glance-harness",
            "--glance-harness=clock-scenarios",
            "--clock-scenario",
            "midnight-rollover",
        ]));
        assert_eq!(parsed.harness.as_deref(), Some("clock-scenarios"));
        assert_eq!(parsed.clock_scenario.as_deref(), Some("midnight-rollover"));
        assert!(!parsed.list_clock_scenarios);

        let parsed = parse_invocation(&args(&["glance-harness", "--list-clock-scenarios"]));
        assert!(parsed.list_clock_scenarios);
    }
}
