//! Pure declarative Notch view tests (#131): structural invariants, click-through shoulders,
//! accessibility/focus order, capability-aware controls and typed action mapping.

use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind,
    CalendarWeekSnapshot,
};
use glance_core::config::{AppConfig, CompactPillLayout};
use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::drop::{DropTarget, DropZone};
use glance_core::machine::{NotchMachine, NotchPhase, NotchTab};
use glance_core::media::{MediaCommand, MediaProvider, MediaTrack, PlaybackState, RepeatMode};
use glance_core::platform::PlatformEvent;
use glance_core::share::ShareTarget;
use glance_core::shelf::{ShelfCommand, ShelfEntry, ShelfSelectMode};
use glance_core::ui::*;
use glance_design::geometry::{Point, Size};
use glance_design::motion::{MotionContext, MotionKind};
use glance_design::shape::{NotchShapeDims, Shape};
use glance_design::tokens::ColorRole;

const GEOMETRY: NotchGeometry = NotchGeometry::macbook_pro_default();

fn memory_key(name: &str) -> NodeKey {
    NodeKey::new(name)
}

fn shape_dims(dims: NotchDimensions) -> NotchShapeDims {
    NotchShapeDims {
        core_width: dims.core_width,
        height: dims.height,
        top_corner_radius: dims.top_corner_radius,
        bottom_corner_radius: dims.bottom_corner_radius,
    }
}

fn media_track_with(shuffle: Option<bool>, repeat: Option<RepeatMode>) -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: Some("com.apple.Music".into()),
        source_label: "Apple Music".into(),
        track_id: "track-notch-view".into(),
        title: "Quiet Architecture".into(),
        artist: "The Kernel".into(),
        album: "Declarative".into(),
        duration_secs: 240.0,
        position_secs: 60.0,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle,
        repeat,
        artwork_key: Some("artwork:cover-1".into()),
    }
}

fn media_track() -> MediaTrack {
    media_track_with(Some(true), Some(RepeatMode::All))
}

fn calendar_week() -> CalendarWeekSnapshot {
    let day = 86_400i64;
    let bounds: Vec<CalendarDayBounds> = (0..7)
        .map(|index| CalendarDayBounds {
            start_epoch_secs: index * day,
            end_epoch_secs: (index + 1) * day,
            utc_offset_secs: 0,
            weekday_label: format!("Day{}", index + 1),
            date_label: format!("{}", index + 1),
        })
        .collect();
    let items = vec![
        CalendarItem {
            id: "event-design-review".into(),
            calendar_id: "work".into(),
            title: "Design review".into(),
            color: CalendarColor::DEFAULT_BLUE,
            start_epoch_secs: 3_600,
            end_epoch_secs: 7_200,
            is_all_day: false,
            kind: CalendarItemKind::Event,
            utc_offset_secs: None,
        },
        CalendarItem {
            id: "rem-1".into(),
            calendar_id: "reminders".into(),
            title: "Send notes".into(),
            color: CalendarColor::DEFAULT_ORANGE,
            start_epoch_secs: 5_400,
            end_epoch_secs: 5_400,
            is_all_day: false,
            kind: CalendarItemKind::Reminder { completed: false },
            utc_offset_secs: None,
        },
    ];
    CalendarWeekSnapshot::new(0, day, bounds, items, 1_000)
}

fn shelf_entries() -> Vec<ShelfEntry> {
    vec![
        ShelfEntry::from_path("/tmp/glance-notch-design.pdf"),
        ShelfEntry::text("Staged note for the notch")
            .unwrap_or_else(|| panic!("test text must be valid shelf text")),
    ]
}

fn build_machine(
    phase: NotchPhase,
    tab: NotchTab,
    layout: CompactPillLayout,
    track: Option<MediaTrack>,
    shelf: Vec<ShelfEntry>,
) -> NotchMachine {
    let config = AppConfig {
        compact_pill_layout: layout,
        calendar_enabled: true,
        ..AppConfig::default()
    };
    let mut machine = NotchMachine::from_app_config(config, GEOMETRY);
    machine.set_phase_for_scene(phase);
    machine.set_active_tab(tab);
    machine.set_media_for_scene(track, None, 0.0);
    machine.set_calendar_for_scene(CalendarAuthStatus::Authorized, Some(calendar_week()), 1_000);
    machine.shelf_mut().set_for_scene(shelf, Vec::new());
    machine
}

