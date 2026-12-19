//! Native Notch host tests (#131): full phase lifecycle, concave shoulder click-through,
//! typed action round-trips, 300 live ticks with zero commits/diffs and clean teardown.

use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind,
    CalendarWeekSnapshot,
};
use glance_core::config::{AppConfig, CompactPillLayout};
use glance_core::display::NotchGeometry;
use glance_core::machine::{NotchMachine, NotchPhase, NotchTab};
use glance_core::media::{MediaCommand, MediaProvider, MediaTrack, PlaybackState, RepeatMode};
use glance_core::platform::PlatformEvent;
use glance_core::shelf::ShelfEntry;
use glance_core::ui::{ActionValue, NotchViewInput, Reconciler, UiActionEvent, check_invariants};
use glance_design::geometry::Point;
use glance_design::motion::{MotionContext, MotionKind};
use glance_ui_native::backend::UiBackend;
use glance_ui_native::notch_host::NativeNotchHost;
use glance_ui_native::recording::RecordingBackend;

const GEOMETRY: NotchGeometry = NotchGeometry::macbook_pro_default();

fn media_track() -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: Some("com.apple.Music".into()),
        source_label: "Apple Music".into(),
        track_id: "notch-host-track".into(),
        title: "Notch Host Calm".into(),
        artist: "Layer Backend".into(),
        album: "Native".into(),
        duration_secs: 210.0,
        position_secs: 42.0,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(true),
        repeat: Some(RepeatMode::One),
        artwork_key: Some("artwork:notch-host".into()),
    }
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
    let items = vec![CalendarItem {
        id: "notch-host-reminder".into(),
        calendar_id: "reminders".into(),
        title: "Notch follow-up".into(),
        color: CalendarColor::DEFAULT_GREEN,
        start_epoch_secs: 3_600,
        end_epoch_secs: 3_600,
        is_all_day: false,
        kind: CalendarItemKind::Reminder { completed: false },
        utc_offset_secs: None,
    }];
    CalendarWeekSnapshot::new(0, day, bounds, items, 1_000)
}

fn shelf_entries() -> Vec<ShelfEntry> {
    vec![
        ShelfEntry::from_path("/tmp/notch-host-shelf.txt"),
        ShelfEntry::text("Host shelf note").expect("fixture shelf text"),
    ]
}

fn machine(
    phase: NotchPhase,
    tab: NotchTab,
    layout: CompactPillLayout,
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
    machine.set_media_for_scene(Some(media_track()), None, 0.0);
    machine.set_calendar_for_scene(CalendarAuthStatus::Authorized, Some(calendar_week()), 1_000);
    machine.shelf_mut().set_for_scene(shelf, Vec::new());
    machine
}

fn assert_host_clean(host: &NativeNotchHost<RecordingBackend>, motion: &MotionContext) {
    assert!(
        host.invariants().is_empty(),
        "host invariant violations: {:?}",
        host.invariants()
    );
    let tree = host.last_tree().expect("mounted notch tree");
    assert_eq!(host.backend().verify_handles(tree), Vec::new());
    assert_eq!(host.backend().orphan_keys(tree), Vec::new());
    assert_eq!(host.backend().missing_handle_keys(tree), Vec::new());
    assert_eq!(host.handle_count(), tree.nodes.len());
    assert_eq!(host.live_handle_count(), host.backend().live_handle_count());
    assert_eq!(check_invariants(tree, motion, None), Vec::new());
}

fn assert_concave_shoulders_click_through(
    host: &NativeNotchHost<RecordingBackend>,
) -> (bool, bool) {
    let tree = host.last_tree().expect("expanded notch tree");
    let root = tree.root().expect("expanded root");
    let left = Point::new(root.rect.x + 1.0, root.rect.y + 1.0);
    let right = Point::new(root.rect.x + root.rect.width - 1.0, root.rect.y + 1.0);
    let center = Point::new(root.rect.x + root.rect.width * 0.5, root.rect.y + 2.0);
    assert_eq!(
        host.hit_test(left),
        None,
        "left shoulder must click through"
    );
    assert_eq!(
        host.hit_test(right),
        None,
        "right shoulder must click through"
    );
    assert_eq!(
        host.hit_test(center).map(|key| key.as_str()),
        Some(root.key.as_str()),
        "interior shell must hit the notch root"
    );
    (
        host.hit_test(left).is_none(),
        host.hit_test(right).is_none(),
    )
}

