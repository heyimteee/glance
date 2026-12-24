//! Runtime + recording-backend tests for the shared native UI foundation (#131/#132).

use glance_core::platform::SettingsTab;
use glance_core::settings::SettingsModel;
use glance_core::settings_registry::descriptor;
use glance_core::ui::*;
use glance_design::geometry::{Point, Rect, Size};
use glance_design::motion::{CaSpringParams, MotionContext, MotionKind};
use glance_design::shape::{NotchShapeDims, Shape};
use glance_design::tokens::{ColorRole, Rgba, ThemeMode, TokenTable};
use glance_ui_native::backend::{
    UiBackend, ca_spring_values, color_components, notch_cgpath_points, theme_from_appearance_name,
    token_color_components,
};
use glance_ui_native::recording::RecordingBackend;
use glance_ui_native::runtime::SurfaceSession;

const VIEWPORT: Size = Size::new(720.0, 620.0);

fn notch_shell(expanded: bool, motion: &MotionContext) -> View {
    let (width, height, core_width, top_radius, bottom_radius, motion_kind) = if expanded {
        (480.0, 180.0, 240.0, 28.0, 32.0, MotionKind::NotchEnter)
    } else {
        (260.0, 36.0, 110.0, 8.0, 18.0, MotionKind::CompactPill)
    };
    let dims = NotchShapeDims {
        core_width,
        height,
        top_corner_radius: top_radius,
        bottom_corner_radius: bottom_radius,
    };
    let _ = motion;
    View::group("notch-shell", "Glance")
        .with_layout(
            LayoutStyle::row()
                .width(Dim::Px(width))
                .height(Dim::Px(height))
                .align(Align::Center)
                .justify(Justify::Center),
        )
        .with_visual(
            VisualStyle::default()
                .bg(ColorRole::Surface)
                .fg(ColorRole::Ink)
                .shape(Shape::NotchSilhouette(dims))
                .motion(motion_kind),
        )
}

#[test]
fn general_settings_initial_render_mounts_every_control_with_zero_violations() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let expected = general_setting_ids();
    let view = settings_general_view(&model, &motion);
    let mut session = SurfaceSession::new(RecordingBackend::new());

    let report = session.render(1, VIEWPORT, view, &motion, Some(&expected));

    assert!(
        report.backend_error.is_none(),
        "unexpected backend error: {:?}",
        report.backend_error
    );
    assert!(
        report.violations.is_empty(),
        "initial General render violations: {:?}",
        report.violations
    );
    assert!(session.last_violations().is_empty());
    assert!(report.committed);
    assert!(report.patch_count() > 0);
    assert_eq!(session.commit_count(), 1);
    assert_eq!(session.backend().total_commits(), 1);

    let tree = session.last_tree().expect("initial render stores tree");
    assert_eq!(session.handle_count(), tree.nodes.len());
    assert_eq!(session.backend().handle_count(), tree.nodes.len());
    assert_eq!(session.backend().live_handle_count(), 0);
    assert_eq!(session.backend().orphan_keys(tree), Vec::new());
    assert_eq!(session.backend().missing_handle_keys(tree), Vec::new());
    assert_eq!(session.backend().verify_handles(tree), Vec::new());

    for id in &expected {
        let metadata = descriptor(*id);
        assert!(
            session.backend().has_handle(metadata.ui_id),
            "missing mounted handle for General setting {}",
            metadata.ui_id
        );
        assert!(
            tree.node_by_key(metadata.ui_id).is_some(),
            "missing laid-out node for General setting {}",
            metadata.ui_id
        );
    }
    assert!(session.backend().has_handle("notch-preview"));
    assert!(session.backend().has_handle("preview-button"));
}

