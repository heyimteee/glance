//! #139 Input/display renewal seam: screen-parameter changes preserve compact-pill wing
//! hover, `DisplayWorld`/`PresenceState` are the single owners of display/input state, and
//! the pure pointer presence reducer never emits duplicate edge events.

use glance_core::config::AppConfig;
use glance_core::display::{
    DisplayFullscreenState, DisplayGeometry, DisplayWorld, NotchGeometry, Rect,
};
use glance_core::machine::{NotchPhase, NotchSession};
use glance_core::platform::{FakePlatform, PlatformCommand, PlatformEvent, TimerKind};
use glance_core::presence::{
    PresenceEvent, PresenceSignal, PresenceState, ShapeSet, TOP_EDGE_TOLERANCE,
};

fn macbook_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MACBOOK-NOTCH-UUID".into(),
        display_id: 1,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 646.0,
        aux_top_right_width: 646.0,
        is_primary: true,
    }
}

fn resized_macbook_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MACBOOK-NOTCH-UUID".into(),
        display_id: 1,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1728.0, 1117.0),
        visible_frame: Rect::new(0.0, 38.0, 1728.0, 1079.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 754.0,
        aux_top_right_width: 754.0,
        is_primary: true,
    }
}

fn external_studio_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "STUDIO-DISPLAY-UUID".into(),
        display_id: 2,
        name: Some("Studio Display".into()),
        frame: Rect::new(1512.0, 0.0, 2560.0, 1440.0),
        visible_frame: Rect::new(1512.0, 25.0, 2560.0, 1415.0),
        scale: 2.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary: false,
    }
}

fn compact_session(
    config: AppConfig,
    displays: Vec<DisplayGeometry>,
) -> NotchSession<FakePlatform> {
    let mut session = NotchSession::start_with_config(config, FakePlatform::new(displays));
    session.dispatch(PlatformEvent::MediaActivityChanged { active: true });
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    session
}

fn expected_compact_pill(display: &DisplayGeometry, config: &AppConfig) -> Rect {
    display.compact_pill_rect_for_layout(
        NotchGeometry::from_display(display),
        config.compact_pill_layout,
    )
}

/// Drives the same shape/pointer seam the native InputHub owns: after a screen-parameter
/// notification the monitor has the active display's wake/leave shapes plus the focus rect
/// the machine published, and a pointer move onto either wing must cross into the pill.
fn assert_wing_hover_expands(
    session: &mut NotchSession<FakePlatform>,
    display: &DisplayGeometry,
    config: &AppConfig,
    label: &str,
) {
    let focus = session
        .platform()
        .passive_edge_focus()
        .unwrap_or_else(|| panic!("{label}: machine published no compact pill focus"));
    assert_eq!(
        focus,
        expected_compact_pill(display, config),
        "{label}: published pill rect must follow the current target display"
    );

    let mut presence = PresenceState::new();
    assert_eq!(
        presence.step(PresenceEvent::ShapesChanged(ShapeSet {
            wake: Some(display.top_edge_wake_rect()),
            leave: Some(display.top_edge_hysteresis_rect()),
            focus: Some(focus),
        })),
        PresenceSignal::None
    );

    let left_wing = Rect::new(focus.x + 12.0, focus.y + 18.0, 1.0, 1.0);
    assert!(
        !display
            .top_edge_wake_rect()
            .contains(left_wing.x, left_wing.y),
        "{label}: the wing sample must lie outside the notch wake band"
    );
    let signal = presence.step(PresenceEvent::Moved {
        x: left_wing.x,
        y: left_wing.y,
    });
    assert_eq!(
        signal,
        PresenceSignal::Entered,
        "{label}: hovering the left pill wing must enter the compact focus shape"
    );
    assert!(presence.inside());
    session.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(session.machine().is_hovered(), "{label}: wing hover held");
    assert!(
        session.fire_deadline(TimerKind::HoverEnter),
        "{label}: wing hover armed the expansion deadline"
    );
    assert_eq!(
        session.machine().phase(),
        NotchPhase::ExpandedNotch,
        "{label}: wing hover must expand the notch"
    );
}

