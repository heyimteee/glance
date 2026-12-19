//! Deep settings host tests (#131): one host owns the mounted Settings window view, the
//! backend handle table, revision diffs, live memory pushes and typed action round-trips.

use std::collections::BTreeMap;

use glance_core::config::FullscreenAutoHide;
use glance_core::platform::SettingsTab;
use glance_core::settings::{SettingsModel, memory_presentation_for_model};
use glance_core::telemetry::MemoryTelemetry;
use glance_core::ui::view::ControlKind;
use glance_core::ui::{
    ActionValue, LiveBindingKey, LiveValue, MEMORY_FOOTPRINT_BINDING, MEMORY_GRAPHICS_BINDING,
    MEMORY_RSS_BINDING, NodeKey, UiActionEvent,
};
use glance_design::geometry::Size;
use glance_design::motion::MotionContext;
use glance_ui_native::backend::UiBackend;
use glance_ui_native::recording::RecordingBackend;
use glance_ui_native::settings_host::NativeSettingsHost;

const VIEWPORT: Size = Size::new(720.0, 620.0);
const MIB: u64 = 1024 * 1024;

fn host(model: &SettingsModel, motion: &MotionContext) -> NativeSettingsHost<RecordingBackend> {
    NativeSettingsHost::build(RecordingBackend::new(), VIEWPORT, model, motion)
}

#[test]
fn build_mounts_general_with_zero_violations_orphans_and_declaration_focus_order() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let host = host(&model, &motion);

    assert_eq!(host.active_tab(), SettingsTab::General);
    assert_eq!(host.switch_count(), 0);
    assert_eq!(host.commit_count(), 1);
    assert_eq!(host.backend().total_commits(), 1);
    assert!(
        host.invariants().is_empty(),
        "build violations: {:?}",
        host.invariants()
    );

    let tree = host.last_tree().expect("build stores a laid-out tree");
    assert_eq!(host.backend().verify_handles(tree), Vec::new());
    assert_eq!(host.backend().orphan_keys(tree), Vec::new());
    assert_eq!(host.backend().missing_handle_keys(tree), Vec::new());
    assert_eq!(host.backend().handle_count(), tree.nodes.len());
    assert_eq!(host.handle_count(), tree.nodes.len());
    assert_eq!(host.live_handle_count(), 0);

    let focus = host.focus_order();
    assert!(!focus.is_empty(), "focus order must not be empty");
    let declaration_order: Vec<NodeKey> = tree
        .nodes
        .iter()
        .filter(|node| node.is_focusable() && node.visible)
        .map(|node| node.key.clone())
        .collect();
    assert_eq!(focus, declaration_order);
    assert_eq!(
        focus
            .iter()
            .take(3)
            .map(NodeKey::as_str)
            .collect::<Vec<_>>(),
        vec!["tab-general", "tab-media", "tab-memory"]
    );
}

#[test]
fn select_across_general_media_memory_general_has_zero_violations_and_orphans() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let mut host = host(&model, &motion);

    for tab in [
        SettingsTab::MediaAndCalendar,
        SettingsTab::MemoryAndPerformance,
        SettingsTab::General,
    ] {
        let report = host.select(tab, &model, &motion);
        assert!(
            report.is_clean(),
            "select {tab:?} violations: {:?}",
            report.violations
        );
        assert!(report.committed, "select {tab:?} must commit");
        assert_eq!(report.backend_error, None);
        assert_eq!(host.active_tab(), tab);
        assert!(
            host.invariants().is_empty(),
            "stored invariants after {tab:?}: {:?}",
            host.invariants()
        );
        let tree = host.last_tree().expect("select stores a laid-out tree");
        assert_eq!(host.backend().verify_handles(tree), Vec::new());
        assert_eq!(host.backend().orphan_keys(tree), Vec::new());
        assert_eq!(host.backend().missing_handle_keys(tree), Vec::new());
        assert_eq!(host.backend().handle_count(), tree.nodes.len());
        assert_eq!(host.handle_count(), tree.nodes.len());
        assert!(!host.focus_order().is_empty());
    }

    assert_eq!(host.switch_count(), 3);
    assert_eq!(host.backend().live_handle_count(), 0);
    assert_eq!(host.live_handle_count(), 0);
}