#[test]
fn notch_host_lifecycle_has_clean_transitions_shoulders_and_teardown() {
    let motion = MotionContext::new(false);
    let shelf = shelf_entries();
    let closed = machine(
        NotchPhase::WarmDormant,
        NotchTab::Home,
        CompactPillLayout::Full,
        shelf.clone(),
    );
    let closed_input = NotchViewInput::from_machine(&closed);
    let mut host = NativeNotchHost::build(RecordingBackend::new(), &closed_input, &motion);
    assert_eq!(host.commit_count(), 1);
    assert_host_clean(&host, &motion);
    assert!(host.a11y().is_some());
    assert!(
        host.a11y().is_some_and(|a11y| a11y.focus_order.is_empty()),
        "closed notch has no interactive focus order"
    );

    let noop_zero = host.apply(0, &closed_input, &motion);
    assert!(!noop_zero.committed);
    assert_eq!(noop_zero.patch_count(), 0);
    assert_eq!(host.commit_count(), 1);
    let zero_commits = host.commit_count();
    let zero_backend_commits = host.backend().total_commits();

    let sequence = [
        (
            NotchPhase::CompactPill,
            NotchTab::Home,
            CompactPillLayout::Full,
        ),
        (
            NotchPhase::CompactPill,
            NotchTab::Home,
            CompactPillLayout::Minimal,
        ),
        (
            NotchPhase::ExpandedNotch,
            NotchTab::Home,
            CompactPillLayout::Full,
        ),
        (
            NotchPhase::ExpandedNotch,
            NotchTab::Shelf,
            CompactPillLayout::Full,
        ),
        (
            NotchPhase::CompactPill,
            NotchTab::Home,
            CompactPillLayout::Full,
        ),
        (
            NotchPhase::WarmDormant,
            NotchTab::Home,
            CompactPillLayout::Full,
        ),
    ];
    let mut revision = 1u64;
    for (index, (phase, tab, layout)) in sequence.into_iter().enumerate() {
        revision += 1;
        let next = machine(phase, tab, layout, shelf.clone());
        let input = NotchViewInput::from_machine(&next);
        let report = host.apply(revision, &input, &motion);
        assert_eq!(report.revision, revision);
        assert!(
            report.is_clean(),
            "revision {revision} phase {phase:?} violations: {:?}",
            report.violations
        );
        assert_eq!(report.backend_error, None);
        assert!(
            report.committed,
            "revision {revision} phase {phase:?} must diff/commit"
        );
        assert_host_clean(&host, &motion);

        let repeat = host.apply(revision, &input, &motion);
        assert!(!repeat.committed, "repeated revision must not commit");
        assert_eq!(repeat.patch_count(), 0);

        if matches!(phase, NotchPhase::ExpandedNotch) {
            let (left, right) = assert_concave_shoulders_click_through(&host);
            assert!(left && right);
            let a11y = host.a11y().expect("expanded a11y tree");
            assert!(!a11y.focus_order.is_empty());
            if index == 2 {
                assert_eq!(
                    a11y.focus_order
                        .iter()
                        .take(2)
                        .map(|key| key.as_str())
                        .collect::<Vec<_>>(),
                    vec!["notch-tab-home", "notch-tab-shelf"]
                );
            }
        }
    }
    assert_eq!(host.commit_count(), revision);
    assert_eq!(host.commit_count() - zero_commits, 6);
    assert_eq!(host.backend().total_commits() - zero_backend_commits, 6);

    let animations = host.backend().animations();
    assert!(
        animations
            .iter()
            .any(|(key, kind, _)| key.as_str() == "notch-root" && *kind == MotionKind::NotchEnter),
        "expand must animate NotchEnter: {animations:?}"
    );
    assert!(
        animations
            .iter()
            .any(|(key, kind, _)| key.as_str() == "notch-root" && *kind == MotionKind::NotchExit),
        "close must animate NotchExit: {animations:?}"
    );
    assert!(
        animations
            .iter()
            .any(|(_, kind, _)| *kind == MotionKind::TabCapsule),
        "Home -> Shelf must animate TabCapsule: {animations:?}"
    );

    let (handles, live_handles) = host.teardown();
    assert_eq!(handles, 0);
    assert_eq!(live_handles, 0);
}

#[test]
fn notch_host_actions_round_trip_into_platform_events() {
    let motion = MotionContext::new(false);
    let expanded = machine(
        NotchPhase::ExpandedNotch,
        NotchTab::Home,
        CompactPillLayout::Full,
        shelf_entries(),
    );
    let input = NotchViewInput::from_machine(&expanded);
    let mut host = NativeNotchHost::build(RecordingBackend::new(), &input, &motion);

    host.backend_mut().simulate_action(UiActionEvent::new(
        "notch-tab-shelf",
        "notch.tab.shelf",
        ActionValue::Trigger,
    ));
    assert_eq!(
        host.drain_events(),
        vec![PlatformEvent::SelectTab(NotchTab::Shelf)]
    );
    assert!(host.drain_events().is_empty());

    host.backend_mut().simulate_action(UiActionEvent::new(
        "notch-media-play-pause",
        "notch.media.play_pause",
        ActionValue::Bool(false),
    ));
    host.backend_mut().simulate_action(UiActionEvent::new(
        "notch-media-next",
        "notch.media.next",
        ActionValue::Trigger,
    ));
    assert_eq!(
        host.drain_events(),
        vec![
            PlatformEvent::MediaTransport {
                command: MediaCommand::Pause,
                now_secs: 0.0,
            },
            PlatformEvent::MediaTransport {
                command: MediaCommand::NextTrack,
                now_secs: 0.0,
            },
        ]
    );

    host.backend_mut().simulate_action(UiActionEvent::new(
        "notch-shelf-clear",
        "notch.shelf.clear",
        ActionValue::Trigger,
    ));
    host.backend_mut().simulate_action(UiActionEvent::new(
        "notch-shelf-select-0",
        "notch.shelf.select.item-42",
        ActionValue::Trigger,
    ));
    host.backend_mut().simulate_action(UiActionEvent::new(
        "notch-shelf-copy-0",
        "notch.shelf.copy",
        ActionValue::Trigger,
    ));
    host.backend_mut().simulate_action(UiActionEvent::new(
        "notch-shelf-preview-0",
        "notch.shelf.preview",
        ActionValue::Trigger,
    ));
    host.backend_mut().simulate_action(UiActionEvent::new(
        "unknown",
        "not.a.notch.action",
        ActionValue::Trigger,
    ));
    assert_eq!(
        host.drain_events(),
        vec![
            PlatformEvent::RemoveShelfSelection,
            PlatformEvent::SelectShelfItem {
                id: "item-42".into(),
            },
            PlatformEvent::ShelfCopyRequested,
            PlatformEvent::ShelfQuickLookRequested,
        ]
    );
    assert!(host.drain_events().is_empty());

    let (handles, live_handles) = host.teardown();
    assert_eq!(handles, 0);
    assert_eq!(live_handles, 0);
}