#[test]
fn connecting_a_secondary_monitor_keeps_compact_pill_wing_hover() {
    let config = AppConfig::default();
    let primary = macbook_display();
    let mut session = compact_session(config.clone(), vec![primary.clone()]);
    assert_eq!(
        session.platform().passive_edge_focus(),
        Some(expected_compact_pill(&primary, &config))
    );
    assert_eq!(
        session.machine().phase(),
        NotchPhase::CompactPill,
        "initial compact pill"
    );

    session.platform_mut().clear_commands();
    session.dispatch(PlatformEvent::DisplaysChanged(vec![
        primary.clone(),
        external_studio_display(),
    ]));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(
        session.machine().active_display().map(|d| d.display_id),
        Some(primary.display_id)
    );
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SetPassiveEdgeFocus(Some(
                expected_compact_pill(&primary, &config)
            ))),
        "plugging in an unrelated monitor must re-publish the pill focus even when the target did not change"
    );

    assert_wing_hover_expands(
        &mut session,
        &primary,
        &config,
        "after connecting secondary",
    );
}

#[test]
fn disconnecting_a_secondary_monitor_keeps_compact_pill_wing_hover() {
    let config = AppConfig::default();
    let primary = macbook_display();
    let secondary = external_studio_display();
    let mut session = compact_session(config.clone(), vec![primary.clone(), secondary]);
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::DisplaysChanged(vec![primary.clone()]));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SetPassiveEdgeFocus(Some(
                expected_compact_pill(&primary, &config)
            ))),
        "unplugging a secondary monitor must re-publish the pill focus even when the target did not change"
    );

    assert_wing_hover_expands(
        &mut session,
        &primary,
        &config,
        "after disconnecting secondary",
    );
}

#[test]
fn shifting_the_primary_target_geometry_keeps_compact_pill_wing_hover() {
    let config = AppConfig::default();
    let primary = macbook_display();
    let resized = resized_macbook_display();
    let mut session = compact_session(config.clone(), vec![primary, external_studio_display()]);
    assert_ne!(
        expected_compact_pill(&macbook_display(), &config),
        expected_compact_pill(&resized, &config),
        "test geometry must actually move the pill"
    );
    session.platform_mut().clear_commands();

    session.dispatch(PlatformEvent::DisplaysChanged(vec![
        resized.clone(),
        external_studio_display(),
    ]));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(session.machine().geometry().width, 224.0);
    assert_eq!(session.machine().geometry().height, 38.0);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SetPassiveEdgeFocus(Some(
                expected_compact_pill(&resized, &config)
            ))),
        "moving the target display must republish the pill rect at the new geometry"
    );

    assert_wing_hover_expands(
        &mut session,
        &resized,
        &config,
        "after shifting the target geometry",
    );
}

#[test]
fn shifting_a_pinned_external_target_geometry_keeps_compact_pill_wing_hover() {
    let config = AppConfig {
        preferred_display_uuid: Some("STUDIO-DISPLAY-UUID".into()),
        auto_switch_display: true,
        ..AppConfig::default()
    };
    let mut studio = external_studio_display();
    let mut session = compact_session(config.clone(), vec![macbook_display(), studio.clone()]);
    assert_eq!(
        session.machine().active_display().map(|d| d.uuid.as_str()),
        Some("STUDIO-DISPLAY-UUID")
    );
    session.platform_mut().clear_commands();

    studio.frame = Rect::new(-1920.0, -100.0, 1920.0, 1080.0);
    studio.visible_frame = Rect::new(-1920.0, -70.0, 1920.0, 1050.0);
    session.dispatch(PlatformEvent::DisplaysChanged(vec![
        macbook_display(),
        studio.clone(),
    ]));
    assert_eq!(session.machine().phase(), NotchPhase::CompactPill);
    assert_eq!(session.machine().geometry().height, 30.0);
    assert!(
        session
            .platform()
            .commands()
            .contains(&PlatformCommand::SetPassiveEdgeFocus(Some(
                expected_compact_pill(&studio, &config)
            ))),
        "rearranging the pinned target must republish the pill rect for the moved display"
    );

    assert_wing_hover_expands(
        &mut session,
        &studio,
        &config,
        "after shifting the pinned external target",
    );
}

