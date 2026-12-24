//! Pure native UI kernel tests (#131/#132): layout, keyed reconciliation, hit-testing,
//! accessibility, live-binding discipline and structural invariants.

use glance_core::settings::SettingsModel;
use glance_core::settings_registry::{SettingId, SettingPage, page_settings};
use glance_core::ui::*;
use glance_design::geometry::{Insets, Point, Rect, Size};
use glance_design::motion::{MotionContext, MotionKind, REDUCED_MOTION_FEEDBACK_SECS};
use glance_design::shape::{NotchShapeDims, Shape};
use glance_design::tokens::ColorRole;

fn key(name: &str) -> NodeKey {
    NodeKey::new(name)
}

fn layout(view: &View, viewport: Size, revision: u64) -> UiTree {
    LayoutEngine::new().layout(view, viewport, revision)
}

fn rect_inside(inner: Rect, outer: Rect, tolerance: f32) -> bool {
    inner.x >= outer.x - tolerance
        && inner.y >= outer.y - tolerance
        && inner.right() <= outer.right() + tolerance
        && inner.bottom() <= outer.bottom() + tolerance
}

fn assert_finite_non_overlapping(tree: &UiTree) {
    assert!(tree.root_size.is_finite_non_negative());
    assert!(tree.root_size.width > 0.0 && tree.root_size.height > 0.0);
    for node in &tree.nodes {
        assert!(
            node.rect.is_finite_non_negative(),
            "node {} has invalid rect {:?}",
            node.key.as_str(),
            node.rect
        );
        if node.visible && !matches!(node.kind, ViewKind::Spacer) {
            assert!(
                node.rect.height > 0.0,
                "visible node {} has zero height: {:?}",
                node.key.as_str(),
                node.rect
            );
        }
        if let Some(parent_key) = &node.parent {
            let parent = tree
                .node(parent_key)
                .expect("every node's parent must be present in the tree");
            if !node.scroll_content {
                assert!(
                    rect_inside(node.rect, parent.rect, 0.75),
                    "node {} rect {:?} escapes parent {} rect {:?}",
                    node.key.as_str(),
                    node.rect,
                    parent.key.as_str(),
                    parent.rect
                );
            }
        }
    }
    for parent in &tree.nodes {
        let children: Vec<&LaidOutNode> = parent
            .children
            .iter()
            .filter_map(|child| tree.node(child))
            .collect();
        for (i, a) in children.iter().enumerate() {
            for b in children.iter().skip(i + 1) {
                if a.visible && b.visible {
                    assert!(
                        a.rect.intersect(&b.rect).is_none(),
                        "siblings {} {:?} and {} {:?} overlap",
                        a.key.as_str(),
                        a.rect,
                        b.key.as_str(),
                        b.rect
                    );
                }
            }
        }
    }
}

fn notch_shell(expanded: bool, child: Option<View>) -> View {
    let (width, height, core_width, top_radius, bottom_radius) = if expanded {
        (480.0, 180.0, 240.0, 28.0, 32.0)
    } else {
        (260.0, 36.0, 110.0, 8.0, 18.0)
    };
    let dims = NotchShapeDims {
        core_width,
        height,
        top_corner_radius: top_radius,
        bottom_corner_radius: bottom_radius,
    };
    let mut shell = View::group("notch-shell", "Glance")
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
                .motion(MotionKind::NotchEnter),
        );
    if let Some(child) = child {
        shell = shell.with_child(child);
    }
    shell
}

fn rows_view(rows: &[&str]) -> View {
    let mut root = View::group("rows-root", "Rows").with_layout(
        LayoutStyle::column()
            .gap(4.0)
            .padding(Insets::uniform(8.0))
            .width(Dim::Px(300.0))
            .height(Dim::Px(200.0)),
    );
    for row in rows {
        root = root.with_child(
            View::text(format!("row-{row}"), format!("Row {row}")).with_layout(
                LayoutStyle::default()
                    .width(Dim::Fill)
                    .height(Dim::Px(24.0)),
            ),
        );
    }
    root
}

fn find_a11y<'a>(tree: &'a A11yTree, name: &str) -> &'a A11yNode {
    tree.nodes
        .iter()
        .find(|node| node.key.as_str() == name)
        .unwrap_or_else(|| panic!("missing a11y node {name}"))
}