#[test]
fn no_op_revision_produces_zero_patches_and_no_commit() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let expected = general_setting_ids();
    let view = settings_general_view(&model, &motion);
    let mut session = SurfaceSession::new(RecordingBackend::new());

    let first = session.render(1, VIEWPORT, view.clone(), &motion, Some(&expected));
    assert!(first.patch_count() > 0);
    assert!(first.committed);
    let commits = session.commit_count();
    let backend_commits = session.backend().total_commits();
    let handles = session.handle_count();
    let created = session.backend().created_handles().len();

    let same_revision = session.render(1, VIEWPORT, view.clone(), &motion, Some(&expected));
    assert_eq!(same_revision.patch_count(), 0);
    assert!(!same_revision.committed);
    assert_eq!(session.commit_count(), commits);
    assert_eq!(session.backend().total_commits(), backend_commits);
    assert_eq!(session.handle_count(), handles);
    assert_eq!(session.backend().created_handles().len(), created);

    let next_revision = session.render(2, VIEWPORT, view, &motion, Some(&expected));
    assert_eq!(next_revision.patch_count(), 0);
    assert!(!next_revision.committed);
    assert_eq!(session.commit_count(), commits);
    assert_eq!(session.backend().total_commits(), backend_commits);
    assert_eq!(session.handle_count(), handles);
    assert_eq!(session.backend().created_handles().len(), created);
}

#[test]
fn switching_general_media_general_has_clean_handle_lifecycle() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let general_expected = general_setting_ids();
    let media_expected = media_setting_ids();
    let mut session = SurfaceSession::new(RecordingBackend::new());

    let first = session.render(
        1,
        VIEWPORT,
        settings_general_view(&model, &motion),
        &motion,
        Some(&general_expected),
    );
    assert!(
        first.is_clean(),
        "general violations: {:?}",
        first.violations
    );
    let general_handles = session.handle_count();
    let general_tree = session.last_tree().expect("general tree");
    assert_eq!(general_handles, general_tree.nodes.len());
    assert_eq!(session.backend().orphan_keys(general_tree), Vec::new());

    let media = session.render(
        2,
        VIEWPORT,
        settings_media_fixture_view(&model, &motion),
        &motion,
        Some(&media_expected),
    );
    assert!(media.is_clean(), "media violations: {:?}", media.violations);
    assert!(media.committed);
    assert!(media.patch_count() > 0);
    assert_eq!(session.live_handle_count(), 2);
    assert_eq!(session.backend().live_handle_count(), 2);
    assert!(session.backend().has_handle(MEDIA_TIME_KEY));
    assert!(session.backend().has_handle(MEDIA_SYNTH_KEY));
    assert!(!session.backend().has_handle("display"));
    let media_tree = session.last_tree().expect("media tree");
    assert_eq!(session.handle_count(), media_tree.nodes.len());
    assert_eq!(session.backend().orphan_keys(media_tree), Vec::new());
    assert_eq!(
        session.backend().missing_handle_keys(media_tree),
        Vec::new()
    );
    assert_eq!(session.backend().verify_handles(media_tree), Vec::new());
    let created_after_media = session.backend().created_handles().len();
    let removed_after_media = session.backend().removed_handles().len();
    assert!(removed_after_media > 0);

    let back = session.render(
        3,
        VIEWPORT,
        settings_general_view(&model, &motion),
        &motion,
        Some(&general_expected),
    );
    assert!(back.is_clean(), "return violations: {:?}", back.violations);
    assert!(back.committed);
    assert_eq!(session.live_handle_count(), 0);
    assert_eq!(session.backend().live_handle_count(), 0);
    assert_eq!(session.handle_count(), general_handles);
    let back_tree = session.last_tree().expect("general return tree");
    assert_eq!(session.handle_count(), back_tree.nodes.len());
    assert_eq!(session.backend().orphan_keys(back_tree), Vec::new());
    assert_eq!(session.backend().missing_handle_keys(back_tree), Vec::new());
    assert_eq!(session.backend().verify_handles(back_tree), Vec::new());
    assert!(session.backend().created_handles().len() > created_after_media);
    assert!(session.backend().removed_handles().len() > removed_after_media);
    assert_eq!(session.commit_count(), 3);
    assert_eq!(session.live_update_count(), 0);
}