#[test]
fn display_world_and_presence_state_are_single_owners_inventory() {
    let primary = macbook_display();
    let secondary = external_studio_display();
    let mut world = DisplayWorld::new();

    assert_eq!(world.snapshot().revision, 0);
    assert!(world.apply_displays(vec![primary.clone(), secondary.clone()]));
    assert!(world.apply_focused_display(Some("STUDIO-DISPLAY-UUID".into())));
    assert!(!world.apply_focused_display(Some("STUDIO-DISPLAY-UUID".into())));
    let fullscreen = vec![DisplayFullscreenState {
        display_uuid: "STUDIO-DISPLAY-UUID".into(),
        is_fullscreen: true,
        app_bundle_ids: vec!["com.apple.Safari".into()],
    }];
    assert!(world.apply_fullscreen_states(fullscreen.clone()));
    assert!(!world.apply_fullscreen_states(fullscreen.clone()));

    let selection = world.resolve_target(Some("STUDIO-DISPLAY-UUID"), true);
    assert_eq!(
        selection.display().map(|display| display.uuid.as_str()),
        Some("STUDIO-DISPLAY-UUID")
    );
    assert_eq!(
        world.active_display().map(|display| display.uuid.as_str()),
        Some("STUDIO-DISPLAY-UUID")
    );
    assert_eq!(world.displays().len(), 2);
    assert_eq!(world.focused_display_uuid(), Some("STUDIO-DISPLAY-UUID"));
    assert_eq!(world.fullscreen_states(), fullscreen.as_slice());
    assert!(world.is_target_fullscreen());

    let inventory = world.inventory();
    assert_eq!(inventory.displays_copies, 1);
    assert_eq!(inventory.active_display_copies, 1);
    assert_eq!(inventory.fullscreen_state_copies, 1);

    // A snapshot is a revisioned read of the one owner, and identical notifications do not
    // manufacture a new revision.
    let before = world.snapshot();
    assert_eq!(before.revision, 4);
    let after_equal = world.snapshot();
    assert_eq!(before, after_equal);
    assert!(!world.apply_displays(vec![primary, secondary]));
    assert_eq!(world.snapshot().revision, before.revision);

    // One PresenceState owns every pointer-presence fact: shapes, inside, drag inside,
    // content-drag latch and drag baseline all change through its single reducer.
    let mut presence = PresenceState::new();
    assert_eq!(TOP_EDGE_TOLERANCE, 1.0);
    let wake = Rect::new(100.0, 0.0, 100.0, 40.0);
    let leave = Rect::new(96.0, 0.0, 108.0, 44.0);
    let focus = Rect::new(60.0, 0.0, 180.0, 52.0);
    assert_eq!(
        presence.step(PresenceEvent::ShapesChanged(ShapeSet {
            wake: Some(wake),
            leave: Some(leave),
            focus: Some(focus),
        })),
        PresenceSignal::None
    );
    assert_eq!(
        presence.step(PresenceEvent::Moved { x: 120.0, y: 10.0 }),
        PresenceSignal::Entered
    );
    assert!(presence.inside());
    presence.step(PresenceEvent::LeftMouseDown {
        drag_change_count: 5,
    });
    assert_eq!(presence.drag_baseline(), Some(5));
    assert_eq!(
        presence.step(PresenceEvent::LeftMouseDragged {
            x: 120.0,
            y: 10.0,
            drag_change_count: 6,
            has_valid_drag_types: true,
        }),
        PresenceSignal::DragEntered
    );
    assert!(presence.drag_inside());
    assert!(presence.content_drag_active());

    let presence_inventory = presence.inventory();
    assert_eq!(presence_inventory.state_machines, 1);
    assert_eq!(presence_inventory.inside_copies, 1);
    assert_eq!(presence_inventory.drag_inside_copies, 1);
    assert_eq!(presence_inventory.content_drag_active_copies, 1);
    assert_eq!(presence_inventory.drag_baseline_copies, 1);
    assert_eq!(presence_inventory.shapes_copies, 1);
    assert_eq!(presence.shapes().wake, Some(wake));
    assert_eq!(presence.shapes().leave, Some(leave));
    assert_eq!(presence.shapes().focus, Some(focus));
}

