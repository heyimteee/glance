use std::sync::{Arc, Mutex};
use std::time::Duration;

use glance_core::battery::BatterySnapshot;
use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase};
use glance_core::platform::{PlatformCommand, PlatformEvent};
use glance_ui::battery::{
    KEY_BATTERY_HEADER_BOLT, KEY_BATTERY_HEADER_FILL, KEY_BATTERY_HEADER_PILL,
    KEY_BATTERY_HEADER_PLUG, KEY_COMPACT_BATTERY, KEY_COMPACT_BATTERY_BOLT,
    KEY_COMPACT_BATTERY_FILL, KEY_COMPACT_BATTERY_LEFT, KEY_COMPACT_BATTERY_RIGHT,
};
use glance_ui::notch_shell::{
    KEY_NOTCH_CORE, KEY_NOTCH_HEADER, KEY_NOTCH_SILHOUETTE, NotchShellState, on_key, poll, view,
};
use rune::{Env, Runtime};

fn make_runtime(
    config: NotchConfig,
    geometry: NotchGeometry,
) -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let sink_log = Arc::clone(&commands);
    let state = NotchShellState::new(config, geometry).with_command_sink(Arc::new(move |cmd| {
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

fn assert_rect_approx(actual: [f32; 4], expected: [f32; 4], eps: f32) {
    for i in 0..4 {
        assert!(
            (actual[i] - expected[i]).abs() <= eps,
            "rect mismatch at index {i}: actual={actual:?}, expected={expected:?}"
        );
    }
}

fn assert_rect_contained_in(child: [f32; 4], parent: [f32; 4], label: &str) {
    let eps = 0.5;
    assert!(
        child[0] + eps >= parent[0]
            && child[1] + eps >= parent[1]
            && child[0] + child[2] <= parent[0] + parent[2] + eps
            && child[1] + child[3] <= parent[1] + parent[3] + eps,
        "{label} rect {child:?} overflows parent {parent:?}"
    );
}

#[test]
fn compact_battery_alert_wakes_dormant_clears_hardware_notch_and_auto_dismisses_to_warm_dormant() {
    let config = NotchConfig {
        hover_delay: Duration::from_millis(200),
        leave_delay: Duration::from_millis(250),
        deep_dormant_timeout: Duration::from_secs(60),

        hover_wake_in_fullscreen: true,
    };
    let (mut rt, commands) = make_runtime(config, NotchGeometry::macbook_pro_default());

    rt.update(|state, tx| {
        let _ = state.start_dormant(tx);
        let _ = state.dispatch(
            PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
                78, false, false, false, None,
            ))),
            tx,
        );
    });
    rt.frame(1.0 / 120.0);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    assert!(rt.hit_regions().is_empty());

    // Plug charger in -> wakes into CompactPill with Charging alert & bolt.
    commands.lock().expect("lock").clear();
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
                82,
                true,
                true,
                false,
                Some(42),
            ))),
            tx,
        );
    });
    step_seconds(&mut rt, 0.5);

    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    let (sil, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("battery pill silhouette");
    let (core, _) = rt.presented(KEY_NOTCH_CORE).expect("battery pill core");
    let (left, _) = rt
        .presented(KEY_COMPACT_BATTERY_LEFT)
        .expect("left status wing");
    let (right, _) = rt
        .presented(KEY_COMPACT_BATTERY_RIGHT)
        .expect("right battery gauge wing");
    let (fill, _) = rt
        .presented(KEY_COMPACT_BATTERY_FILL)
        .expect("proportional fill bar");
    let (bolt, _) = rt
        .presented(KEY_COMPACT_BATTERY_BOLT)
        .expect("charging bolt icon");

    // 408x38 total centered in 680pt canvas -> x = 136..544.
    assert_rect_approx(sil, [136.0, 0.0, 408.0, 38.0], 0.5);
    assert_rect_approx(core, [142.0, 0.0, 396.0, 38.0], 0.5);
    assert_rect_contained_in(left, core, "compact-battery-left-wing");
    assert_rect_contained_in(right, core, "compact-battery-right-wing");
    assert_rect_contained_in(fill, core, "compact-battery-fill");
    assert_rect_contained_in(bolt, core, "compact-battery-bolt");

    // Verify both wings clear the physical 202 pt center MacBook hardware notch (`x = 239..441`).
    let hardware_notch_left = (680.0 - 202.0) * 0.5;
    let hardware_notch_right = hardware_notch_left + 202.0;
    assert!(
        left[0] + left[2] <= hardware_notch_left,
        "left wing {left:?} overlaps physical hardware notch at x={hardware_notch_left}"
    );
    assert!(
        right[0] >= hardware_notch_right,
        "right wing {right:?} overlaps physical hardware notch at x={hardware_notch_right}"
    );

    assert!(
        rt.elements().iter().all(|e| e.blur == 0.0),
        "compact battery pill must never trigger offscreen blur passes"
    );

    // Advance past the 3s alert auto-dismiss timer -> returns cleanly to WarmDormant.
    step_seconds(&mut rt, 2.7);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    assert!(rt.hit_regions().is_empty());
    assert!(rt.presented(KEY_NOTCH_SILHOUETTE).is_none());
    let next_wake = rt
        .wake_deadline()
        .expect("the short GPU release and the 60s DeepDormant wake remain");
    assert!(
        next_wake < 10.0,
        "the short GPU release must be the next wake, got {next_wake}"
    );

    // The short release drops the device without leaving WarmDormant; the long trim wake is
    // still armed after it.
    step_seconds(&mut rt, 3.1);
    assert_eq!(rt.state.machine().phase(), NotchPhase::WarmDormant);
    let next_wake = rt
        .wake_deadline()
        .expect("60s DeepDormant wake should remain after the release");
    assert!(
        next_wake > 50.0,
        "expected 60s DeepDormant wake, got {next_wake}"
    );
}