#[test]
fn hundred_live_ticks_update_without_tree_or_commit_work() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let media_expected = media_setting_ids();
    let mut session = SurfaceSession::new(RecordingBackend::new());

    let report = session.render(
        1,
        VIEWPORT,
        settings_media_fixture_view(&model, &motion),
        &motion,
        Some(&media_expected),
    );
    assert!(
        report.is_clean(),
        "media violations: {:?}",
        report.violations
    );
    assert_eq!(session.live_handle_count(), 2);

    let commits = session.commit_count();
    let backend_commits = session.backend().total_commits();
    let handles = session.handle_count();
    let created = session.backend().created_handles().len();
    let removed = session.backend().removed_handles().len();
    let tree_revision = session.last_tree().map(|tree| tree.revision);
    let time_binding = LiveBindingKey::new(MEDIA_TIME_BINDING);
    let synth_binding = LiveBindingKey::new(MEDIA_SYNTH_BINDING);

    for tick in 0..100u32 {
        let applied = if tick % 4 == 0 {
            session.push_live(
                &time_binding,
                LiveValue::Text(format!("0:{:02}", (tick / 4) % 60)),
            )
        } else {
            let phase = tick as f32 * 0.03;
            session.push_live(
                &synth_binding,
                LiveValue::SynthBars([
                    0.5 + 0.4 * phase.sin(),
                    0.6 + 0.3 * phase.cos(),
                    0.4 + 0.2 * phase.sin(),
                ]),
            )
        };
        assert!(applied, "live tick {tick} must apply");
    }

    assert_eq!(session.live_update_count(), 100);
    assert_eq!(session.backend().live_updates().len(), 100);
    assert_eq!(session.commit_count(), commits);
    assert_eq!(session.backend().total_commits(), backend_commits);
    assert_eq!(session.handle_count(), handles);
    assert_eq!(session.backend().created_handles().len(), created);
    assert_eq!(session.backend().removed_handles().len(), removed);
    assert!(session.backend().updated_handles().is_empty());
    assert_eq!(session.last_tree().map(|tree| tree.revision), tree_revision);
    assert_eq!(
        session.last_tree().map(|tree| tree.nodes.len()),
        Some(handles)
    );
    assert!(matches!(
        session
            .backend()
            .live_updates()
            .last()
            .map(|(_, value)| value),
        Some(LiveValue::SynthBars(_))
    ));
}

#[test]
fn notch_compact_to_expanded_diffs_silhouette_and_passes_shoulders_through() {
    let motion = MotionContext::new(false);
    let mut session = SurfaceSession::new(RecordingBackend::new());

    let compact = notch_shell(false, &motion);
    let first = session.render(1, Size::new(260.0, 36.0), compact, &motion, None);
    assert!(
        first.is_clean(),
        "compact violations: {:?}",
        first.violations
    );
    assert_eq!(first.patch_count(), 1);
    assert_eq!(session.handle_count(), 1);

    let expanded = notch_shell(true, &motion);
    let second = session.render(2, Size::new(480.0, 180.0), expanded, &motion, None);
    assert!(
        second.is_clean(),
        "expanded violations: {:?}",
        second.violations
    );
    assert!(second.committed);
    assert!(second.patches.iter().any(|patch| matches!(
        patch,
        Patch::UpdateStyle { key, .. } if key.as_str() == "notch-shell"
    )));
    assert!(second.patches.iter().any(|patch| matches!(
        patch,
        Patch::UpdateFrame { key, .. } if key.as_str() == "notch-shell"
    )));
    assert!(second.patches.iter().any(|patch| matches!(
        patch,
        Patch::AnimateSpring { key, .. } if key.as_str() == "notch-shell"
    )));
    assert!(
        session
            .backend()
            .animations()
            .iter()
            .any(|(key, kind, _)| key.as_str() == "notch-shell" && *kind == MotionKind::NotchEnter)
    );

    assert_eq!(session.hit_test(Point::new(4.0, 4.0)), None);
    assert_eq!(session.hit_test(Point::new(476.0, 4.0)), None);
    assert_eq!(session.hit_test(Point::new(2.0, 178.0)), None);
    assert_eq!(session.hit_test(Point::new(478.0, 178.0)), None);
    assert_eq!(
        session
            .hit_test(Point::new(240.0, 90.0))
            .map(NodeKey::as_str),
        Some("notch-shell")
    );
    assert_eq!(
        session
            .hit_test(Point::new(240.0, 10.0))
            .map(NodeKey::as_str),
        Some("notch-shell")
    );

    let tree = session.last_tree().expect("expanded tree");
    assert_eq!(session.backend().verify_handles(tree), Vec::new());
    assert_eq!(session.backend().orphan_keys(tree), Vec::new());

    session.teardown();
    assert_eq!(session.handle_count(), 0);
    assert_eq!(session.backend().handle_count(), 0);
    assert_eq!(session.backend().live_handle_count(), 0);
    assert_eq!(session.hit_test(Point::new(240.0, 90.0)), None);
    assert!(session.a11y().is_none());
    assert!(
        session
            .backend()
            .removed_handles()
            .iter()
            .any(|key| key.as_str() == "notch-shell")
    );
}