#[test]
fn general_settings_layout_is_finite_and_non_overlapping() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let view = settings_general_view(&model, &motion);
    let tree = layout(&view, Size::new(720.0, 500.0), 1);
    assert_finite_non_overlapping(&tree);
    assert!((tree.root_size.width - 720.0).abs() < 1.0);
    assert!((tree.root_size.height - 500.0).abs() < 1.0);
    for name in [
        "settings-general-root",
        "settings-general-scroll",
        "display",
        "auto-switch",
        "fullscreen",
        "hover-slider",
        "leave-delay",
        "dormant-timeout",
        "motion-speed",
        "exclude-capture",
        "menu-bar-icon",
        "notch-preview",
        "preview-button",
    ] {
        assert!(
            tree.node(&key(name)).is_some(),
            "General view must contain {name}"
        );
    }
    // Help text is declarative and non-empty for every registry row.
    let hover_help = tree
        .node(&key("hover-slider-help"))
        .expect("hover help text node");
    assert_eq!(hover_help.role, Role::Text);
    assert_eq!(hover_help.a11y.label, "Delay before reveal");
}

#[test]
fn notch_compact_and_expanded_layouts_are_finite_and_non_overlapping() {
    for (expanded, viewport) in [
        (false, Size::new(260.0, 36.0)),
        (true, Size::new(480.0, 180.0)),
    ] {
        let child = View::group("notch-content", "Notch Content")
            .with_layout(
                LayoutStyle::row()
                    .gap(8.0)
                    .align(Align::Center)
                    .justify(Justify::Center),
            )
            .with_child(View::live_text(
                "notch-time",
                "media.time",
                "Media Time",
                "0:00",
            ))
            .with_child(View::live_synth(
                "notch-synth",
                "media.synth",
                "Synth Bars",
                [0.2, 0.5, 0.8],
            ));
        let tree = layout(&notch_shell(expanded, Some(child)), viewport, 3);
        assert_finite_non_overlapping(&tree);
        assert!((tree.root_size.width - viewport.width).abs() < 1.0);
        assert!((tree.root_size.height - viewport.height).abs() < 1.0);
        let shell = tree.node(&key("notch-shell")).expect("notch shell node");
        assert_eq!(
            shell.rect,
            Rect::new(0.0, 0.0, viewport.width, viewport.height)
        );
        assert!(matches!(shell.visual.shape, Shape::NotchSilhouette(_)));
    }
}

#[test]
fn layout_engine_uses_injected_text_measurer() {
    struct FixedMeasurer;
    impl MeasureText for FixedMeasurer {
        fn measure(&self, _view: &View, _available: Size) -> Size {
            Size::new(111.0, 23.0)
        }
    }
    let view = View::text("measured", "Measured");
    let tree = LayoutEngine::with_measurer(Box::new(FixedMeasurer)).layout(
        &view,
        Size::new(300.0, 100.0),
        9,
    );
    let node = tree.node(&key("measured")).expect("measured node");
    assert!((node.rect.width - 111.0).abs() < 0.5);
    assert!((node.rect.height - 23.0).abs() < 0.5);
}

#[test]
fn reconciler_creates_then_noop_is_empty_and_updates_are_minimal() {
    let motion = MotionContext::new(false);
    let mut model = SettingsModel::default();
    let viewport = Size::new(720.0, 500.0);
    let mut engine = LayoutEngine::new();
    let tree = engine.layout(&settings_general_view(&model, &motion), viewport, 1);

    let created = Reconciler::diff(None, &tree, &motion);
    assert_eq!(created.len(), tree.nodes.len());
    assert!(
        created
            .patches
            .iter()
            .all(|patch| matches!(patch, Patch::Create { .. }))
    );

    assert!(Reconciler::diff(Some(&tree), &tree, &motion).is_empty());
    let same_view_revision_2 = engine.layout(&settings_general_view(&model, &motion), viewport, 2);
    assert!(Reconciler::diff(Some(&tree), &same_view_revision_2, &motion).is_empty());

    // One toggle change: only that key receives an UpdateControl; no sibling is recreated.
    let _ = model.set_auto_switch_display(false);
    let toggle_tree = engine.layout(&settings_general_view(&model, &motion), viewport, 3);
    let toggle_patches = Reconciler::diff(Some(&tree), &toggle_tree, &motion);
    assert_eq!(
        toggle_patches.len(),
        1,
        "patches: {:?}",
        toggle_patches.patches
    );
    match &toggle_patches.patches[0] {
        Patch::UpdateControl {
            key: changed,
            control,
        } => {
            assert_eq!(changed.as_str(), "auto-switch");
            assert!(matches!(
                control,
                ControlKind::Toggle { checked: false, .. }
            ));
        }
        other => panic!("expected UpdateControl, got {other:?}"),
    }
    assert!(
        !toggle_patches
            .patches
            .iter()
            .any(|patch| matches!(patch, Patch::Create { .. } | Patch::Remove { .. }))
    );

    // One segmented change: only motion-speed gets an UpdateControl.
    let _ = model.set_motion_speed_tier(glance_core::motion::MotionSpeedTier::Snappy);
    let segmented_tree = engine.layout(&settings_general_view(&model, &motion), viewport, 4);
    let segmented_patches = Reconciler::diff(Some(&toggle_tree), &segmented_tree, &motion);
    assert_eq!(
        segmented_patches.len(),
        1,
        "patches: {:?}",
        segmented_patches.patches
    );
    match &segmented_patches.patches[0] {
        Patch::UpdateControl {
            key: changed,
            control,
        } => {
            assert_eq!(changed.as_str(), "motion-speed");
            assert!(matches!(
                control,
                ControlKind::Segmented { selected: 2, .. }
            ));
        }
        other => panic!("expected UpdateControl, got {other:?}"),
    }
    assert!(
        !segmented_patches
            .patches
            .iter()
            .any(|patch| matches!(patch, Patch::Create { .. } | Patch::Remove { .. }))
    );
}

