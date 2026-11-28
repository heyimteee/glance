use std::sync::{Arc, Mutex};

use glance_core::config::AppConfig;
use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::platform::{PlatformCommand, PlatformEvent, SettingsTab, TrayAction};
use glance_ui::notch_shell::{
    KEY_NOTCH_SETTINGS_BTN, KEY_NOTCH_SILHOUETTE, NotchShellState, on_key, poll, view,
};
use rune::{Env, Key, KeyEvent, Mods, Runtime};

fn make_runtime(config: AppConfig) -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let sink_log = Arc::clone(&commands);
    let state = NotchShellState::from_app_config(config, NotchGeometry::macbook_pro_default())
        .with_command_sink(Arc::new(move |cmd| {
            if let Ok(mut guard) = sink_log.lock() {
                guard.push(cmd);
            }
        }));

    let mut rt = Runtime::new(
        state,
        view,
        NotchDimensions::overlay_canvas_size(),
        Env::new(true, 2.0),
    );
    rt.poll = Some(poll);
    rt.on_key = Some(on_key);
    rt.frame(0.0);
    (rt, commands)
}

fn step_seconds(rt: &mut Runtime<NotchShellState>, seconds: f64) {
    let steps = (seconds * 120.0).ceil() as usize;
    let dt = 1.0 / 120.0;
    for _ in 0..steps {
        rt.frame(dt);
    }
}

#[test]
fn tray_toggle_and_config_updates_forward_commands_through_shell_runtime() {
    let (mut rt, commands) = make_runtime(AppConfig::default());

    // Simulate menu bar "Toggle Glance" -> expands on springs to 640x190.
    rt.update(|state, tx| {
        state.dispatch(PlatformEvent::TrayAction(TrayAction::ToggleGlance), tx);
    });
    step_seconds(&mut rt, 1.0);
    assert!(rt.state.machine().is_expanded());
    let (expanded_rect, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("expanded silhouette");
    assert!((expanded_rect[2] - 640.0).abs() <= 0.5);

    // Toggle capture exclusion + hide menu bar icon -> forwarded cleanly through command_sink.
    commands.lock().expect("commands lock").clear();
    rt.update(|state, tx| {
        state.dispatch(
            PlatformEvent::TrayAction(TrayAction::ToggleExcludeFromCapture),
            tx,
        );
        let mut next = state.machine().app_config().clone();
        next.show_menu_bar_icon = false;
        state.dispatch(PlatformEvent::ConfigUpdated(Box::new(next)), tx);
    });
    rt.frame(1.0 / 120.0);

    let recorded = commands.lock().expect("commands lock").clone();
    assert!(recorded.contains(&PlatformCommand::SetExcludeFromCapture { excluded: true }));
    assert!(recorded.contains(&PlatformCommand::SetMenuBarIconVisible { visible: false }));
    assert_eq!(
        recorded
            .iter()
            .filter(|c| matches!(c, PlatformCommand::SaveConfig(_)))
            .count(),
        2
    );
}

#[test]
fn cmd_comma_and_cmd_q_dispatch_settings_and_quit_commands() {
    let (mut rt, commands) = make_runtime(AppConfig::default());
    let cmd_mods = Mods {
        cmd: true,
        ..Mods::default()
    };

    rt.key(KeyEvent {
        key: Key::Command(','),
        mods: cmd_mods,
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(
        commands.lock().expect("commands lock").as_slice(),
        &[PlatformCommand::OpenSettings {
            tab: SettingsTab::General,
        }]
    );

    commands.lock().expect("commands lock").clear();
    rt.key(KeyEvent {
        key: Key::Command('q'),
        mods: cmd_mods,
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(
        commands.lock().expect("commands lock").as_slice(),
        &[PlatformCommand::QuitApp]
    );
}

#[test]
fn expanded_header_settings_button_and_esc_badge_are_interactive() {
    let (mut rt, commands) = make_runtime(AppConfig::default());
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ToggleNotch, tx);
    });
    step_seconds(&mut rt, 1.0);
    assert!(rt.state.machine().is_expanded());
    commands.lock().expect("commands lock").clear();

    let (gear_rect, _) = rt
        .presented(KEY_NOTCH_SETTINGS_BTN)
        .expect("expanded header must include notch-settings-btn");
    let gx = gear_rect[0] + gear_rect[2] * 0.5;
    let gy = gear_rect[1] + gear_rect[3] * 0.5;
    rt.pointer_move(gx, gy);
    rt.pointer_down(gx, gy);
    rt.pointer_up(gx, gy);
    rt.frame(1.0 / 120.0);

    assert!(
        commands
            .lock()
            .expect("commands lock")
            .contains(&PlatformCommand::OpenSettings {
                tab: SettingsTab::General,
            }),
        "clicking notch-settings-btn must open Settings on General tab"
    );

    let (esc_rect, _) = rt
        .presented("notch-esc-hint")
        .expect("expanded header must include interactive notch-esc-hint");
    let ex = esc_rect[0] + esc_rect[2] * 0.5;
    let ey = esc_rect[1] + esc_rect[3] * 0.5;
    rt.pointer_move(ex, ey);
    rt.pointer_down(ex, ey);
    rt.pointer_up(ex, ey);
    rt.frame(1.0 / 120.0);

    assert!(
        !rt.state.machine().is_expanded(),
        "clicking notch-esc-hint must collapse the expanded notch"
    );
}