#[test]
fn pure_helpers_cover_notch_path_springs_and_token_colors() {
    let bounds = Rect::new(0.0, 0.0, 480.0, 180.0);
    let dims = NotchShapeDims {
        core_width: 240.0,
        height: 180.0,
        top_corner_radius: 28.0,
        bottom_corner_radius: 32.0,
    };
    let points = notch_cgpath_points(bounds, dims);
    assert!(points.len() >= 32);
    assert!(
        points
            .iter()
            .all(|point| point.x.is_finite() && point.y.is_finite())
    );
    assert!(points.iter().all(|point| {
        point.x >= -0.001 && point.x <= 480.001 && point.y >= -0.001 && point.y <= 180.001
    }));
    assert!(
        points
            .iter()
            .any(|point| (point.x - 120.0).abs() < 0.01 && point.y.abs() < 0.01)
    );
    assert!(
        points
            .iter()
            .any(|point| (point.x - 360.0).abs() < 0.01 && point.y.abs() < 0.01)
    );
    assert!(
        points
            .iter()
            .any(|point| (point.x - 480.0).abs() < 0.01 && (point.y - 28.0).abs() < 0.01)
    );
    assert!(
        points
            .iter()
            .any(|point| point.x.abs() < 0.01 && (point.y - 28.0).abs() < 0.01)
    );
    assert!(notch_cgpath_points(Rect::new(0.0, 0.0, f32::NAN, 10.0), dims).is_empty());

    let shape = Shape::NotchSilhouette(dims);
    assert!(!shape.contains(bounds, Point::new(4.0, 4.0)));
    assert!(!shape.contains(bounds, Point::new(476.0, 4.0)));
    assert!(shape.contains(bounds, Point::new(240.0, 90.0)));

    let spec = MotionKind::NotchEnter.spec(&MotionContext::new(false));
    let ca = spec.ca();
    let values = ca_spring_values(&ca);
    assert_eq!(values[0], 1.0);
    assert!(values[1] > 0.0 && values[2] > 0.0 && values[3] == 0.0);
    let omega = std::f64::consts::TAU / spec.spring.duration;
    assert!((values[1] - omega * omega).abs() < 1e-9);
    assert!((values[2] - 2.0 * (1.0 - spec.spring.bounce) * omega).abs() < 1e-9);

    let reduced = MotionKind::NotchEnter.spec(&MotionContext::new(true));
    assert_eq!(reduced.duration, 0.12);
    let reduced_values = ca_spring_values(&reduced.ca());
    assert!(reduced_values[1] > values[1]);

    let sanitized = ca_spring_values(&CaSpringParams {
        mass: -1.0,
        stiffness: f64::NAN,
        damping: -2.0,
        initial_velocity: f64::INFINITY,
    });
    assert!(sanitized.iter().all(|value| value.is_finite()));
    assert!(sanitized[0] > 0.0 && sanitized[1] > 0.0 && sanitized[2] >= 0.0);

    let dark_bg = TokenTable::for_mode(ThemeMode::Dark).rgba(ColorRole::Background);
    let components = color_components(dark_bg);
    assert!((components[0] - 10.0 / 255.0).abs() < 1e-9);
    assert!((components[1] - 10.0 / 255.0).abs() < 1e-9);
    assert!((components[2] - 10.0 / 255.0).abs() < 1e-9);
    assert!((components[3] - 1.0).abs() < 1e-9);

    let clamped = color_components(Rgba {
        r: 255,
        g: 0,
        b: 0,
        a: 2.0,
    });
    assert_eq!(clamped, [1.0, 0.0, 0.0, 1.0]);
}