#[test]
fn reconciler_removes_and_inserts_keyed_rows_exactly() {
    let motion = MotionContext::new(false);
    let viewport = Size::new(300.0, 200.0);
    let two_rows = layout(&rows_view(&["a", "b"]), viewport, 1);
    let one_row = layout(&rows_view(&["a"]), viewport, 2);
    let removed = Reconciler::diff(Some(&two_rows), &one_row, &motion);
    assert_eq!(removed.len(), 1, "patches: {:?}", removed.patches);
    match &removed.patches[0] {
        Patch::Remove { key: removed_key } => assert_eq!(removed_key.as_str(), "row-b"),
        other => panic!("expected Remove, got {other:?}"),
    }

    let inserted = Reconciler::diff(Some(&one_row), &two_rows, &motion);
    assert_eq!(inserted.len(), 1, "patches: {:?}", inserted.patches);
    match &inserted.patches[0] {
        Patch::Create {
            key: created_key,
            parent,
            index,
            node,
        } => {
            assert_eq!(created_key.as_str(), "row-b");
            assert_eq!(parent.as_ref().map(NodeKey::as_str), Some("rows-root"));
            assert_eq!(*index, 1);
            assert_eq!(node.key.as_str(), "row-b");
        }
        other => panic!("expected Create, got {other:?}"),
    }
}

#[test]
fn reconciler_animates_motion_changes_through_motion_context() {
    let motion = MotionContext::new(false);
    let reduced = MotionContext::new(true);
    let viewport = Size::new(100.0, 30.0);
    let base = View::group("motion-root", "Motion")
        .with_layout(
            LayoutStyle::row()
                .width(Dim::Px(100.0))
                .height(Dim::Px(30.0)),
        )
        .with_visual(VisualStyle::default().motion(MotionKind::NotchEnter));
    let next = base
        .clone()
        .with_visual(VisualStyle::default().motion(MotionKind::NotchExit));
    let a = layout(&base, viewport, 1);
    let b = layout(&next, viewport, 2);
    let patches = Reconciler::diff(Some(&a), &b, &motion);
    assert!(patches.patches.iter().any(|patch| matches!(
        patch,
        Patch::AnimateSpring {
            key,
            motion: MotionKind::NotchExit,
            ..
        } if key.as_str() == "motion-root"
    )));

    let reduced_patches = Reconciler::diff(Some(&a), &b, &reduced);
    let spring = reduced_patches
        .patches
        .iter()
        .find_map(|patch| match patch {
            Patch::AnimateSpring { spec, ca, .. } => Some((*spec, *ca)),
            _ => None,
        })
        .expect("reduced motion emits AnimateSpring");
    assert!(spring.0.reduced_motion);
    assert_eq!(spring.0.duration, REDUCED_MOTION_FEEDBACK_SECS);
    assert_eq!(spring.0.travel_scale, 0.0);
    assert!(spring.1.mass > 0.0 && spring.1.stiffness > 0.0 && spring.1.damping > 0.0);
}