#[test]
fn shapes_changed_preserves_compact_pill_focus_until_explicitly_updated() {
    let mut presence = PresenceState::new();
    let focus = Rect::new(60.0, 0.0, 180.0, 52.0);
    presence.step(PresenceEvent::ShapesChanged(ShapeSet {
        wake: Some(Rect::new(100.0, 0.0, 100.0, 40.0)),
        leave: Some(Rect::new(96.0, 0.0, 108.0, 44.0)),
        focus: Some(focus),
    }));

    // An unrelated shape update that omits focus must not wipe the pill rect.
    presence.step(PresenceEvent::ShapesChanged(ShapeSet {
        wake: Some(Rect::new(100.0, 0.0, 100.0, 40.0)),
        leave: Some(Rect::new(96.0, 0.0, 108.0, 44.0)),
        focus: None,
    }));
    assert_eq!(presence.shapes().focus, Some(focus));

    // An explicit focus update replaces it; an explicit clear removes it.
    let moved = Rect::new(70.0, 0.0, 180.0, 52.0);
    presence.step(PresenceEvent::ShapesChanged(ShapeSet {
        wake: Some(Rect::new(100.0, 0.0, 100.0, 40.0)),
        leave: Some(Rect::new(96.0, 0.0, 108.0, 44.0)),
        focus: Some(moved),
    }));
    assert_eq!(presence.shapes().focus, Some(moved));
    presence.set_focus(None);
    assert_eq!(presence.shapes().focus, None);
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn coord(&mut self) -> f32 {
        (self.below(800) as f32) * 0.5 - 50.0
    }

    fn opt_rect(&mut self) -> Option<Rect> {
        self.chance(80).then(|| {
            let x = self.coord();
            let y = self.coord();
            let w = 20.0 + self.below(200) as f32;
            let h = 10.0 + self.below(80) as f32;
            Rect::new(x, y, w, h)
        })
    }

    fn shapes(&mut self, previous_focus: Option<Rect>) -> ShapeSet {
        let wake = self.opt_rect();
        let leave =
            wake.map(|rect| Rect::new(rect.x - 4.0, rect.y, rect.width + 8.0, rect.height + 4.0));
        let focus = if self.chance(30) {
            self.opt_rect()
        } else {
            // `None` means "preserve"; the model keeps the previous focus.
            let _ = previous_focus;
            None
        };
        ShapeSet { wake, leave, focus }
    }
}

fn contains_in_shapes(shapes: ShapeSet, x: f32, y: f32, already_inside: bool) -> bool {
    let rect = if let Some(focus) = shapes.focus {
        let extra = if already_inside { 4.0 } else { 2.0 };
        Some(Rect::new(
            focus.x - extra,
            focus.y,
            focus.width + 2.0 * extra,
            focus.height + extra,
        ))
    } else if already_inside {
        shapes.leave
    } else {
        shapes.wake
    };
    let Some(rect) = rect else {
        return false;
    };
    x >= rect.x
        && x < rect.x + rect.width
        && y >= rect.y - TOP_EDGE_TOLERANCE
        && y < rect.y + rect.height
}