#[test]
fn switching_general_media_memory_pages_via_session_leaves_zero_orphans_and_violations() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let mut session = SurfaceSession::new(RecordingBackend::new());
    let page_views: [(
        SettingsTab,
        View,
        Vec<glance_core::settings_registry::SettingId>,
    ); 3] = [
        (
            SettingsTab::General,
            settings_general_view(&model, &motion),
            general_setting_ids(),
        ),
        (
            SettingsTab::MediaAndCalendar,
            settings_media_calendar_view(&model, &motion),
            media_setting_ids(),
        ),
        (
            SettingsTab::MemoryAndPerformance,
            settings_memory_view(&model, &motion),
            page_setting_ids(glance_core::settings_registry::SettingPage::MemoryAndPerformance),
        ),
    ];
    let mut revision = 1u64;
    for _cycle in 0..2 {
        for (tab, view, expected) in &page_views {
            let report = session.render(revision, VIEWPORT, view.clone(), &motion, Some(expected));
            revision += 1;
            assert!(
                report.is_clean(),
                "{tab:?} violations: {:?}",
                report.violations
            );
            let tree = session.last_tree().expect("laid-out tree");
            assert_eq!(session.backend().verify_handles(tree), Vec::new());
            assert_eq!(session.backend().orphan_keys(tree), Vec::new());
            assert_eq!(session.backend().missing_handle_keys(tree), Vec::new());
            assert_eq!(session.handle_count(), tree.nodes.len());
        }
    }
    // Switch back to General through the window view (sidebar + active page).
    for tab in [
        SettingsTab::MemoryAndPerformance,
        SettingsTab::General,
        SettingsTab::MediaAndCalendar,
        SettingsTab::General,
    ] {
        let expected = match tab {
            SettingsTab::General => general_setting_ids(),
            SettingsTab::MediaAndCalendar => media_setting_ids(),
            SettingsTab::MemoryAndPerformance => {
                page_setting_ids(glance_core::settings_registry::SettingPage::MemoryAndPerformance)
            }
        };
        let report = session.render(
            revision,
            VIEWPORT,
            settings_window_view(tab, &model, &motion),
            &motion,
            Some(&expected),
        );
        revision += 1;
        assert!(
            report.is_clean(),
            "window {tab:?} violations: {:?}",
            report.violations
        );
        let tree = session.last_tree().expect("window tree");
        assert_eq!(session.backend().verify_handles(tree), Vec::new());
        assert_eq!(session.backend().orphan_keys(tree), Vec::new());
        assert_eq!(session.backend().missing_handle_keys(tree), Vec::new());
        assert_eq!(session.handle_count(), tree.nodes.len());
    }
    session.teardown();
    assert_eq!(session.handle_count(), 0);
    assert_eq!(session.live_handle_count(), 0);
    assert_eq!(session.backend().handle_count(), 0);
}