#[test]
fn push_live_memory_50x_updates_all_memory_live_leaves_with_zero_extra_commits_or_diffs() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let mut host = host(&model, &motion);

    let report = host.select(SettingsTab::MemoryAndPerformance, &model, &motion);
    assert!(report.is_clean(), "memory select: {:?}", report.violations);
    assert_eq!(host.live_handle_count(), 3);

    let commits_before = host.commit_count();
    let backend_commits_before = host.backend().total_commits();
    let created_before = host.backend().created_handles().len();
    let updated_before = host.backend().updated_handles().len();
    let removed_before = host.backend().removed_handles().len();
    let live_updates_before = host.backend().live_updates().len();
    let tree_before = host.last_tree().cloned().expect("memory tree");
    assert_eq!(
        host.focus_order(),
        host.last_tree()
            .map(|tree| tree.a11y().focus_order)
            .unwrap_or_default()
    );

    let mut live_model = model;
    for tick in 0..50u64 {
        let telemetry = MemoryTelemetry {
            footprint_bytes: (20 + tick) * MIB,
            footprint_peak_bytes: (20 + tick) * MIB,
            resident_bytes: (40 + tick) * MIB,
            gpu_driver_bytes: (2 + tick) * MIB,
            ..MemoryTelemetry::default()
        };
        assert!(live_model.update_telemetry(telemetry));
        let presentation = memory_presentation_for_model(&live_model);
        assert_eq!(host.push_live_memory(&presentation), 3, "tick {tick}");
    }

    assert_eq!(
        host.backend().live_updates().len(),
        live_updates_before + 150
    );
    assert_eq!(host.live_update_count(), 150);
    let last_presentation = memory_presentation_for_model(&live_model);
    let expected_graphics = last_presentation
        .subsystems
        .iter()
        .find(|row| row.tone == glance_core::settings::SubsystemTone::Gpu)
        .map(|row| row.value.clone())
        .expect("GPU subsystem row");
    let expected_runtime = last_presentation
        .subsystems
        .iter()
        .find(|row| row.tone == glance_core::settings::SubsystemTone::Runtime)
        .map(|row| row.value.clone())
        .expect("runtime subsystem row");
    assert_ne!(
        last_presentation.resident_rss_label, expected_runtime,
        "fixture must distinguish dedicated resident RSS from the runtime row"
    );
    let mut last_values: BTreeMap<String, LiveValue> = BTreeMap::new();
    for (binding, value) in host.backend().live_updates()[live_updates_before..].iter() {
        last_values.insert(binding.as_str().to_owned(), value.clone());
    }
    for (binding, expected) in [
        (
            MEMORY_FOOTPRINT_BINDING,
            last_presentation.footprint_label.clone(),
        ),
        (MEMORY_GRAPHICS_BINDING, expected_graphics),
        (
            MEMORY_RSS_BINDING,
            last_presentation.resident_rss_label.clone(),
        ),
    ] {
        assert_eq!(
            last_values.get(binding),
            Some(&LiveValue::Text(expected)),
            "last live value for {binding}"
        );
    }

    assert_eq!(host.commit_count(), commits_before);
    assert_eq!(host.backend().total_commits(), backend_commits_before);
    assert_eq!(host.backend().created_handles().len(), created_before);
    assert_eq!(host.backend().updated_handles().len(), updated_before);
    assert_eq!(host.backend().removed_handles().len(), removed_before);
    assert_eq!(host.last_tree(), Some(&tree_before));
    assert!(
        host.invariants().is_empty(),
        "post-live violations: {:?}",
        host.invariants()
    );
    let tree_after = host.last_tree().expect("memory tree after live ticks");
    assert_eq!(host.backend().orphan_keys(tree_after), Vec::new());
    assert_eq!(host.backend().verify_handles(tree_after), Vec::new());
}