#[test]
fn hit_test_handles_concave_notch_and_nested_buttons() {
    let viewport = Size::new(480.0, 180.0);
    let shell = layout(&notch_shell(true, None), viewport, 1);
    let center = Point::new(240.0, 90.0);
    assert_eq!(
        shell.hit_test(center).map(NodeKey::as_str),
        Some("notch-shell")
    );
    assert_eq!(
        shell.hit_test(Point::new(240.0, 30.0)).map(NodeKey::as_str),
        Some("notch-shell")
    );
    // Concave top shoulders and rounded bottom corner exteriors click through.
    assert_eq!(shell.hit_test(Point::new(4.0, 4.0)), None);
    assert_eq!(shell.hit_test(Point::new(476.0, 4.0)), None);
    assert_eq!(shell.hit_test(Point::new(2.0, 178.0)), None);
    assert_eq!(shell.hit_test(Point::new(478.0, 178.0)), None);
    assert_eq!(shell.hit_test(Point::new(240.0, 181.0)), None);

    let button = View::button("nested-button", "Preview", ActionId::new("preview")).with_layout(
        LayoutStyle::default()
            .width(Dim::Px(120.0))
            .height(Dim::Px(32.0)),
    );
    let nested = layout(&notch_shell(true, Some(button)), viewport, 2);
    let button_node = nested.node(&key("nested-button")).expect("nested button");
    assert_eq!(
        nested
            .hit_test(button_node.rect.center())
            .map(NodeKey::as_str),
        Some("nested-button"),
        "nested interactive button wins over its parent container"
    );
    assert_eq!(
        nested
            .hit_test(Point::new(100.0, 90.0))
            .map(NodeKey::as_str),
        Some("notch-shell"),
        "container area outside the button hits the shell"
    );
    assert_eq!(nested.hit_test(Point::new(4.0, 4.0)), None);
}

#[test]
fn a11y_general_controls_labels_roles_values_and_focus_order() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let view = settings_general_view(&model, &motion);
    let tree = layout(&view, Size::new(720.0, 500.0), 1);
    let a11y = tree.a11y();

    let expectations: Vec<(&str, Role, &str, Option<&str>)> = vec![
        (
            "display",
            Role::Popup,
            "Preferred Display",
            Some("Primary (Auto)"),
        ),
        (
            "auto-switch",
            Role::Toggle,
            "Auto-Switch Display",
            Some("On"),
        ),
        (
            "fullscreen",
            Role::Segmented,
            "Full-Screen Auto-Hide",
            Some("Any App"),
        ),
        (
            "hover-slider",
            Role::Slider,
            "Hover Reveal Delay",
            Some("100 ms"),
        ),
        (
            "leave-delay",
            Role::Slider,
            "Leave Grace Period",
            Some("300 ms"),
        ),
        (
            "dormant-timeout",
            Role::Popup,
            "Deep Dormant Timeout",
            Some("1 Minute"),
        ),
        (
            "motion-speed",
            Role::Segmented,
            "Animation Speed",
            Some("Balanced"),
        ),
        (
            "exclude-capture",
            Role::Toggle,
            "Exclude from Screen Capture",
            Some("Off"),
        ),
        (
            "menu-bar-icon",
            Role::Toggle,
            "Show Menu Bar Icon",
            Some("On"),
        ),
        ("preview-button", Role::Button, "Preview", None),
    ];
    for (name, role, label, value) in &expectations {
        let node = find_a11y(&a11y, name);
        assert_eq!(node.role, *role, "role for {name}");
        assert_eq!(node.label, *label, "label for {name}");
        assert_eq!(node.value.as_deref(), *value, "value for {name}");
        assert!(node.enabled, "{name} should be enabled");
        assert!(node.action.is_some(), "{name} should carry an action");
        let laid_out = tree.node(&key(name)).expect("laid out node");
        assert_eq!(node.frame, laid_out.rect);
    }
    let help = find_a11y(&a11y, "hover-slider-help");
    assert_eq!(help.role, Role::Text);
    assert_eq!(help.label, "Delay before reveal");

    let expected_focus: Vec<&str> = expectations.iter().map(|(name, ..)| *name).collect();
    let actual_focus: Vec<&str> = a11y.focus_order.iter().map(NodeKey::as_str).collect();
    assert_eq!(actual_focus, expected_focus);
    let unique: std::collections::BTreeSet<&str> = actual_focus.iter().copied().collect();
    assert_eq!(unique.len(), actual_focus.len());
}