#[test]
fn simulate_action_drains_typed_events_in_order() {
    let first = UiActionEvent {
        key: NodeKey::new("auto-switch"),
        action: ActionId::new("setting.auto_switch_display"),
        value: ActionValue::Bool(false),
    };
    let second = UiActionEvent {
        key: NodeKey::new("preview-button"),
        action: ActionId::new("preview-notch"),
        value: ActionValue::Trigger,
    };
    let mut backend = RecordingBackend::new();
    backend.simulate_action(first.clone());
    backend.simulate_action(second.clone());
    let mut session = SurfaceSession::new(backend);
    assert_eq!(session.drain_actions(), vec![first.clone(), second.clone()]);
    assert!(session.drain_actions().is_empty());
    session.backend_mut().simulate_action(first.clone());
    assert_eq!(session.drain_actions(), vec![first]);
}

#[test]
fn hundred_memory_live_ticks_do_not_add_commits_or_patches() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let expected =
        page_setting_ids(glance_core::settings_registry::SettingPage::MemoryAndPerformance);
    let mut session = SurfaceSession::new(RecordingBackend::new());
    let report = session.render(
        1,
        VIEWPORT,
        settings_memory_view(&model, &motion),
        &motion,
        Some(&expected),
    );
    assert!(
        report.is_clean(),
        "memory page violations: {:?}",
        report.violations
    );
    assert_eq!(session.live_handle_count(), 3);
    let tree_before = session.last_tree().expect("memory tree").clone();
    let commits = session.commit_count();
    let backend_commits = session.backend().total_commits();
    let created = session.backend().created_handles().len();
    let removed = session.backend().removed_handles().len();
    let bindings = [
        MEMORY_FOOTPRINT_BINDING,
        MEMORY_GRAPHICS_BINDING,
        MEMORY_RSS_BINDING,
    ];
    for tick in 0..100usize {
        let binding = LiveBindingKey::new(bindings[tick % bindings.len()]);
        let value = LiveValue::Text(format!("{:.1} MB", 18.0 + tick as f32 * 0.25));
        assert!(session.push_live(&binding, value), "live tick {tick}");
    }
    assert_eq!(session.live_update_count(), 100);
    assert_eq!(session.backend().live_updates().len(), 100);
    assert_eq!(session.commit_count(), commits);
    assert_eq!(session.backend().total_commits(), backend_commits);
    assert_eq!(session.backend().created_handles().len(), created);
    assert_eq!(session.backend().removed_handles().len(), removed);
    assert!(session.backend().updated_handles().is_empty());
    let tree_after = session.last_tree().expect("memory tree after live ticks");
    assert_eq!(tree_after, &tree_before);
    assert_eq!(
        Reconciler::diff(Some(&tree_before), tree_after, &motion),
        PatchList::new()
    );
    assert_eq!(session.backend().orphan_keys(tree_after), Vec::new());
    assert_eq!(session.backend().verify_handles(tree_after), Vec::new());
}

#[test]
fn system_appearance_names_resolve_to_the_token_table_in_both_modes() {
    assert_eq!(
        theme_from_appearance_name("NSAppearanceNameDarkAqua"),
        ThemeMode::Dark
    );
    assert_eq!(
        theme_from_appearance_name("NSAppearanceNameAccessibilityHighContrastDarkAqua"),
        ThemeMode::Dark
    );
    assert_eq!(
        theme_from_appearance_name("NSAppearanceNameAqua"),
        ThemeMode::Light
    );
    for role in ColorRole::ALL {
        for mode in ThemeMode::ALL {
            let expected = color_components(TokenTable::for_mode(mode).rgba(role));
            assert_eq!(
                token_color_components(mode, role),
                expected,
                "{mode:?} {role:?} must resolve from the one token table"
            );
        }
    }
    assert_ne!(
        token_color_components(ThemeMode::Dark, ColorRole::Ink),
        token_color_components(ThemeMode::Light, ColorRole::Ink)
    );
    assert_ne!(
        token_color_components(ThemeMode::Dark, ColorRole::Surface),
        token_color_components(ThemeMode::Light, ColorRole::Surface)
    );
}