#[test]
fn drain_and_apply_actions_round_trips_toggle_segmented_and_popup_into_model() {
    let motion = MotionContext::new(false);
    let mut model = SettingsModel::default();
    let mut host = host(&model, &motion);
    assert_eq!(host.commit_count(), 1);

    let events = [
        UiActionEvent::new(
            "auto-switch",
            "setting.auto_switch_display",
            ActionValue::Bool(false),
        ),
        UiActionEvent::new(
            "fullscreen",
            "setting.fullscreen_auto_hide",
            ActionValue::Index(0),
        ),
        UiActionEvent::new(
            "dormant-timeout",
            "setting.deep_dormant_secs",
            ActionValue::Index(1),
        ),
        UiActionEvent::new(
            "not-a-real-control",
            "not.a.settings.action",
            ActionValue::Trigger,
        ),
    ];
    for event in events {
        host.backend_mut().simulate_action(event);
    }

    let applied = host.drain_and_apply_actions(&mut model);
    assert_eq!(
        applied,
        vec![
            UiActionEvent::new(
                "auto-switch",
                "setting.auto_switch_display",
                ActionValue::Bool(false),
            ),
            UiActionEvent::new(
                "fullscreen",
                "setting.fullscreen_auto_hide",
                ActionValue::Index(0),
            ),
            UiActionEvent::new(
                "dormant-timeout",
                "setting.deep_dormant_secs",
                ActionValue::Index(1),
            ),
        ]
    );
    assert!(!model.config().auto_switch_display);
    assert_eq!(
        model.config().fullscreen_auto_hide,
        FullscreenAutoHide::Never
    );
    assert_eq!(model.config().deep_dormant_secs, 30);
    assert!(host.drain_and_apply_actions(&mut model).is_empty());

    let revision = model.revision();
    assert!(revision > 0, "applied actions bump the model revision");
    let report = host.apply(revision, &model, &motion);
    assert!(report.committed, "changed model must commit");
    assert!(
        report.is_clean(),
        "apply violations: {:?}",
        report.violations
    );
    assert_eq!(host.commit_count(), 2);
    let tree = host.last_tree().expect("apply stores a laid-out tree");
    assert!(matches!(
        tree.node_by_key("auto-switch")
            .and_then(|node| node.control()),
        Some(ControlKind::Toggle { checked: false, .. })
    ));
    assert!(matches!(
        tree.node_by_key("fullscreen")
            .and_then(|node| node.control()),
        Some(ControlKind::Segmented { selected: 0, .. })
    ));
    assert!(matches!(
        tree.node_by_key("dormant-timeout")
            .and_then(|node| node.control()),
        Some(ControlKind::Popup { selected: 1, .. })
    ));
    assert_eq!(host.backend().orphan_keys(tree), Vec::new());
    assert_eq!(host.backend().verify_handles(tree), Vec::new());

    // Same revision is a no-op: zero patches and zero backend commits.
    let commits = host.commit_count();
    let backend_commits = host.backend().total_commits();
    let noop = host.apply(revision, &model, &motion);
    assert!(!noop.committed);
    assert_eq!(noop.patch_count(), 0);
    assert_eq!(host.commit_count(), commits);
    assert_eq!(host.backend().total_commits(), backend_commits);

    // Revision 0 is the explicit no-op sentinel.
    let zero = host.apply(0, &model, &motion);
    assert!(!zero.committed);
    assert_eq!(zero.patch_count(), 0);
    assert_eq!(host.commit_count(), commits);
    assert_eq!(host.backend().total_commits(), backend_commits);
}

#[test]
fn teardown_leaves_zero_backend_handles_and_zero_live_handles() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let mut host = host(&model, &motion);
    let report = host.select(SettingsTab::MemoryAndPerformance, &model, &motion);
    assert!(report.is_clean(), "memory select: {:?}", report.violations);
    assert!(host.backend().handle_count() > 0);
    assert_eq!(host.backend().live_handle_count(), 3);

    let (handles, live_handles) = host.teardown();
    assert_eq!(handles, 0);
    assert_eq!(live_handles, 0);
}

#[test]
fn live_binding_keys_match_memory_leaf_constants() {
    let mut model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let mut host = host(&model, &motion);
    let _ = host.select(SettingsTab::MemoryAndPerformance, &model, &motion);
    let telemetry = MemoryTelemetry {
        footprint_bytes: 24 * MIB,
        resident_bytes: 48 * MIB,
        gpu_driver_bytes: 4 * MIB,
        ..MemoryTelemetry::default()
    };
    assert!(model.update_telemetry(telemetry));
    let presentation = memory_presentation_for_model(&model);
    assert_eq!(presentation.resident_rss_label, "48.0 MB");
    assert_eq!(host.push_live_memory(&presentation), 3);
    let updates = host.backend().live_updates();
    assert!(
        updates
            .iter()
            .any(|(binding, _)| { binding == &LiveBindingKey::new(MEMORY_FOOTPRINT_BINDING) })
    );
    assert!(
        updates
            .iter()
            .any(|(binding, _)| { binding == &LiveBindingKey::new(MEMORY_GRAPHICS_BINDING) })
    );
    assert!(updates.iter().any(|(binding, value)| {
        binding == &LiveBindingKey::new(MEMORY_RSS_BINDING)
            && value == &LiveValue::Text(presentation.resident_rss_label.clone())
    }));
    // Pushing live memory outside the Memory tab applies nothing.
    let _ = host.select(SettingsTab::General, &model, &motion);
    assert_eq!(host.push_live_memory(&presentation), 0);
}