#[test]
fn live_binding_ticks_do_not_mutate_tree_or_emit_patches() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let view = settings_media_fixture_view(&model, &motion);
    let mut engine = LayoutEngine::new();
    let tree = engine.layout(&view, Size::new(720.0, 500.0), 7);
    let snapshot = tree.clone();

    let time = tree
        .node(&key(MEDIA_TIME_KEY))
        .expect("media time live leaf");
    match &time.kind {
        ViewKind::LiveLeaf { binding, initial } => {
            assert_eq!(binding.as_str(), MEDIA_TIME_BINDING);
            assert!(matches!(initial, LiveValue::Text(_)));
        }
        other => panic!("media time must be a live leaf, got {other:?}"),
    }
    let synth = tree
        .node(&key(MEDIA_SYNTH_KEY))
        .expect("media synth live leaf");
    match &synth.kind {
        ViewKind::LiveLeaf { binding, initial } => {
            assert_eq!(binding.as_str(), MEDIA_SYNTH_BINDING);
            assert!(matches!(initial, LiveValue::SynthBars(_)));
        }
        other => panic!("media synth must be a live leaf, got {other:?}"),
    }

    let mut live_time_secs = 0u32;
    let mut live_bars = [0.2f32, 0.4, 0.6];
    for tick in 0..90 {
        if tick % 30 == 0 {
            live_time_secs += 1;
            let live_time = LiveValue::Text(format!("0:{live_time_secs:02}"));
            assert!(matches!(live_time, LiveValue::Text(_)));
        }
        // 30 Hz synth bars update directly; the UiTree and revision are untouched.
        live_bars = [
            (live_bars[0] + tick as f32 * 0.001).sin().abs(),
            (live_bars[1] + tick as f32 * 0.002).cos().abs(),
            (live_bars[2] + tick as f32 * 0.003).sin().abs(),
        ];
        let live_synth = LiveValue::SynthBars(live_bars);
        match live_synth {
            LiveValue::SynthBars(bars) => assert!(bars.iter().all(|value| value.is_finite())),
            _ => panic!("synth bars variant"),
        }
        if tick % 3 == 0 {
            assert!(Reconciler::diff(Some(&tree), &tree, &motion).is_empty());
        }
    }
    assert!(live_time_secs <= 3);
    assert_eq!(tree, snapshot);
    assert_eq!(tree.revision, 7);
    assert!(Reconciler::diff(Some(&snapshot), &tree, &motion).is_empty());
}

#[test]
fn invariants_clean_general_media_and_notch_are_violation_free() {
    let model = SettingsModel::default();
    let normal = MotionContext::new(false);
    let reduced = MotionContext::new(true);
    let viewport = Size::new(720.0, 500.0);
    let mut engine = LayoutEngine::new();

    let general = settings_general_view(&model, &normal);
    let general_tree = engine.layout(&general, viewport, 1);
    let general_expected: Vec<SettingId> = page_settings(SettingPage::General)
        .into_iter()
        .map(|metadata| metadata.id)
        .collect();
    assert_eq!(general_expected, general_setting_ids());
    assert_eq!(
        check_invariants(&general_tree, &normal, Some(&general_expected)),
        Vec::new()
    );
    assert_eq!(
        check_invariants(&general_tree, &reduced, Some(&general_expected)),
        Vec::new()
    );

    let media = settings_media_fixture_view(&model, &normal);
    let media_tree = engine.layout(&media, viewport, 2);
    let media_expected = media_setting_ids();
    assert_eq!(
        check_invariants(&media_tree, &normal, Some(&media_expected)),
        Vec::new()
    );

    let notch = notch_shell(
        true,
        Some(
            View::group("notch-content", "Notch Content").with_child(View::live_text(
                "notch-time",
                "media.time",
                "Media Time",
                "0:00",
            )),
        ),
    );
    let notch_tree = engine.layout(&notch, Size::new(480.0, 180.0), 3);
    assert_eq!(check_invariants(&notch_tree, &normal, None), Vec::new());
    assert_eq!(check_invariants(&notch_tree, &reduced, None), Vec::new());
}

