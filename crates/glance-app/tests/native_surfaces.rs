//! Product integration loops for the Rune-free native Settings and Notch controllers.
//!
//! These drive the portable `glance-app` controllers over the recording backend through the
//! real pure kernel and core state machines: tab switches, typed native actions, revision
//! diffs, live leaves, hit-testing, machine dispatch and teardown.

use glance_app::native_notch::NativeNotchController;
use glance_app::native_settings::NativeSettingsController;
use glance_core::clock::CoreTime;
use glance_core::config::AppConfig;
use glance_core::display::{DisplayGeometry, NotchGeometry, Rect};
use glance_core::machine::{NotchMachine, NotchPhase, NotchTab};
use glance_core::media::{MediaCommand, MediaProvider, MediaTrack, PlaybackState, RepeatMode};
use glance_core::platform::{PlatformCommand, PlatformEvent, SettingsTab};
use glance_core::settings::{SettingsModel, memory_presentation_for_model};
use glance_core::telemetry::MemoryTelemetry;
use glance_core::ui::{ActionValue, PatchList, Reconciler, UiActionEvent, check_invariants};
use glance_design::geometry::{Point, Size};
use glance_design::motion::MotionContext;
use glance_ui_native::backend::UiBackend;
use glance_ui_native::recording::RecordingBackend;

const VIEWPORT: Size = Size::new(720.0, 620.0);
const MIB: u64 = 1024 * 1024;
const GEOMETRY: NotchGeometry = NotchGeometry::macbook_pro_default();

fn macbook_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "P4W7-MACBOOK-UUID".into(),
        display_id: 42,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 657.0,
        aux_top_right_width: 657.0,
        is_primary: true,
    }
}

fn media_track() -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: Some("com.apple.Music".into()),
        source_label: "Apple Music".into(),
        track_id: "p4w7-track".into(),
        title: "Product Loop Calm".into(),
        artist: "Native Controller".into(),
        album: "Phase Four".into(),
        duration_secs: 210.0,
        position_secs: 42.0,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(true),
        repeat: Some(RepeatMode::One),
        artwork_key: Some("artwork:p4w7".into()),
    }
}

fn assert_settings_clean(controller: &NativeSettingsController<RecordingBackend>) {
    assert!(
        controller.invariants().is_empty(),
        "settings invariant violations: {:?}",
        controller.invariants()
    );
    let tree = controller
        .last_tree()
        .expect("settings controller has a mounted tree");
    assert_eq!(controller.backend().verify_handles(tree), Vec::new());
    assert_eq!(controller.backend().orphan_keys(tree), Vec::new());
    assert_eq!(controller.backend().missing_handle_keys(tree), Vec::new());
    assert_eq!(controller.handle_count(), tree.nodes.len());
    assert_eq!(
        controller.live_handle_count(),
        controller.backend().live_handle_count()
    );
    assert!(!controller.focus_order().is_empty());
}

fn assert_notch_clean(
    controller: &NativeNotchController<RecordingBackend>,
    motion: &MotionContext,
) {
    assert!(
        controller.invariants().is_empty(),
        "notch invariant violations: {:?}",
        controller.invariants()
    );
    let tree = controller
        .last_tree()
        .expect("notch controller has a mounted tree");
    assert_eq!(controller.backend().verify_handles(tree), Vec::new());
    assert_eq!(controller.backend().orphan_keys(tree), Vec::new());
    assert_eq!(controller.backend().missing_handle_keys(tree), Vec::new());
    assert_eq!(controller.handle_count(), tree.nodes.len());
    assert_eq!(
        controller.live_handle_count(),
        controller.backend().live_handle_count()
    );
    assert_eq!(check_invariants(tree, motion, None), Vec::new());
}