#[test]
fn notch_host_three_hundred_live_ticks_commit_and_diff_nothing() {
    let motion = MotionContext::new(false);
    let shelf = shelf_entries();
    let compact = machine(
        NotchPhase::CompactPill,
        NotchTab::Home,
        CompactPillLayout::Full,
        shelf.clone(),
    );
    let compact_input = NotchViewInput::from_machine(&compact);
    let mut host = NativeNotchHost::build(RecordingBackend::new(), &compact_input, &motion);
    assert_host_clean(&host, &motion);
    assert_eq!(host.live_handle_count(), 2);
    let compact_commits = host.commit_count();
    let compact_backend_commits = host.backend().total_commits();
    let compact_tree = host.last_tree().cloned().expect("compact tree");
    let compact_updated = host.backend().updated_handles().len();
    let mut applied_total = 0usize;
    for tick in 0..300u32 {
        let seconds = 42 + tick;
        let phase = tick as f32 * 0.03;
        let applied = host.push_compact_live(
            &format!("0:{seconds:02}"),
            [
                0.5 + 0.4 * phase.sin(),
                0.6 + 0.3 * phase.cos(),
                0.4 + 0.2 * phase.sin(),
            ],
        );
        assert_eq!(applied, 2, "compact live tick {tick}");
        applied_total += applied;
    }
    assert_eq!(applied_total, 600);
    assert_eq!(host.live_update_count(), 600);
    assert_eq!(host.backend().live_updates().len(), 600);
    assert_eq!(host.commit_count(), compact_commits);
    assert_eq!(host.backend().total_commits(), compact_backend_commits);
    assert_eq!(host.backend().updated_handles().len(), compact_updated);
    let compact_after = host.last_tree().cloned().expect("compact tree after ticks");
    assert_eq!(
        Reconciler::diff(Some(&compact_tree), &compact_after, &motion),
        glance_core::ui::PatchList::new()
    );
    assert_host_clean(&host, &motion);

    let expanded = machine(
        NotchPhase::ExpandedNotch,
        NotchTab::Home,
        CompactPillLayout::Full,
        shelf,
    );
    let expanded_input = NotchViewInput::from_machine(&expanded);
    let report = host.apply(2, &expanded_input, &motion);
    assert!(
        report.is_clean(),
        "expanded violations: {:?}",
        report.violations
    );
    assert!(report.committed);
    assert_host_clean(&host, &motion);
    assert_eq!(host.live_handle_count(), 3);
    let expanded_commits = host.commit_count();
    let expanded_backend_commits = host.backend().total_commits();
    let expanded_tree = host.last_tree().cloned().expect("expanded tree");
    let expanded_updated = host.backend().updated_handles().len();
    for tick in 0..300u32 {
        let seconds = 42 + tick;
        let remaining_secs = 210u32.saturating_sub(seconds);
        let fraction = (seconds as f32 / 210.0).clamp(0.0, 1.0);
        let applied = host.push_media_live(
            &format!("0:{seconds:02}"),
            &format!("0:{remaining_secs:02}"),
            fraction,
        );
        assert_eq!(applied, 3, "media live tick {tick}");
        applied_total += applied;
    }
    assert_eq!(applied_total, 1_500);
    assert_eq!(host.live_update_count(), 1_500);
    assert_eq!(host.backend().live_updates().len(), 1_500);
    assert_eq!(host.commit_count(), expanded_commits);
    assert_eq!(host.backend().total_commits(), expanded_backend_commits);
    let expanded_after = host
        .last_tree()
        .cloned()
        .expect("expanded tree after ticks");
    assert_eq!(
        Reconciler::diff(Some(&expanded_tree), &expanded_after, &motion),
        glance_core::ui::PatchList::new()
    );
    assert_eq!(host.backend().updated_handles().len(), expanded_updated);
    assert_host_clean(&host, &motion);

    let (handles, live_handles) = host.teardown();
    assert_eq!(handles, 0);
    assert_eq!(live_handles, 0);
}