fn viewport_for(phase: NotchPhase) -> Size {
    let (width, height) = match phase {
        NotchPhase::DeepDormant | NotchPhase::WarmDormant => {
            NotchDimensions::warm_dormant_canvas_size()
        }
        NotchPhase::CompactPill => NotchDimensions::compact_pill_canvas_size(),
        NotchPhase::ExpandedNotch => NotchDimensions::overlay_canvas_size(),
    };
    Size::new(width, height)
}

fn layout_notch(view: &View, phase: NotchPhase) -> UiTree {
    LayoutEngine::new().layout(view, viewport_for(phase), 1)
}

fn node<'a>(tree: &'a UiTree, key: &str) -> &'a LaidOutNode {
    tree.node_by_key(key)
        .unwrap_or_else(|| panic!("missing notch view node {key}"))
}

fn assert_clean_and_shoulders(tree: &UiTree, motion: &MotionContext) {
    let violations = check_invariants(tree, motion, None);
    assert!(
        violations.is_empty(),
        "notch view invariant violations: {violations:?}"
    );
    let root = tree.root().expect("notch tree has a root");
    let left = Point::new(root.rect.x + 1.0, root.rect.y + 1.0);
    let right = Point::new(root.rect.x + root.rect.width - 1.0, root.rect.y + 1.0);
    assert_eq!(
        tree.hit_test(left),
        None,
        "left shoulder must click through"
    );
    assert_eq!(
        tree.hit_test(right),
        None,
        "right shoulder must click through"
    );
    assert_eq!(
        tree.hit_test(Point::new(
            root.rect.x + root.rect.width * 0.5,
            root.rect.y + 2.0
        ))
        .map(NodeKey::as_str),
        Some(root.key.as_str()),
        "interior shell must hit the silhouette root"
    );
}

fn live_binding_of<'a>(tree: &'a UiTree, key: &str) -> (&'a str, &'a LiveValue) {
    let leaf = node(tree, key);
    match &leaf.kind {
        ViewKind::LiveLeaf { binding, initial } => (binding.as_str(), initial),
        other => panic!("{key} must be a live leaf, got {other:?}"),
    }
}