#[test]
fn settings_product_loop_round_trips_native_actions_live_memory_and_teardown() {
    let motion = MotionContext::new(false);
    let mut model = SettingsModel::default();
    let mut controller = NativeSettingsController::new_recording(VIEWPORT, &model, &motion);
    assert_eq!(controller.active_tab(), SettingsTab::General);
    assert_eq!(controller.commit_count(), 1);
    assert_settings_clean(&controller);

    for tab in [
        SettingsTab::MediaAndCalendar,
        SettingsTab::MemoryAndPerformance,
        SettingsTab::General,
    ] {
        let report = controller.select_tab(tab, &model, &motion);
        assert!(
            report.is_clean(),
            "select {tab:?} violations: {:?}",
            report.violations
        );
        assert_eq!(report.backend_error, None);
        assert!(report.committed, "select {tab:?} must commit");
        assert_eq!(controller.active_tab(), tab);
        assert_settings_clean(&controller);
    }
    assert_eq!(controller.switch_count(), 3);

    // A native toggle action updates the model and reports the updated config.
    let revision_before = model.revision();
    controller.backend_mut().simulate_action(UiActionEvent::new(
        "auto-switch",
        "setting.auto_switch_display",
        ActionValue::Bool(false),
    ));
    let applied = controller.poll_and_apply(&mut model);
    assert_eq!(applied.applied_count, 1);
    assert!(
        applied.changed,
        "toggling Auto-Switch must change the model"
    );
    assert!(!applied.config.auto_switch_display);
    assert!(!model.config().auto_switch_display);
    assert!(model.revision() > revision_before);

    // Sync applies the changed model as a minimal diff and then no-ops on the same revision.
    let revision = model.revision();
    let tree_nodes = controller
        .last_tree()
        .expect("general tree before sync")
        .nodes
        .len();
    let report = controller.sync(revision, &model, &motion);
    assert!(
        report.is_clean(),
        "sync violations: {:?}",
        report.violations
    );
    assert_eq!(report.backend_error, None);
    assert!(report.committed, "changed model must commit");
    assert!(
        report.patch_count() > 0 && report.patch_count() < tree_nodes,
        "sync must commit a minimal diff ({} patches for {tree_nodes} nodes)",
        report.patch_count()
    );
    assert_settings_clean(&controller);

    let commits = controller.commit_count();
    let backend_commits = controller.backend().total_commits();
    let noop = controller.sync(revision, &model, &motion);
    assert!(!noop.committed);
    assert_eq!(noop.patch_count(), 0);
    assert_eq!(controller.commit_count(), commits);
    assert_eq!(controller.backend().total_commits(), backend_commits);

    // The Memory tab hosts the live memory leaves; 50 telemetry pushes update them directly.
    let memory = controller.select_tab(SettingsTab::MemoryAndPerformance, &model, &motion);
    assert!(
        memory.is_clean(),
        "memory select violations: {:?}",
        memory.violations
    );
    assert!(memory.committed);
    assert_settings_clean(&controller);
    assert_eq!(controller.live_handle_count(), 3);

    let commits_before = controller.commit_count();
    let backend_commits_before = controller.backend().total_commits();
    let created_before = controller.backend().created_handles().len();
    let updated_before = controller.backend().updated_handles().len();
    let removed_before = controller.backend().removed_handles().len();
    let live_updates_before = controller.backend().live_updates().len();
    let tree_before = controller
        .last_tree()
        .cloned()
        .expect("memory tree before live ticks");
    for tick in 0..50u64 {
        let telemetry = MemoryTelemetry {
            footprint_bytes: (20 + tick) * MIB,
            footprint_peak_bytes: (20 + tick) * MIB,
            resident_bytes: (40 + tick) * MIB,
            gpu_driver_bytes: (2 + tick) * MIB,
            ..MemoryTelemetry::default()
        };
        assert!(model.update_telemetry(telemetry));
        let presentation = memory_presentation_for_model(&model);
        assert_eq!(
            controller.push_live_memory(&presentation),
            3,
            "memory live tick {tick}"
        );
    }
    assert_eq!(controller.live_update_count(), 150);
    assert_eq!(
        controller.backend().live_updates().len(),
        live_updates_before + 150
    );
    assert_eq!(controller.commit_count(), commits_before);
    assert_eq!(controller.backend().total_commits(), backend_commits_before);
    assert_eq!(controller.backend().created_handles().len(), created_before);
    assert_eq!(controller.backend().updated_handles().len(), updated_before);
    assert_eq!(controller.backend().removed_handles().len(), removed_before);
    let tree_after = controller
        .last_tree()
        .cloned()
        .expect("memory tree after live ticks");
    assert_eq!(
        Reconciler::diff(Some(&tree_before), &tree_after, &motion),
        PatchList::new()
    );
    assert_settings_clean(&controller);

    let (handles, live_handles) = controller.teardown();
    assert_eq!(handles, 0);
    assert_eq!(live_handles, 0);
}