#[test]
fn compact_battery_alert_auto_dismisses_back_to_active_music_compact_pill() {
    let (mut rt, _) = make_runtime(NotchConfig::default(), NotchGeometry::macbook_pro_default());
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
                60,
                true,
                true,
                false,
                Some(50),
            ))),
            tx,
        );
        let _ = state.dispatch(PlatformEvent::MediaActivityChanged { active: true }, tx);
    });
    step_seconds(&mut rt, 0.5);

    // Unplug while music is playing -> widens into battery alert pill.
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
                60, false, false, false, None,
            ))),
            tx,
        );
    });
    step_seconds(&mut rt, 0.5);
    assert!(rt.presented(KEY_COMPACT_BATTERY).is_some());
    assert!(rt.presented(KEY_COMPACT_BATTERY_BOLT).is_none());

    // Step past 3s auto-dismiss + spring settle -> stays in CompactPill at Music 460x38 dimensions.
    step_seconds(&mut rt, 3.3);
    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    assert!(rt.presented(KEY_COMPACT_BATTERY).is_none());
    let (sil, _) = rt
        .presented(KEY_NOTCH_SILHOUETTE)
        .expect("music compact pill preserved");
    assert_rect_approx(sil, [110.0, 0.0, 460.0, 38.0], 0.5);
    assert_eq!(rt.wake_deadline(), None);
}

#[test]
fn expanded_header_renders_proportional_battery_pill_for_charging_plugged_low_power_and_desktop() {
    let (mut rt, _) = make_runtime(NotchConfig::default(), NotchGeometry::macbook_pro_default());

    // Desktop Mac (no battery snapshot): expanded header omits battery pill cleanly.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::ToggleNotch, tx);
    });
    step_seconds(&mut rt, 0.5);
    assert_eq!(rt.state.machine().phase(), NotchPhase::ExpandedNotch);
    assert!(rt.presented(KEY_BATTERY_HEADER_PILL).is_none());

    // Charging at 20% -> shows pill, bolt, and narrow proportional fill.
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
                20,
                true,
                true,
                false,
                Some(75),
            ))),
            tx,
        );
    });
    rt.frame(1.0 / 120.0);
    let (header, _) = rt.presented(KEY_NOTCH_HEADER).expect("header");
    let (pill, _) = rt.presented(KEY_BATTERY_HEADER_PILL).expect("header pill");
    let (esc, _) = rt.presented("notch-esc-hint").expect("esc hint");
    let (fill_20, _) = rt.presented(KEY_BATTERY_HEADER_FILL).expect("fill 20%");
    assert!(rt.presented(KEY_BATTERY_HEADER_BOLT).is_some());
    assert!(rt.presented(KEY_BATTERY_HEADER_PLUG).is_none());
    assert_rect_contained_in(pill, header, "notch-battery-pill");
    assert!(
        pill[0] + pill[2] <= esc[0] + 0.5,
        "battery pill {pill:?} must not crowd or overlap ESC badge {esc:?}"
    );

    // Plugged at 80% on hold (not actively charging, like macOS Optimized Charging) -> plug icon, wider fill.
    rt.update(|state, tx| {
        let _ = state.dispatch(
            PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(80, true, false, false, None))),
            tx,
        );
    });
    step_seconds(&mut rt, 0.6);
    let (fill_80, _) = rt.presented(KEY_BATTERY_HEADER_FILL).expect("fill 80%");
    assert!(
        fill_80[2] > fill_20[2] * 3.5,
        "expected 80% fill ({:?}) to scale proportionally beyond 20% ({:?})",
        fill_80[2],
        fill_20[2]
    );
    assert!(rt.presented(KEY_BATTERY_HEADER_BOLT).is_none());
    assert!(rt.presented(KEY_BATTERY_HEADER_PLUG).is_some());

    // Toggle Low Power Mode -> stays crisp with zero blurs.
    rt.update(|state, tx| {
        let _ = state.dispatch(PlatformEvent::LowPowerModeChanged { enabled: true }, tx);
    });
    rt.frame(1.0 / 120.0);
    assert!(rt.presented(KEY_BATTERY_HEADER_PILL).is_some());
    assert!(
        rt.elements().iter().all(|e| e.blur == 0.0),
        "expanded battery header pill must never trigger offscreen blur passes"
    );
}