#[test]
fn closed_compact_and_expanded_notch_views_pass_invariants() {
    let normal = MotionContext::new(false);
    let reduced = MotionContext::new(true);

    for phase in [NotchPhase::DeepDormant, NotchPhase::WarmDormant] {
        let machine = build_machine(
            phase,
            NotchTab::Home,
            CompactPillLayout::Full,
            Some(media_track()),
            shelf_entries(),
        );
        let input = NotchViewInput::from_machine(&machine);
        let view = notch_view(&input, &normal);
        let tree = layout_notch(&view, phase);
        assert_clean_and_shoulders(&tree, &normal);
        assert_clean_and_shoulders(&tree, &reduced);

        let dims = NotchDimensions::closed(GEOMETRY);
        let root = tree.root().expect("dormant root");
        assert_eq!(root.key.as_str(), "notch-root");
        assert_eq!(root.visual.shape, Shape::NotchSilhouette(shape_dims(dims)));
        assert!((root.rect.width - dims.total_width()).abs() < 0.5);
        assert!((root.rect.height - dims.height).abs() < 0.5);
        assert_eq!(root.visual.motion, Some(MotionKind::NotchExit));
        assert!(root.children.is_empty(), "dormant notch has no children");
        assert_eq!(tree.nodes.len(), 1);
        assert!(
            tree.a11y().focus_order.is_empty(),
            "dormant notch has no interactive children"
        );
    }

    let mut full_width = 0.0f32;
    let mut minimal_width = 0.0f32;
    for layout in [CompactPillLayout::Full, CompactPillLayout::Minimal] {
        let machine = build_machine(
            NotchPhase::CompactPill,
            NotchTab::Home,
            layout,
            Some(media_track()),
            shelf_entries(),
        );
        let input = NotchViewInput::from_machine(&machine);
        let view = notch_view(&input, &normal);
        let tree = layout_notch(&view, NotchPhase::CompactPill);
        assert_clean_and_shoulders(&tree, &normal);

        let dims = NotchDimensions::compact_pill_for_layout(GEOMETRY, layout);
        let root = tree.root().expect("compact root");
        assert_eq!(root.visual.shape, Shape::NotchSilhouette(shape_dims(dims)));
        assert_eq!(root.visual.motion, Some(MotionKind::CompactPill));
        assert!((root.rect.width - dims.total_width()).abs() < 0.5);
        assert!((root.rect.height - dims.height).abs() < 0.5);

        assert!(tree.node_by_key("notch-compact-artwork").is_some());
        assert_eq!(
            live_binding_of(&tree, "notch-compact-time").0,
            NOTCH_LIVE_COMPACT_TIME
        );
        let (binding, synth_initial) = live_binding_of(&tree, "notch-compact-synth");
        assert_eq!(binding, NOTCH_LIVE_COMPACT_SYNTH);
        assert!(matches!(synth_initial, LiveValue::SynthBars(_)));

        match layout {
            CompactPillLayout::Minimal => {
                minimal_width = root.rect.width;
                assert!(
                    tree.node_by_key("notch-compact-title").is_none(),
                    "minimal compact layout omits title/artist copy"
                );
                assert!(tree.node_by_key("notch-compact-artist").is_none());
            }
            CompactPillLayout::Full | CompactPillLayout::None => {
                full_width = root.rect.width;
                assert!(tree.node_by_key("notch-compact-title").is_some());
                assert!(tree.node_by_key("notch-compact-artist").is_some());
            }
        }
    }
    assert!(
        minimal_width < full_width,
        "Minimal pill must honor tighter wing width: minimal={minimal_width}, full={full_width}"
    );

    let home_machine = build_machine(
        NotchPhase::ExpandedNotch,
        NotchTab::Home,
        CompactPillLayout::Full,
        Some(media_track()),
        shelf_entries(),
    );
    let home_input = NotchViewInput::from_machine(&home_machine);
    let home_view = notch_view(&home_input, &normal);
    let home_tree = layout_notch(&home_view, NotchPhase::ExpandedNotch);
    assert_clean_and_shoulders(&home_tree, &normal);
    assert_clean_and_shoulders(&home_tree, &reduced);

    let expanded = NotchDimensions::expanded();
    let home_root = home_tree.root().expect("expanded home root");
    assert_eq!(
        home_root.visual.shape,
        Shape::NotchSilhouette(shape_dims(expanded))
    );
    assert_eq!(home_root.visual.motion, Some(MotionKind::NotchEnter));
    assert!((home_root.rect.width - expanded.total_width()).abs() < 0.5);
    assert!((home_root.rect.height - expanded.height).abs() < 0.5);
    for key in [
        "notch-tab-home",
        "notch-tab-shelf",
        "notch-media-artwork",
        "notch-media-title",
        "notch-media-artist",
        "notch-media-prev",
        "notch-media-play-pause",
        "notch-media-next",
        "notch-media-shuffle",
        "notch-media-repeat",
        "notch-media-elapsed",
        "notch-media-remaining",
        "notch-media-progress",
        "notch-calendar-day",
        "notch-calendar-row-0",
        "notch-calendar-row-1",
        "notch-calendar-reminder-1",
    ] {
        assert!(
            home_tree.node_by_key(key).is_some(),
            "expanded home missing {key}"
        );
    }
    assert_eq!(
        live_binding_of(&home_tree, "notch-media-elapsed").0,
        NOTCH_LIVE_MEDIA_ELAPSED
    );
    assert_eq!(
        live_binding_of(&home_tree, "notch-media-remaining").0,
        NOTCH_LIVE_MEDIA_REMAINING
    );
    assert_eq!(
        live_binding_of(&home_tree, "notch-media-progress").0,
        NOTCH_LIVE_MEDIA_PROGRESS
    );
    assert!(matches!(
        live_binding_of(&home_tree, "notch-media-progress").1,
        LiveValue::Progress(_)
    ));

    // Shelf: empty state, populated rows, selected state and active drop banner.
    let empty_machine = build_machine(
        NotchPhase::ExpandedNotch,
        NotchTab::Shelf,
        CompactPillLayout::Full,
        Some(media_track()),
        Vec::new(),
    );
    let empty_input = NotchViewInput::from_machine(&empty_machine);
    let empty_view = notch_view(&empty_input, &normal);
    let empty_tree = layout_notch(&empty_view, NotchPhase::ExpandedNotch);
    assert_clean_and_shoulders(&empty_tree, &normal);
    assert!(empty_tree.node_by_key("notch-shelf-empty").is_some());
    assert!(empty_tree.node_by_key("notch-shelf-item-0").is_none());

    let mut shelf_machine = build_machine(
        NotchPhase::ExpandedNotch,
        NotchTab::Shelf,
        CompactPillLayout::Full,
        Some(media_track()),
        shelf_entries(),
    );
    shelf_machine.set_drop_for_scene(DropTarget {
        active: true,
        zone: Some(DropZone::Shelf),
    });
    let shelf_input = NotchViewInput::from_machine(&shelf_machine);
    let shelf_view = notch_view(&shelf_input, &normal);
    let shelf_tree = layout_notch(&shelf_view, NotchPhase::ExpandedNotch);
    assert_clean_and_shoulders(&shelf_tree, &normal);
    assert!(shelf_tree.node_by_key("notch-drop-banner").is_some());
    assert!(shelf_tree.node_by_key("notch-shelf-clear").is_some());
    for key in [
        "notch-shelf-item-0",
        "notch-shelf-name-0",
        "notch-shelf-select-0",
        "notch-shelf-copy-0",
        "notch-shelf-reveal-0",
        "notch-shelf-share-0",
        "notch-shelf-preview-0",
        "notch-shelf-remove-0",
        "notch-shelf-item-1",
        "notch-shelf-remove-1",
    ] {
        assert!(shelf_tree.node_by_key(key).is_some(), "shelf missing {key}");
    }
}