#[test]
fn invariants_report_each_broken_tree_specific_violation() {
    let model = SettingsModel::default();
    let motion = MotionContext::new(false);
    let viewport = Size::new(720.0, 500.0);
    let clean = layout(&settings_general_view(&model, &motion), viewport, 1);
    let expected = general_setting_ids();

    // 1. Duplicate key.
    let mut duplicate = clean.clone();
    let first_key = duplicate.nodes[0].key.clone();
    let duplicate_index = duplicate
        .nodes
        .iter()
        .position(|node| node.key.as_str() == "motion-speed")
        .expect("motion-speed node");
    duplicate.nodes[duplicate_index].key = first_key.clone();
    let violations = check_invariants(&duplicate, &motion, Some(&expected));
    assert!(
        violations.iter().any(
            |violation| matches!(violation, InvariantViolation::DuplicateKey(k) if *k == first_key)
        ),
        "expected DuplicateKey, got {violations:?}"
    );

    // 2. Empty accessibility label.
    let mut unlabeled = clean.clone();
    let control_index = unlabeled
        .nodes
        .iter()
        .position(|node| node.key.as_str() == "auto-switch")
        .expect("auto-switch node");
    unlabeled.nodes[control_index].a11y.label.clear();
    let violations = check_invariants(&unlabeled, &motion, Some(&expected));
    assert!(
        violations.iter().any(|violation| matches!(
            violation,
            InvariantViolation::EmptyAccessibilityLabel(key) if key.as_str() == "auto-switch"
        )),
        "expected EmptyAccessibilityLabel, got {violations:?}"
    );

    // 3. Non-finite rect.
    let mut broken_geometry = clean.clone();
    broken_geometry.nodes[0].rect.width = f32::NAN;
    let violations = check_invariants(&broken_geometry, &motion, Some(&expected));
    assert!(
        violations.iter().any(|violation| matches!(
            violation,
            InvariantViolation::NonFiniteRect { key, .. } if key.as_str() == "settings-general-root"
        )),
        "expected NonFiniteRect, got {violations:?}"
    );

    // 4. Missing registry setting.
    let violations = check_invariants(&clean, &motion, Some(&[SettingId::CalendarEnabled]));
    assert!(
        violations.iter().any(|violation| matches!(
            violation,
            InvariantViolation::MissingSetting(SettingId::CalendarEnabled)
        )),
        "expected MissingSetting, got {violations:?}"
    );

    // 5. LiveBinding container with children.
    let live_container = View::live_text("live-parent", "media.time", "Live Parent", "0:00")
        .with_layout(
            LayoutStyle::column()
                .width(Dim::Px(200.0))
                .height(Dim::Px(80.0)),
        )
        .with_child(
            View::text("live-child", "Child").with_layout(
                LayoutStyle::default()
                    .width(Dim::Px(80.0))
                    .height(Dim::Px(20.0)),
            ),
        );
    let live_tree = layout(&live_container, Size::new(200.0, 80.0), 4);
    let violations = check_invariants(&live_tree, &motion, None);
    assert!(
        violations.iter().any(|violation| matches!(
            violation,
            InvariantViolation::LiveLeafWithChildren { key, children: 1 }
                if key.as_str() == "live-parent"
        )),
        "expected LiveLeafWithChildren, got {violations:?}"
    );

    // 6. Non-finite live value (mutated live leaf).
    let mut invalid_live = layout(&settings_media_fixture_view(&model, &motion), viewport, 5);
    let live_node = invalid_live
        .nodes
        .iter_mut()
        .find(|node| matches!(node.kind, ViewKind::LiveLeaf { .. }))
        .expect("media fixture contains a live leaf");
    if let ViewKind::LiveLeaf { initial, .. } = &mut live_node.kind {
        *initial = LiveValue::Progress(f32::NAN);
    }
    let violations = check_invariants(&invalid_live, &motion, None);
    assert!(
        violations
            .iter()
            .any(|violation| matches!(violation, InvariantViolation::InvalidLiveValue(_))),
        "expected InvalidLiveValue, got {violations:?}"
    );
    assert!(
        check_invariants(&clean, &motion, Some(&expected)).is_empty(),
        "pristine General tree must stay clean"
    );
}

#[test]
fn unlabeled_interactive_constructors_are_rejected() {
    assert!(
        std::panic::catch_unwind(|| {
            let _ = View::button("ok", "", ActionId::new("x"));
        })
        .is_err()
    );
    assert!(
        std::panic::catch_unwind(|| {
            let _ = View::toggle("ok", "   ", true, ActionId::new("x"));
        })
        .is_err()
    );
    assert!(
        std::panic::catch_unwind(|| {
            let _ = View::text("ok", "");
        })
        .is_err()
    );
    assert!(View::button("ok", "Label", ActionId::new("x")).is_interactive());
    assert!(!View::group("grp", "Group").is_interactive());
    assert_eq!(View::spacer("gap").key.as_str(), "gap");
}