#[test]
fn notch_product_loop_expands_dispatches_actions_and_tears_down_cleanly() {
    let motion = MotionContext::new(false);
    let mut machine = NotchMachine::from_app_config(AppConfig::default(), GEOMETRY);
    let _ = machine.step(
        PlatformEvent::DisplaysChanged(vec![macbook_display()]),
        CoreTime::ZERO,
    );
    let _ = machine.start_dormant(CoreTime::ZERO);
    assert_eq!(machine.phase(), NotchPhase::WarmDormant);

    let mut controller = NativeNotchController::open(RecordingBackend::new(), &machine, &motion);
    assert_eq!(controller.commit_count(), 1);
    assert_notch_clean(&controller, &motion);

    // Playback starts from dormant -> CompactPill; sync mounts the pill view.
    let _ = machine.step(
        PlatformEvent::MediaPlaybackUpdated(media_track()),
        CoreTime::ZERO,
    );
    assert_eq!(machine.phase(), NotchPhase::CompactPill);
    let report = controller.sync(2, &machine, &motion);
    assert_eq!(report.revision, 2);
    assert!(
        report.is_clean(),
        "compact sync violations: {:?}",
        report.violations
    );
    assert_eq!(report.backend_error, None);
    assert!(report.committed, "dormant -> compact pill must commit");
    assert_eq!(controller.commit_count(), 2);
    assert_notch_clean(&controller, &motion);

    // 100 compact live time/synth ticks update two live leaves with zero commits or diffs.
    let commits_before = controller.commit_count();
    let backend_commits_before = controller.backend().total_commits();
    let updated_before = controller.backend().updated_handles().len();
    let live_updates_before = controller.backend().live_updates().len();
    let tree_before = controller
        .last_tree()
        .cloned()
        .expect("compact tree before live ticks");
    let mut applied = 0usize;
    for tick in 0..100u32 {
        let seconds = 42 + tick;
        let phase = tick as f32 * 0.03;
        let count = controller.tick_compact_live(
            &format!("0:{seconds:02}"),
            [
                0.5 + 0.4 * phase.sin(),
                0.6 + 0.3 * phase.cos(),
                0.4 + 0.2 * phase.sin(),
            ],
        );
        assert_eq!(count, 2, "compact live tick {tick}");
        applied += count;
    }
    assert_eq!(applied, 200);
    assert_eq!(controller.live_update_count(), 200);
    assert_eq!(
        controller.backend().live_updates().len(),
        live_updates_before + 200
    );
    assert_eq!(controller.commit_count(), commits_before);
    assert_eq!(controller.backend().total_commits(), backend_commits_before);
    assert_eq!(controller.backend().updated_handles().len(), updated_before);
    let tree_after = controller
        .last_tree()
        .cloned()
        .expect("compact tree after live ticks");
    assert_eq!(
        Reconciler::diff(Some(&tree_before), &tree_after, &motion),
        PatchList::new()
    );
    assert_notch_clean(&controller, &motion);

    // Hover expands the notch after the reveal delay; sync mounts the expanded view.
    let _ = machine.step(PlatformEvent::PointerEnteredNotch, CoreTime::ZERO);
    let _ = machine.poll_deadlines(CoreTime::from_millis(150));
    assert_eq!(machine.phase(), NotchPhase::ExpandedNotch);
    let report = controller.sync(3, &machine, &motion);
    assert_eq!(report.revision, 3);
    assert!(
        report.is_clean(),
        "expanded sync violations: {:?}",
        report.violations
    );
    assert_eq!(report.backend_error, None);
    assert!(report.committed, "compact pill -> expanded must commit");
    assert_notch_clean(&controller, &motion);

    // Concave shoulders click through; the interior hits the notch shell.
    let tree = controller.last_tree().expect("expanded tree");
    let root = tree.root().expect("expanded root");
    let left = Point::new(root.rect.x + 1.0, root.rect.y + 1.0);
    let right = Point::new(root.rect.x + root.rect.width - 1.0, root.rect.y + 1.0);
    let center = Point::new(root.rect.x + root.rect.width * 0.5, root.rect.y + 2.0);
    assert_eq!(
        controller.hit_test(left),
        None,
        "left concave shoulder must click through"
    );
    assert_eq!(
        controller.hit_test(right),
        None,
        "right concave shoulder must click through"
    );
    assert_eq!(
        controller.hit_test(center).map(|key| key.as_str()),
        Some(root.key.as_str()),
        "interior must hit the notch shell"
    );

    // The native Play/Pause control action dispatches through the machine as a platform effect.
    controller.backend_mut().simulate_action(UiActionEvent::new(
        "notch-media-play-pause",
        "notch.media.play_pause",
        ActionValue::Bool(false),
    ));
    let commands: Vec<PlatformCommand> = controller
        .poll_and_dispatch(&mut machine)
        .into_iter()
        .collect();
    assert!(
        commands.contains(&PlatformCommand::SendMediaCommand {
            provider: MediaProvider::AppleMusic,
            command: MediaCommand::Pause,
        }),
        "expected SendMediaCommand(Pause), got {commands:?}"
    );
    assert_notch_clean(&controller, &motion);

    // The native Shelf tab action updates the machine's active tab.
    controller.backend_mut().simulate_action(UiActionEvent::new(
        "notch-tab-shelf",
        "notch.tab.shelf",
        ActionValue::Trigger,
    ));
    let _ = controller.poll_and_dispatch(&mut machine);
    assert_eq!(machine.active_tab(), NotchTab::Shelf);
    assert_notch_clean(&controller, &motion);

    let (handles, live_handles) = controller.teardown();
    assert_eq!(handles, 0);
    assert_eq!(live_handles, 0);
}

#[test]
fn native_settings_panel_switch_defaults_off() {
    let default = std::hint::black_box(glance_app::native_settings::NATIVE_SETTINGS_PANEL_DEFAULT);
    assert!(
        !default,
        "the old Settings window stays the shipped default until parity (#198/#205)"
    );
}