#[test]
fn expanded_home_controls_hit_exact_keys_and_a11y_is_complete() {
    let motion = MotionContext::new(false);
    let machine = build_machine(
        NotchPhase::ExpandedNotch,
        NotchTab::Home,
        CompactPillLayout::Full,
        Some(media_track()),
        shelf_entries(),
    );
    let input = NotchViewInput::from_machine(&machine);
    let view = notch_view(&input, &motion);
    let tree = layout_notch(&view, NotchPhase::ExpandedNotch);
    let a11y = tree.a11y();

    let expected_focus = [
        "notch-tab-home",
        "notch-tab-shelf",
        "notch-media-prev",
        "notch-media-play-pause",
        "notch-media-next",
        "notch-media-shuffle",
        "notch-media-repeat",
        "notch-calendar-reminder-1",
    ];
    let actual_focus: Vec<&str> = a11y.focus_order.iter().map(NodeKey::as_str).collect();
    assert_eq!(actual_focus, expected_focus);
    let unique: std::collections::BTreeSet<&str> = actual_focus.iter().copied().collect();
    assert_eq!(unique.len(), actual_focus.len());

    for key in expected_focus {
        let control = node(&tree, key);
        let accessible = a11y
            .node(&memory_key(key))
            .unwrap_or_else(|| panic!("missing accessibility node {key}"));
        assert!(
            !accessible.label.trim().is_empty(),
            "{key} needs a non-empty a11y label"
        );
        assert!(
            accessible.role.is_interactive(),
            "{key} must expose an interactive role"
        );
        assert!(accessible.action.is_some(), "{key} must carry an action");
        assert!(accessible.enabled, "{key} must be enabled");
        assert_eq!(
            tree.hit_test(control.rect.center()).map(NodeKey::as_str),
            Some(key),
            "{key} centre must hit its exact key"
        );
    }

    // The active tab carries the TabCapsule indicator motion; the inactive tab does not.
    assert_eq!(
        node(&tree, "notch-tab-home").visual.motion,
        Some(MotionKind::TabCapsule)
    );
    assert_eq!(node(&tree, "notch-tab-shelf").visual.motion, None);

    let reminder = node(&tree, "notch-calendar-reminder-1");
    let reminder_action = reminder.action().expect("reminder toggle has action");
    assert_eq!(reminder_action.as_str(), "notch.calendar.reminder.rem-1");
}