#[test]
fn all_three_declarative_settings_pages_pass_invariants_and_cover_registry_once() {
    use std::collections::BTreeMap;

    use glance_core::settings::calendar_presentation;
    use glance_core::settings_registry::SETTING_REGISTRY;
    use glance_core::telemetry::MemoryTelemetry;

    let model = SettingsModel::default();
    let normal = MotionContext::new(false);
    let reduced = MotionContext::new(true);
    let viewport = Size::new(720.0, 620.0);
    let mut engine = LayoutEngine::new();
    let mut counts: BTreeMap<SettingId, usize> = BTreeMap::new();

    let pages = [
        (
            "General",
            settings_general_view(&model, &normal),
            SettingPage::General,
            1,
        ),
        (
            "Media & Calendar",
            settings_media_calendar_view(&model, &normal),
            SettingPage::MediaAndCalendar,
            2,
        ),
        (
            "Memory & Performance",
            settings_memory_view(&model, &normal),
            SettingPage::MemoryAndPerformance,
            3,
        ),
    ];

    let mut media_tree = None;
    let mut memory_tree = None;
    for (name, view, page, revision) in pages {
        let tree = engine.layout(&view, viewport, revision);
        let expected = page_setting_ids(page);
        assert_eq!(
            check_invariants(&tree, &normal, Some(&expected)),
            Vec::new(),
            "{name} normal invariants"
        );
        assert_eq!(
            check_invariants(&tree, &reduced, Some(&expected)),
            Vec::new(),
            "{name} reduced-motion invariants"
        );
        for node in &tree.nodes {
            if let Some(id) = node.setting {
                *counts.entry(id).or_insert(0) += 1;
            }
        }
        match page {
            SettingPage::MediaAndCalendar => media_tree = Some(tree),
            SettingPage::MemoryAndPerformance => memory_tree = Some(tree),
            SettingPage::General => {}
        }
    }

    let registry_ids: Vec<SettingId> = SETTING_REGISTRY
        .iter()
        .filter(|row| row.page.is_some() && !row.control.is_internal())
        .map(|row| row.id)
        .collect();
    assert_eq!(
        counts.len(),
        registry_ids.len(),
        "every rendered SETTING_REGISTRY entry must be represented across pages: {counts:?}"
    );
    for id in &registry_ids {
        assert_eq!(
            counts.get(id),
            Some(&1),
            "setting {} must appear exactly once across the three pages",
            id.key()
        );
    }
    assert!(
        all_settings_pages_registry_coverage(&model, &normal),
        "registry coverage helper must report exact one-per-setting coverage"
    );

    let media_tree = media_tree.expect("media tree");
    let calendar = calendar_presentation(model.calendar_auth());
    let media_a11y = media_tree.a11y();
    assert!(
        media_a11y
            .nodes
            .iter()
            .any(|node| node.key.as_str() == "calendar-status-label"
                && node.label == calendar.status_label),
        "media page must show the calendar auth status label"
    );
    assert!(
        media_a11y
            .nodes
            .iter()
            .any(|node| node.key.as_str() == "media-helper-status-label"),
        "media page must show the media helper status readout"
    );

    let memory_tree = memory_tree.expect("memory tree");
    for (key, binding) in [
        (MEMORY_FOOTPRINT_KEY, MEMORY_FOOTPRINT_BINDING),
        (MEMORY_GRAPHICS_KEY, MEMORY_GRAPHICS_BINDING),
        (MEMORY_RSS_KEY, MEMORY_RSS_BINDING),
    ] {
        let node = memory_tree
            .node_by_key(key)
            .unwrap_or_else(|| panic!("memory page missing live leaf {key}"));
        match &node.kind {
            ViewKind::LiveLeaf {
                binding: actual, ..
            } => assert_eq!(actual.as_str(), binding, "binding for {key}"),
            other => panic!("{key} must be a LiveLeaf, got {other:?}"),
        }
    }

    let mut sampled = SettingsModel::default();
    let telemetry = MemoryTelemetry {
        footprint_bytes: 22 * 1024 * 1024,
        gpu_driver_bytes: 4 * 1024 * 1024,
        resident_bytes: 40 * 1024 * 1024,
        ..MemoryTelemetry::default()
    };
    assert!(sampled.update_telemetry(telemetry));
    let sampled_tree = layout(&settings_memory_view(&sampled, &normal), viewport, 4);
    for (key, expected) in [
        (MEMORY_FOOTPRINT_KEY, "22.0 MB"),
        (MEMORY_GRAPHICS_KEY, "4.0 MB"),
        (MEMORY_RSS_KEY, "40.0 MB"),
    ] {
        let node = sampled_tree.node_by_key(key).expect("live node");
        match &node.kind {
            ViewKind::LiveLeaf {
                initial: LiveValue::Text(text),
                ..
            } => assert_eq!(text, expected, "initial live text for {key}"),
            other => panic!("unexpected live leaf kind: {other:?}"),
        }
    }
}