#[test]
fn randomized_presence_walk_matches_current_shapes_without_duplicate_edges() {
    let mut rng = Lcg(0x5EED_0139_CAFE_BABE);
    let mut presence = PresenceState::new();
    let mut shapes = ShapeSet::default();
    let mut expected_inside = false;
    let mut expected_drag_inside = false;
    let mut expected_drag_baseline: Option<isize> = None;
    let mut expected_content_drag = false;
    let mut last_pointer_edge: Option<PresenceSignal> = None;
    let mut last_drag_edge: Option<PresenceSignal> = None;

    for step in 0..5_000 {
        let event = match rng.below(100) {
            0..=44 => PresenceEvent::Moved {
                x: rng.coord(),
                y: rng.coord(),
            },
            45..=54 => {
                let count = rng.below(20) as isize;
                expected_drag_baseline = Some(count);
                expected_content_drag = false;
                expected_drag_inside = false;
                PresenceEvent::LeftMouseDown {
                    drag_change_count: count,
                }
            }
            55..=74 => {
                let count = match (rng.chance(70), expected_drag_baseline) {
                    (true, Some(baseline)) => baseline,
                    _ => rng.below(20) as isize,
                };
                let has_valid = rng.chance(60);
                PresenceEvent::LeftMouseDragged {
                    x: rng.coord(),
                    y: rng.coord(),
                    drag_change_count: count,
                    has_valid_drag_types: has_valid,
                }
            }
            75..=84 => PresenceEvent::LeftMouseUp,
            _ => {
                let next = rng.shapes(shapes.focus);
                let wake_changed = next.wake != shapes.wake || next.leave != shapes.leave;
                let next_focus = next.focus.or(shapes.focus);
                shapes = ShapeSet {
                    wake: next.wake,
                    leave: next.leave,
                    focus: next_focus,
                };
                if wake_changed {
                    expected_inside = false;
                    expected_drag_inside = false;
                    last_pointer_edge = None;
                    last_drag_edge = None;
                }
                PresenceEvent::ShapesChanged(next)
            }
        };

        let signal = presence.step(event);
        match event {
            PresenceEvent::Moved { x, y } => {
                let inside_before = expected_inside;
                expected_inside = contains_in_shapes(shapes, x, y, inside_before);
                let expected_signal = match (inside_before, expected_inside) {
                    (false, true) => PresenceSignal::Entered,
                    (true, false) => PresenceSignal::Left,
                    _ => PresenceSignal::None,
                };
                assert_eq!(signal, expected_signal, "step {step} pointer signal");
                if signal != PresenceSignal::None {
                    assert_ne!(
                        last_pointer_edge,
                        Some(signal),
                        "step {step}: duplicate pointer edge {signal:?}"
                    );
                    last_pointer_edge = Some(signal);
                }
            }
            PresenceEvent::LeftMouseDown { .. } => {
                assert_eq!(signal, PresenceSignal::None);
            }
            PresenceEvent::LeftMouseDragged {
                x,
                y,
                drag_change_count,
                has_valid_drag_types,
            } => {
                let mut expected_signal = PresenceSignal::None;
                if !expected_content_drag
                    && let Some(baseline) = expected_drag_baseline
                    && drag_change_count != baseline
                {
                    if has_valid_drag_types {
                        expected_content_drag = true;
                    } else {
                        expected_drag_baseline = Some(drag_change_count);
                    }
                }
                if expected_content_drag {
                    let inside_before = expected_drag_inside;
                    expected_drag_inside = contains_in_shapes(shapes, x, y, inside_before);
                    expected_signal = match (inside_before, expected_drag_inside) {
                        (false, true) => PresenceSignal::DragEntered,
                        (true, false) => PresenceSignal::DragLeft,
                        _ => PresenceSignal::None,
                    };
                }
                assert_eq!(signal, expected_signal, "step {step} drag signal");
                if expected_signal != PresenceSignal::None {
                    assert_ne!(
                        last_drag_edge,
                        Some(expected_signal),
                        "step {step}: duplicate drag edge {expected_signal:?}"
                    );
                    last_drag_edge = Some(expected_signal);
                }
            }
            PresenceEvent::LeftMouseUp => {
                expected_drag_baseline = None;
                expected_content_drag = false;
                let expected_signal = if expected_drag_inside {
                    expected_drag_inside = false;
                    PresenceSignal::DragLeft
                } else {
                    PresenceSignal::None
                };
                assert_eq!(signal, expected_signal, "step {step} mouse-up signal");
                if expected_signal != PresenceSignal::None {
                    assert_ne!(
                        last_drag_edge,
                        Some(expected_signal),
                        "step {step}: duplicate drag edge on mouse up"
                    );
                    last_drag_edge = Some(expected_signal);
                }
            }
            PresenceEvent::ShapesChanged(_) => {
                assert_eq!(signal, PresenceSignal::None);
            }
        }

        // The presence state is the sole owner: every observable fact must match the model.
        assert_eq!(presence.shapes(), shapes, "step {step} shapes");
        assert_eq!(presence.inside(), expected_inside, "step {step} inside");
        assert_eq!(
            presence.drag_inside(),
            expected_drag_inside,
            "step {step} drag_inside"
        );
        assert_eq!(
            presence.content_drag_active(),
            expected_content_drag,
            "step {step} content_drag_active"
        );
        assert_eq!(
            presence.drag_baseline(),
            expected_drag_baseline,
            "step {step} drag_baseline"
        );
        // `inside` always agrees with the current ShapeSet under the live pointer model.
        if expected_inside {
            assert!(
                presence.shapes().focus.is_some()
                    || presence.shapes().leave.is_some()
                    || presence.shapes().wake.is_some(),
                "step {step}: inside requires a current containing shape"
            );
        }
    }
}