#[test]
fn media_controls_respect_unknown_provider_capabilities() {
    let motion = MotionContext::new(false);
    let machine = build_machine(
        NotchPhase::ExpandedNotch,
        NotchTab::Home,
        CompactPillLayout::Full,
        Some(media_track_with(None, None)),
        shelf_entries(),
    );
    let input = NotchViewInput::from_machine(&machine);
    let view = notch_view(&input, &motion);
    let tree = layout_notch(&view, NotchPhase::ExpandedNotch);
    assert!(
        check_invariants(&tree, &motion, None).is_empty(),
        "capability-restricted home view must stay clean"
    );
    assert!(!node(&tree, "notch-media-shuffle").visible);
    assert!(!node(&tree, "notch-media-repeat").visible);
    let a11y = tree.a11y();
    let focus: Vec<&str> = a11y.focus_order.iter().map(NodeKey::as_str).collect();
    assert!(!focus.contains(&"notch-media-shuffle"));
    assert!(!focus.contains(&"notch-media-repeat"));
    assert!(focus.contains(&"notch-media-play-pause"));
    assert_ne!(
        tree.hit_test(node(&tree, "notch-media-shuffle").rect.center())
            .map(NodeKey::as_str),
        Some("notch-media-shuffle"),
        "unsupported shuffle control must not capture hits"
    );
}

#[test]
fn expanded_shelf_hits_rows_selection_and_remove_buttons() {
    let motion = MotionContext::new(false);
    let mut machine = build_machine(
        NotchPhase::ExpandedNotch,
        NotchTab::Shelf,
        CompactPillLayout::Full,
        Some(media_track()),
        shelf_entries(),
    );
    let first_id = machine
        .shelf()
        .items()
        .first()
        .expect("fixture has shelf entries")
        .id()
        .to_owned();
    machine.shelf_mut().apply_command(ShelfCommand::Select {
        id: first_id,
        mode: ShelfSelectMode::Replace,
    });
    let input = NotchViewInput::from_machine(&machine);
    let view = notch_view(&input, &motion);
    let tree = layout_notch(&view, NotchPhase::ExpandedNotch);
    assert!(
        check_invariants(&tree, &motion, None).is_empty(),
        "shelf view must be clean"
    );

    let expected_focus = [
        "notch-tab-home",
        "notch-tab-shelf",
        "notch-shelf-clear",
        "notch-shelf-select-0",
        "notch-shelf-copy-0",
        "notch-shelf-reveal-0",
        "notch-shelf-share-0",
        "notch-shelf-preview-0",
        "notch-shelf-remove-0",
        "notch-shelf-select-1",
        "notch-shelf-copy-1",
        "notch-shelf-reveal-1",
        "notch-shelf-share-1",
        "notch-shelf-preview-1",
        "notch-shelf-remove-1",
    ];
    let a11y = tree.a11y();
    assert_eq!(
        a11y.focus_order
            .iter()
            .map(NodeKey::as_str)
            .collect::<Vec<_>>(),
        expected_focus
    );
    for key in expected_focus {
        let control = node(&tree, key);
        let accessible = a11y
            .node(&memory_key(key))
            .unwrap_or_else(|| panic!("missing accessibility node {key}"));
        assert!(!accessible.label.trim().is_empty());
        assert!(accessible.action.is_some());
        assert_eq!(
            tree.hit_test(control.rect.center()).map(NodeKey::as_str),
            Some(key),
            "{key} centre must hit its exact key"
        );
    }

    assert_eq!(
        tree.hit_test(node(&tree, "notch-tab-shelf").rect.center())
            .map(NodeKey::as_str),
        Some("notch-tab-shelf")
    );
    assert_eq!(
        tree.hit_test(node(&tree, "notch-shelf-remove-0").rect.center())
            .map(NodeKey::as_str),
        Some("notch-shelf-remove-0")
    );
    assert_eq!(
        node(&tree, "notch-tab-shelf").visual.motion,
        Some(MotionKind::TabCapsule)
    );
    assert_eq!(node(&tree, "notch-tab-home").visual.motion, None);

    let first_row = node(&tree, "notch-shelf-item-0");
    let second_row = node(&tree, "notch-shelf-item-1");
    assert_eq!(first_row.visual.bg, ColorRole::Accent);
    assert_eq!(second_row.visual.bg, ColorRole::SurfaceRaised);
    assert_eq!(first_row.a11y.value.as_deref(), Some("Selected"));
    assert_eq!(second_row.a11y.value.as_deref(), Some("Not selected"));
}