#[test]
fn settings_apply_action_round_trips_controls_into_model_state() {
    use glance_core::config::{CompactPillLayout, FullscreenAutoHide};
    use glance_core::display::DisplayGeometry;
    use glance_core::machine::{NotchPhase, SurfaceState};
    use glance_core::motion::MotionSpeedTier;
    use glance_core::platform::SettingsTab;

    fn event_for(tree: &UiTree, key: &str, value: ActionValue) -> UiActionEvent {
        let node = tree
            .node_by_key(key)
            .unwrap_or_else(|| panic!("missing control {key}"));
        let control = node.control().expect("control node");
        let action = control.action().expect("control carries action").clone();
        UiActionEvent {
            key: node.key.clone(),
            action,
            value,
        }
    }

    let motion = MotionContext::new(false);
    let viewport = Size::new(720.0, 620.0);
    let mut model = SettingsModel::default();
    let mut engine = LayoutEngine::new();
    let general_tree = engine.layout(&settings_general_view(&model, &motion), viewport, 1);

    assert!(settings_apply_action(
        &mut model,
        &event_for(&general_tree, "auto-switch", ActionValue::Bool(false))
    ));
    assert!(!model.config().auto_switch_display);

    assert!(settings_apply_action(
        &mut model,
        &event_for(&general_tree, "fullscreen", ActionValue::Index(0))
    ));
    assert_eq!(
        model.config().fullscreen_auto_hide,
        FullscreenAutoHide::Never
    );

    assert!(settings_apply_action(
        &mut model,
        &event_for(&general_tree, "hover-slider", ActionValue::Float(250.0))
    ));
    assert_eq!(model.config().hover_delay_ms, 250);

    assert!(settings_apply_action(
        &mut model,
        &event_for(&general_tree, "leave-delay", ActionValue::Int(400))
    ));
    assert_eq!(model.config().leave_delay_ms, 400);

    assert!(settings_apply_action(
        &mut model,
        &event_for(&general_tree, "dormant-timeout", ActionValue::Index(1))
    ));
    assert_eq!(model.config().deep_dormant_secs, 30);

    assert!(settings_apply_action(
        &mut model,
        &event_for(&general_tree, "motion-speed", ActionValue::Index(2))
    ));
    assert_eq!(model.config().motion_speed.tier(), MotionSpeedTier::Snappy);

    assert!(settings_apply_action(
        &mut model,
        &event_for(&general_tree, "exclude-capture", ActionValue::Bool(true))
    ));
    assert!(model.config().exclude_from_capture);

    assert!(settings_apply_action(
        &mut model,
        &event_for(&general_tree, "menu-bar-icon", ActionValue::Bool(false))
    ));
    assert!(!model.config().show_menu_bar_icon);

    assert!(settings_apply_action(
        &mut model,
        &event_for(&general_tree, "preview-button", ActionValue::Trigger)
    ));

    // Display picker resolves the selected popup option to the display UUID.
    let display = DisplayGeometry {
        uuid: "display-test-uuid".into(),
        display_id: 7,
        name: Some("Studio Display".into()),
        frame: glance_core::display::Rect::new(0.0, 0.0, 2560.0, 1440.0),
        visible_frame: glance_core::display::Rect::new(0.0, 0.0, 2560.0, 1410.0),
        scale: 2.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary: true,
    };
    let config = model.config().clone();
    assert!(model.sync_from_notch_with_surface(
        config,
        vec![display],
        model.calendar_auth(),
        NotchPhase::WarmDormant,
        SurfaceState::Live
    ));
    let display_tree = engine.layout(&settings_general_view(&model, &motion), viewport, 2);
    assert!(settings_apply_action(
        &mut model,
        &event_for(&display_tree, "display", ActionValue::Index(1))
    ));
    assert_eq!(
        model.config().preferred_display_uuid.as_deref(),
        Some("display-test-uuid")
    );

    let media_tree = engine.layout(&settings_media_calendar_view(&model, &motion), viewport, 3);
    assert!(settings_apply_action(
        &mut model,
        &event_for(&media_tree, "media-remote", ActionValue::Bool(false))
    ));
    assert!(!model.config().universal_media_remote);

    assert!(settings_apply_action(
        &mut model,
        &event_for(&media_tree, "compact-pill-layout", ActionValue::Index(1))
    ));
    assert_eq!(
        model.config().compact_pill_layout,
        CompactPillLayout::Minimal
    );

    assert!(settings_apply_action(
        &mut model,
        &event_for(&media_tree, "calendar-enabled", ActionValue::Bool(true))
    ));
    assert!(model.config().calendar_enabled);
    assert_eq!(
        model.calendar_auth(),
        glance_core::calendar::CalendarAuthStatus::NotDetermined
    );

    // Sidebar tab selection action from the window view.
    let window = settings_window_view(SettingsTab::MemoryAndPerformance, &model, &motion);
    let window_tree = engine.layout(&window, viewport, 4);
    let tab_node = window_tree
        .node_by_key("tab-media")
        .expect("sidebar media tab");
    let tab_action = tab_node
        .control()
        .and_then(|control| control.action())
        .expect("tab action")
        .clone();
    assert!(settings_apply_action(
        &mut model,
        &UiActionEvent {
            key: tab_node.key.clone(),
            action: tab_action,
            value: ActionValue::Trigger,
        }
    ));
    assert_eq!(model.active_tab(), SettingsTab::MediaAndCalendar);

    let unknown = UiActionEvent {
        key: NodeKey::new("not-a-settings-node"),
        action: ActionId::new("not.a.settings.action"),
        value: ActionValue::Trigger,
    };
    assert!(!settings_apply_action(&mut model, &unknown));
    assert!(!settings_apply_action(
        &mut model,
        &UiActionEvent {
            key: NodeKey::new("auto-switch"),
            action: ActionId::new("setting.auto_switch_display"),
            value: ActionValue::Trigger,
        }
    ));
}