#[test]
fn notch_action_to_event_translates_declarative_actions() {
    fn action_event(action: &str, value: ActionValue) -> UiActionEvent {
        UiActionEvent {
            key: NodeKey::new("notch-probe"),
            action: ActionId::new(action),
            value,
        }
    }

    assert_eq!(
        notch_action_to_event(&action_event("notch.tab.home", ActionValue::Trigger)),
        Some(PlatformEvent::SelectTab(NotchTab::Home))
    );
    assert_eq!(
        notch_action_to_event(&action_event("notch.tab.shelf", ActionValue::Trigger)),
        Some(PlatformEvent::SelectTab(NotchTab::Shelf))
    );
    let transport_cases = [
        ("notch.media.previous", MediaCommand::PreviousTrack),
        ("notch.media.play_pause", MediaCommand::PlayPause),
        ("notch.media.play", MediaCommand::Play),
        ("notch.media.pause", MediaCommand::Pause),
        ("notch.media.next", MediaCommand::NextTrack),
        ("notch.media.shuffle", MediaCommand::ToggleShuffle),
        ("notch.media.repeat", MediaCommand::CycleRepeat),
    ];
    for (action, command) in transport_cases {
        assert_eq!(
            notch_action_to_event(&action_event(action, ActionValue::Trigger)),
            Some(PlatformEvent::MediaTransport {
                command,
                now_secs: 0.0,
            }),
            "transport action {action}"
        );
    }
    assert_eq!(
        notch_action_to_event(&action_event(
            "notch.media.play_pause",
            ActionValue::Bool(false)
        )),
        Some(PlatformEvent::MediaTransport {
            command: MediaCommand::Pause,
            now_secs: 0.0,
        })
    );

    assert_eq!(
        notch_action_to_event(&action_event(
            "notch.shelf.select.item-1",
            ActionValue::Trigger
        )),
        Some(PlatformEvent::SelectShelfItem {
            id: "item-1".into()
        })
    );
    assert_eq!(
        notch_action_to_event(&action_event(
            "notch.shelf.remove.item-1",
            ActionValue::Trigger
        )),
        Some(PlatformEvent::RemoveShelfItem {
            id: "item-1".into()
        })
    );
    assert_eq!(
        notch_action_to_event(&action_event(
            "notch.shelf.reveal.item-1",
            ActionValue::Trigger
        )),
        Some(PlatformEvent::RevealShelfItem {
            id: "item-1".into()
        })
    );
    assert_eq!(
        notch_action_to_event(&action_event(
            "notch.shelf.share.item-1",
            ActionValue::Trigger
        )),
        Some(PlatformEvent::ShareShelfItem {
            id: "item-1".into(),
            target: ShareTarget::AirDrop,
            anchor: None,
        })
    );
    assert_eq!(
        notch_action_to_event(&action_event(
            "notch.shelf.copy.item-1",
            ActionValue::Trigger
        )),
        Some(PlatformEvent::ShelfCopyRequested)
    );
    assert_eq!(
        notch_action_to_event(&action_event(
            "notch.shelf.preview.item-1",
            ActionValue::Trigger
        )),
        Some(PlatformEvent::ShelfQuickLookRequested)
    );
    assert_eq!(
        notch_action_to_event(&action_event("notch.shelf.clear", ActionValue::Trigger)),
        Some(PlatformEvent::RemoveShelfSelection)
    );
    assert_eq!(
        notch_action_to_event(&action_event(
            "notch.calendar.reminder.rem-1",
            ActionValue::Bool(true)
        )),
        Some(PlatformEvent::ToggleReminder { id: "rem-1".into() })
    );

    assert_eq!(
        notch_action_to_event(&action_event("notch.unknown", ActionValue::Trigger)),
        None
    );
    assert_eq!(
        notch_action_to_event(&action_event("notch.shelf.remove.", ActionValue::Trigger)),
        None
    );
    assert_eq!(
        notch_action_to_event(&action_event(
            "notch.calendar.reminder.",
            ActionValue::Bool(true)
        )),
        None
    );
}
