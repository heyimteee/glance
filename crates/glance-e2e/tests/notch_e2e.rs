//! Seam-3: renderer-independent notch end-to-end parity suite.
//!
//! Every scenario talks to [`glance_e2e::NotchDriver`] only: it dispatches platform events,
//! advances virtual time, and inspects the observable content model. There are no Rune types
//! here, so the identical suite can drive the v1.4.0 native notch once its driver implements
//! the same trait (swap [`open_driver`] for the native factory; no scenario changes).

use std::time::Duration;

use glance_e2e::{
    BatterySnapshot, CalendarAuthStatus, DropZone, MediaProvider, MediaTrack, NotchContent,
    NotchDriver, PlatformEvent, PlaybackState, ShelfEntry, core_driver_with_default_display,
    default_display,
};

/// v1.3.0 spec (#52 / NotchConfig::default): hover reveal, collapse grace, GPU release and
/// deep-dormant parking timings. These are independent literals, not read back from the code.
const HOVER_DELAY: Duration = Duration::from_millis(100);
const LEAVE_GRACE: Duration = Duration::from_millis(300);
const GPU_RELEASE: Duration = Duration::from_secs(3);
const DEEP_DORMANT: Duration = Duration::from_secs(60);

/// The one line a v1.4.0 native test run changes.
fn open_driver() -> Box<dyn NotchDriver> {
    glance_e2e::live::live_driver_if_enabled().unwrap_or_else(core_driver_with_default_display)
}

fn advance(driver: &mut dyn NotchDriver, duration: Duration) {
    driver.advance(duration);
}

fn content(driver: &dyn NotchDriver) -> NotchContent {
    driver.content()
}

/// A real app needs a little scheduling tolerance around a deadline; the virtual driver is exact.
fn just_before(driver: &dyn NotchDriver, deadline: Duration) -> Duration {
    deadline.saturating_sub(driver.timing_slack() + Duration::from_millis(1))
}

fn just_after(driver: &dyn NotchDriver, _deadline: Duration) -> Duration {
    driver.timing_slack() + Duration::from_millis(1)
}

/// Synthetic hover debounce plus the normal reveal delay, with the live driver's slack.
fn synthetic_then_hover(driver: &mut dyn NotchDriver) {
    let delay = Duration::from_millis(120) + HOVER_DELAY + just_after(driver, Duration::ZERO);
    advance(driver, delay);
}

#[test]
fn startup_rests_warm_dormant_with_no_visible_surface_and_asleep_timers() {
    let driver = open_driver();
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);
    let content = content(driver.as_ref());
    assert!(!content.overlay_visible);
    assert!(!content.gpu_parked);
    assert!(content.passive_monitor);
    assert_eq!(content.dimensions, Some((680.0, 44.0)));
    assert!(!content.paste_shortcut_registered);
}

#[test]
fn hovering_reveals_the_expanded_notch_only_after_the_hover_delay() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::PointerEnteredNotch);

    let before = just_before(driver.as_ref(), HOVER_DELAY);
    advance(driver.as_mut(), before);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);

    let after = just_after(driver.as_ref(), HOVER_DELAY);
    advance(driver.as_mut(), after);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
    let content = content(driver.as_ref());
    assert!(content.overlay_visible);
    assert_eq!(content.dimensions, Some((680.0, 220.0)));
    assert_eq!(content.tab, glance_e2e::NotchTab::Home);
    assert!(content.paste_shortcut_registered);
    assert!(
        !content.keyboard_owned,
        "hover must never take keyboard focus"
    );
}

#[test]
fn leaving_before_the_delay_cancels_the_reveal() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), Duration::from_millis(40));
    driver.dispatch(PlatformEvent::PointerLeftNotch);
    advance(driver.as_mut(), HOVER_DELAY + LEAVE_GRACE);

    assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);
    assert!(!content(driver.as_ref()).overlay_visible);
}

#[test]
fn leaving_the_expanded_notch_collapses_after_the_grace_period() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), HOVER_DELAY);

    driver.dispatch(PlatformEvent::PointerLeftNotch);
    let before = just_before(driver.as_ref(), LEAVE_GRACE);
    advance(driver.as_mut(), before);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);

    let after = just_after(driver.as_ref(), LEAVE_GRACE);
    advance(driver.as_mut(), after);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);
    assert!(!content(driver.as_ref()).paste_shortcut_registered);

    // Warm Dormant retains its surface, then releases the GPU device after three seconds.
    assert!(!content(driver.as_ref()).overlay_visible);
    advance(driver.as_mut(), GPU_RELEASE);
    assert!(content(driver.as_ref()).gpu_parked);

    // The long quiet timer parks the surface.
    advance(driver.as_mut(), DEEP_DORMANT);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::DeepDormant);
    assert!(content(driver.as_ref()).gpu_parked);
    assert!(driver.timers().is_empty(), "DeepDormant owns zero timers");
}

#[test]
fn clicking_toggles_the_notch_and_escape_dismisses_it() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::NotchClicked);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);

    driver.dispatch(PlatformEvent::EscapePressed);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);

    driver.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
    driver.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);
}

#[test]
fn the_default_display_is_the_macbook_notch() {
    let display = default_display();
    assert_eq!(display.display_id, 42);
    assert!(display.safe_area_top > 0.0);
}

// ---------------------------------------------------------------------------
// Media, battery and live activity
// ---------------------------------------------------------------------------

fn track(state: PlaybackState, title: &str) -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: MediaProvider::AppleMusic.bundle_id().map(str::to_string),
        source_label: String::new(),
        track_id: format!("id-{title}"),
        title: title.into(),
        artist: "M83".into(),
        album: String::new(),
        duration_secs: 243.0,
        position_secs: 45.0,
        position_timestamp_secs: 1_000.0,
        position_known: true,
        playback_state: state,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(glance_e2e::RepeatMode::Off),
        artwork_key: None,
    }
}

#[test]
fn playback_appears_as_a_compact_pill_and_pause_returns_to_dormant() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        PlaybackState::Playing,
        "Midnight City",
    )));

    assert_eq!(driver.phase(), glance_e2e::NotchPhase::CompactPill);
    let view = content(driver.as_ref());
    assert_eq!(view.dimensions, Some((680.0, 52.0)));
    assert!(view.media_active);
    let media = view.media.expect("compact pill shows the current track");
    assert_eq!(media.title, "Midnight City");
    assert!(media.playing);

    // A pause keeps the pill for the bounded grace, then returns to Warm Dormant.
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        PlaybackState::Paused,
        "Midnight City",
    )));
    let before = just_before(driver.as_ref(), Duration::from_secs(5));
    advance(driver.as_mut(), before);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::CompactPill);
    let after = just_after(driver.as_ref(), Duration::from_secs(5));
    advance(driver.as_mut(), after);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);
    assert!(!content(driver.as_ref()).media_active);
}

// REG-024: see docs/regressions.md
#[test]
fn hour_long_media_still_shows_the_pill_and_opens_on_hover() {
    let mut driver = open_driver();
    let mut long = track(PlaybackState::Playing, "Long video");
    long.duration_secs = 5_316.0;
    long.position_secs = 1_335.0;
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(long));

    assert_eq!(driver.phase(), glance_e2e::NotchPhase::CompactPill);
    let compact = content(driver.as_ref());
    assert_eq!(compact.dimensions, Some((680.0, 52.0)));
    assert!(compact.media_active);
    let media = compact.media.expect("hour track media");
    assert!((media.duration_secs - 5_316.0).abs() < 0.01);
    assert!((media.position_secs - 1_335.0).abs() < 0.01);
    assert!(media.playing);

    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    let slack = driver.timing_slack();
    advance(
        driver.as_mut(),
        HOVER_DELAY + slack + Duration::from_millis(1),
    );
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
    assert!(content(driver.as_ref()).overlay_visible);

    // Ten hours uses the two-digit-hour format but the same reveal path.
    let mut ten_hours = track(PlaybackState::Playing, "Ten hour stream");
    ten_hours.duration_secs = 36_000.0;
    ten_hours.position_secs = 35_999.0;
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(ten_hours));
    let media = content(driver.as_ref()).media.expect("10 h media");
    assert!((media.duration_secs - 36_000.0).abs() < 0.01);
}

#[test]
fn clearing_playback_drops_the_compact_pill_immediately() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        PlaybackState::Playing,
        "Horizon",
    )));
    driver.dispatch(PlatformEvent::MediaPlaybackCleared);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);
    assert!(content(driver.as_ref()).media.is_none());
}

#[test]
fn a_transient_battery_alert_uses_the_compact_battery_pill_and_auto_dismisses() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
        80, true, false, false, None,
    ))));
    assert_eq!(
        driver.phase(),
        glance_e2e::NotchPhase::WarmDormant,
        "the first battery snapshot must not alert"
    );

    driver.dispatch(PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
        80, false, false, false, None,
    ))));
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::CompactPill);
    let view = content(driver.as_ref());
    assert_eq!(
        view.battery_alert,
        Some(glance_e2e::BatteryAlertKind::Unplugged)
    );
    assert_eq!(view.dimensions, Some((680.0, 52.0)));

    advance(driver.as_mut(), Duration::from_secs(3));
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);
    assert_eq!(content(driver.as_ref()).battery_alert, None);
}

// ---------------------------------------------------------------------------
// Scoped Cmd+V and Shelf keyboard mode
// ---------------------------------------------------------------------------

#[test]
fn the_scoped_paste_hotkey_lives_exactly_while_the_pointer_is_over_the_open_notch() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), HOVER_DELAY);
    assert!(content(driver.as_ref()).paste_shortcut_registered);

    driver.dispatch(PlatformEvent::PointerLeftNotch);
    assert!(
        !content(driver.as_ref()).paste_shortcut_registered,
        "the chord must be released on the first leave event, before the collapse grace"
    );

    // A press after the release is ignored: no pasteboard read, no tab switch.
    driver.take_actions();
    driver.dispatch(PlatformEvent::ShelfPasteHotkeyPressed);
    assert!(
        !driver
            .take_actions()
            .iter()
            .any(|action| matches!(action, glance_e2e::PlatformCommand::ReadShelfPasteboard))
    );
}

#[test]
fn the_scoped_paste_hotkey_switches_home_to_shelf_without_taking_keys() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), HOVER_DELAY);
    driver.take_actions();

    driver.dispatch(PlatformEvent::ShelfPasteHotkeyPressed);
    let actions = driver.take_actions();
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
    assert_eq!(content(driver.as_ref()).tab, glance_e2e::NotchTab::Shelf);
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, glance_e2e::PlatformCommand::ReadShelfPasteboard))
    );
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, glance_e2e::PlatformCommand::RequestOverlayKeys)),
        "the hover-scoped chord never becomes a keyboard mode"
    );
    assert!(!content(driver.as_ref()).keyboard_owned);
}

#[test]
fn selecting_the_shelf_tab_is_the_only_hover_path_that_takes_keys() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), HOVER_DELAY);
    driver.take_actions();
    assert!(!content(driver.as_ref()).keyboard_owned);

    driver.dispatch(PlatformEvent::SelectTab(glance_e2e::NotchTab::Shelf));
    assert!(content(driver.as_ref()).keyboard_owned);
    driver.dispatch(PlatformEvent::EscapePressed);
    assert!(!content(driver.as_ref()).keyboard_owned);
}

// ---------------------------------------------------------------------------
// Shelf model through the running app
// ---------------------------------------------------------------------------

fn text_entries(count: usize) -> Vec<ShelfEntry> {
    (0..count)
        .map(|index| ShelfEntry::text(format!("note {index}")).expect("valid shelf text entry"))
        .collect()
}

#[test]
fn shelf_selection_copy_and_delete_follow_the_v130_multi_select_rules() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), HOVER_DELAY);
    driver.dispatch(PlatformEvent::ShelfItemsLoaded(text_entries(3)));
    driver.dispatch(PlatformEvent::SelectTab(glance_e2e::NotchTab::Shelf));

    let ids: Vec<String> = content(driver.as_ref()).shelf.visible_ids;
    assert_eq!(ids.len(), 3);

    driver.dispatch(PlatformEvent::SelectShelfItem { id: ids[0].clone() });
    driver.dispatch(PlatformEvent::ExtendShelfSelection { id: ids[1].clone() });
    assert_eq!(content(driver.as_ref()).shelf.selected_ids.len(), 2);

    driver.take_actions();
    driver.dispatch(PlatformEvent::ShelfCopyRequested);
    let actions = driver.take_actions();
    let copies: Vec<_> = actions
        .iter()
        .filter_map(|action| match action {
            glance_e2e::PlatformCommand::WritePasteboardSelection { items } => Some(items.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        copies.len(),
        1,
        "one clipboard write for the whole selection"
    );
    assert_eq!(copies[0].len(), 2);
    assert!(matches!(
        copies[0][0],
        glance_e2e::ShelfClipboardItem::Text(_)
    ));

    driver.dispatch(PlatformEvent::RemoveShelfSelection);
    assert_eq!(content(driver.as_ref()).shelf.items, 1);
}

#[test]
fn shelf_paging_keeps_four_tiles_per_page() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), HOVER_DELAY);
    driver.dispatch(PlatformEvent::ShelfItemsLoaded(text_entries(5)));
    driver.dispatch(PlatformEvent::SelectTab(glance_e2e::NotchTab::Shelf));

    assert_eq!(content(driver.as_ref()).shelf.visible_ids.len(), 4);
    assert_eq!(content(driver.as_ref()).shelf.page_count, 2);
    driver.dispatch(PlatformEvent::SetShelfPage { page: 1 });
    assert_eq!(content(driver.as_ref()).shelf.visible_ids.len(), 1);
    assert_eq!(content(driver.as_ref()).shelf.page, 1);
}

// ---------------------------------------------------------------------------
// Drag and drop
// ---------------------------------------------------------------------------

fn temp_files() -> (std::path::PathBuf, Vec<std::path::PathBuf>) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "glance-e2e-drop-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("create temp drop dir");
    let paths = (0..2)
        .map(|index| {
            let path = dir.join(format!("file-{index}.txt"));
            std::fs::write(&path, b"drop me").expect("write temp drop file");
            path
        })
        .collect();
    (dir, paths)
}

#[test]
fn a_file_drag_wakes_straight_onto_the_shelf_and_a_drop_stages_files() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::DragEnteredNotch);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
    assert_eq!(content(driver.as_ref()).tab, glance_e2e::NotchTab::Shelf);
    assert!(content(driver.as_ref()).drop.active);

    let (dir, paths) = temp_files();
    driver.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::Shelf,
        paths,
    });
    let content_after = content(driver.as_ref());
    assert_eq!(content_after.shelf.items, 2);
    assert!(!content_after.drop.active);
    assert!(content_after.overlay_visible);

    std::fs::remove_dir_all(dir).expect("clean temp drop dir");
}

#[test]
fn an_airdrop_drop_starts_a_share_and_never_stages_the_shelf() {
    let mut driver = open_driver();
    let (dir, paths) = temp_files();
    driver.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::AirDrop,
        paths,
    });

    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
    assert_eq!(content(driver.as_ref()).tab, glance_e2e::NotchTab::Shelf);
    assert!(content(driver.as_ref()).share_active);
    assert!(content(driver.as_ref()).close_fenced);
    assert_eq!(content(driver.as_ref()).shelf.items, 0);
    let actions = driver.take_actions();
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, glance_e2e::PlatformCommand::ShareItems { .. }))
    );
    std::fs::remove_dir_all(dir).expect("clean temp drop dir");
}

#[test]
fn a_rejected_payload_opens_a_visible_bounded_reason() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::DropPayloadRejected {
        zone: DropZone::Shelf,
        message: "image is larger than 32 MB".into(),
    });
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
    assert_eq!(content(driver.as_ref()).tab, glance_e2e::NotchTab::Shelf);
    assert_eq!(
        content(driver.as_ref()).drop.rejection.as_deref(),
        Some("image is larger than 32 MB")
    );
}

// ---------------------------------------------------------------------------
// Displays, full screen and suspension
// ---------------------------------------------------------------------------

#[test]
fn losing_every_display_suspends_the_notch_and_restoring_one_recovers_it() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::DisplaysChanged(Vec::new()));
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::DeepDormant);
    let suspended = content(driver.as_ref());
    assert!(!suspended.overlay_visible);
    assert!(!suspended.passive_monitor);

    driver.dispatch(PlatformEvent::DisplaysChanged(vec![default_display()]));
    assert_eq!(
        driver.phase(),
        glance_e2e::NotchPhase::DeepDormant,
        "an idle reconnect keeps the GPU parked; the next hover warms it"
    );
    assert!(content(driver.as_ref()).passive_monitor);
}

#[test]
fn fullscreen_suppresses_automatic_live_activity_but_not_manual_hover() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        PlaybackState::Playing,
        "Horizon",
    )));
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::CompactPill);

    driver.dispatch(PlatformEvent::FullscreenStateChanged(vec![
        glance_e2e::DisplayFullscreenState {
            display_uuid: default_display().uuid,
            is_fullscreen: true,
            app_bundle_ids: vec!["com.apple.Safari".into()],
        },
    ]));
    assert_eq!(
        driver.phase(),
        glance_e2e::NotchPhase::WarmDormant,
        "automatic compact activity hides under full screen"
    );

    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), HOVER_DELAY);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
}

// REG-011
#[test]
fn a_no_artist_browser_video_survives_fullscreen_auto_hide_and_hover() {
    // Chrome publishes `title: "Netflix", artist: ""` and elapsed 0 with a real
    // measurement age. The compact pill is suppressed while Chrome owns a full-screen Space
    // (the user's Full-Screen Auto-Hide policy is Any App), but the media must not be dropped:
    // a deliberate hover opens the expanded player with the film, play state and clock intact.
    let mut driver = open_driver();
    let mut video = track(PlaybackState::Playing, "Netflix");
    video.provider = MediaProvider::MediaRemote;
    video.source_bundle_id = Some("com.google.Chrome".into());
    video.source_label = "Google Chrome".into();
    video.artist.clear();
    video.album.clear();
    video.duration_secs = 8_683.966_958;
    video.position_secs = 1_470.18;
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(video));

    assert_eq!(driver.phase(), glance_e2e::NotchPhase::CompactPill);
    let compact = content(driver.as_ref());
    let media = compact.media.expect("compact pill carries the video");
    assert_eq!(media.title, "Netflix");
    assert_eq!(media.artist, "");
    assert!(media.playing);

    driver.dispatch(PlatformEvent::FullscreenStateChanged(vec![
        glance_e2e::DisplayFullscreenState {
            display_uuid: default_display().uuid,
            is_fullscreen: true,
            app_bundle_ids: vec!["com.google.Chrome".into()],
        },
    ]));
    assert_eq!(
        driver.phase(),
        glance_e2e::NotchPhase::WarmDormant,
        "full-screen auto-hide suppresses the automatic pill"
    );
    assert!(content(driver.as_ref()).media_active);

    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), HOVER_DELAY);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
    let expanded = content(driver.as_ref());
    let media = expanded
        .media
        .expect("a deliberate hover must still show the browser video");
    assert_eq!(media.title, "Netflix");
    assert_eq!(media.artist, "");
    assert!(media.playing);
    assert!((media.duration_secs - 8_683.966_958).abs() < 1e-6);
}

#[test]
fn fullscreen_hides_the_pill_but_a_hover_after_settings_still_opens() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        PlaybackState::Playing,
        "Horizon",
    )));
    driver.dispatch(PlatformEvent::FullscreenStateChanged(vec![
        glance_e2e::DisplayFullscreenState {
            display_uuid: default_display().uuid,
            is_fullscreen: true,
            app_bundle_ids: vec!["com.apple.Safari".into()],
        },
    ]));
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);

    driver.dispatch(PlatformEvent::SettingsOpened);
    driver.dispatch(PlatformEvent::SettingsClosed);
    // Closing Settings released the device; the cursor is parked in the band.
    driver.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    synthetic_then_hover(driver.as_mut());
    assert_eq!(
        driver.phase(),
        glance_e2e::NotchPhase::ExpandedNotch,
        "full-screen auto-hide hides the pill, never the deliberate hover"
    );
}

// REG-028: see docs/regressions.md
#[test]
fn fullscreen_never_wedges_hover_after_the_idle_gpu_release() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::FullscreenStateChanged(vec![
        glance_e2e::DisplayFullscreenState {
            display_uuid: default_display().uuid,
            is_fullscreen: true,
            app_bundle_ids: vec!["com.apple.Safari".into()],
        },
    ]));
    advance(driver.as_mut(), GPU_RELEASE);
    assert!(content(driver.as_ref()).gpu_parked);
    driver.take_actions();

    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    assert!(
        driver
            .take_actions()
            .iter()
            .any(|action| matches!(action, glance_e2e::PlatformCommand::PrewarmOverlay)),
        "a released shell must prewarm on hover even in full screen"
    );
    advance(driver.as_mut(), HOVER_DELAY);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
    assert!(!content(driver.as_ref()).gpu_parked);
}

// ---------------------------------------------------------------------------
// Timers, prewarm and teardown
// ---------------------------------------------------------------------------

#[test]
fn a_released_warm_shell_prewarms_during_the_hover_delay_then_expands() {
    let mut driver = open_driver();
    advance(driver.as_mut(), GPU_RELEASE);
    assert!(content(driver.as_ref()).gpu_parked);
    driver.take_actions();

    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    let actions = driver.take_actions();
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, glance_e2e::PlatformCommand::PrewarmOverlay))
    );
    assert!(content(driver.as_ref()).surface_warm);
    assert!(!content(driver.as_ref()).overlay_visible);

    driver.dispatch(PlatformEvent::PointerLeftNotch);
    assert!(!content(driver.as_ref()).gpu_parked);
    assert!(
        driver
            .timers()
            .iter()
            .any(|timer| timer.kind == glance_e2e::TimerKind::GpuRelease),
        "a brush that never expands re-arms the three-second release"
    );
    advance(driver.as_mut(), GPU_RELEASE);
    assert!(content(driver.as_ref()).gpu_parked);
    assert!(!content(driver.as_ref()).surface_warm);
}

#[test]
fn a_wake_armed_inside_the_band_synthesizes_a_hover_after_the_debounce() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::DeepDormant);

    // Force-park is a deliberate dismissal; a real pointer leave clears it, exactly like
    // the user moving the cursor off the notch.
    driver.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: false,
    });
    driver.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    assert!(content(driver.as_ref()).surface_warm);
    let before = just_before(driver.as_ref(), Duration::from_millis(220));
    advance(driver.as_mut(), before);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::DeepDormant);
    let after = just_after(driver.as_ref(), Duration::from_millis(220));
    advance(driver.as_mut(), after);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
}

// REG-105: see docs/regressions.md
#[test]
fn quitting_tears_down_timers_share_and_the_paste_hotkey() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), HOVER_DELAY);
    driver.take_actions();
    driver.dispatch(PlatformEvent::TrayAction(glance_e2e::TrayAction::Quit));

    assert!(!content(driver.as_ref()).keyboard_owned);
    assert!(!content(driver.as_ref()).paste_shortcut_registered);
    assert!(driver.timers().is_empty());
    assert!(
        driver
            .take_actions()
            .iter()
            .any(|action| matches!(action, glance_e2e::PlatformCommand::QuitApp))
    );
}

#[test]
fn settings_and_capture_toggles_dispatch_the_expected_actions() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::TrayAction(
        glance_e2e::TrayAction::OpenMemoryMonitor,
    ));
    assert!(driver.take_actions().iter().any(|action| matches!(
        action,
        glance_e2e::PlatformCommand::OpenSettings {
            tab: glance_e2e::SettingsTab::MemoryAndPerformance
        }
    )));

    driver.dispatch(PlatformEvent::TrayAction(
        glance_e2e::TrayAction::ToggleExcludeFromCapture,
    ));
    let actions = driver.take_actions();
    assert!(actions.iter().any(|action| matches!(
        action,
        glance_e2e::PlatformCommand::SetExcludeFromCapture { excluded: true }
    )));
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, glance_e2e::PlatformCommand::SaveConfig(_)))
    );
}

// REG-027: see docs/regressions.md
#[test]
fn settings_suspends_hover_and_every_close_rearms_it() {
    let mut driver = open_driver();
    for cycle in 0..3 {
        driver.dispatch(PlatformEvent::SettingsOpened);
        assert!(
            !content(driver.as_ref()).passive_monitor,
            "cycle {cycle}: Settings must disarm the hover wake"
        );
        driver.dispatch(PlatformEvent::PointerEnteredNotch);
        advance(driver.as_mut(), HOVER_DELAY * 2);
        assert_ne!(
            driver.phase(),
            glance_e2e::NotchPhase::ExpandedNotch,
            "cycle {cycle}: hover must never open the notch over Settings"
        );

        driver.dispatch(PlatformEvent::SettingsClosed);
        assert!(
            content(driver.as_ref()).passive_monitor,
            "cycle {cycle}: closing Settings must arm the hover wake again"
        );
        driver.dispatch(PlatformEvent::PointerEnteredNotch);
        advance(driver.as_mut(), HOVER_DELAY);
        assert_eq!(
            driver.phase(),
            glance_e2e::NotchPhase::ExpandedNotch,
            "cycle {cycle}: the first hover after Settings closes must open"
        );
        driver.dispatch(PlatformEvent::PointerLeftNotch);
        advance(driver.as_mut(), LEAVE_GRACE);
        assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);
    }
}

// REG-026: see docs/regressions.md
#[test]
fn closing_settings_with_the_cursor_parked_in_the_band_still_opens_on_hover() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::SettingsOpened);
    driver.dispatch(PlatformEvent::SettingsClosed);
    // The native monitor announces its re-arm while the cursor is already in the band.
    driver.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    synthetic_then_hover(driver.as_mut());
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
}

#[test]
fn a_preview_dismissal_inside_settings_does_not_fence_the_next_hover() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::SettingsOpened);
    driver.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
    driver.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);

    driver.dispatch(PlatformEvent::SettingsClosed);
    driver.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: true,
    });
    synthetic_then_hover(driver.as_mut());
    assert_eq!(
        driver.phase(),
        glance_e2e::NotchPhase::ExpandedNotch,
        "a Preview collapse must not swallow the next hover"
    );
}

#[test]
fn a_menu_toggle_dismissal_with_the_pointer_outside_does_not_fence_hover() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
    // The tray item toggled the notch; the pointer was never inside the band.
    driver.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: false,
    });
    driver.dispatch(PlatformEvent::ToggleNotch);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);

    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), HOVER_DELAY);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
}

// REG-025: see docs/regressions.md
#[test]
fn parking_the_notch_twice_does_not_fence_hover() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::ForceDeepDormant);
    driver.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::DeepDormant);

    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), HOVER_DELAY);
    assert_eq!(
        driver.phase(),
        glance_e2e::NotchPhase::ExpandedNotch,
        "Settings > Park now must not leave a dismissal fence behind"
    );
}

#[test]
fn switching_from_the_shelf_back_to_home_releases_keyboard_mode() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), HOVER_DELAY);
    driver.dispatch(PlatformEvent::SelectTab(glance_e2e::NotchTab::Shelf));
    assert!(content(driver.as_ref()).keyboard_owned);

    driver.take_actions();
    driver.dispatch(PlatformEvent::SelectTab(glance_e2e::NotchTab::Home));
    assert_eq!(content(driver.as_ref()).tab, glance_e2e::NotchTab::Home);
    assert!(
        !content(driver.as_ref()).keyboard_owned,
        "leaving the Shelf must return the keys to the app underneath"
    );
    assert!(
        driver
            .take_actions()
            .iter()
            .any(|action| matches!(action, glance_e2e::PlatformCommand::ReleaseOverlayKeys))
    );
}

// ---------------------------------------------------------------------------
// Calendar and reminders
// ---------------------------------------------------------------------------

const WEEK_START_UTC: i64 = 1_795_392_000; // 2026-11-23 00:00 UTC, Monday
const DAY_START_UTC: i64 = 1_795_478_400; // 2026-11-24 00:00 UTC, Tuesday
const HOUR: i64 = 3_600;

fn calendar_snapshot() -> glance_e2e::CalendarWeekSnapshot {
    let labels = [
        ("MON", "23"),
        ("TUE", "24"),
        ("WED", "25"),
        ("THU", "26"),
        ("FRI", "27"),
        ("SAT", "28"),
        ("SUN", "29"),
    ];
    let bounds = labels
        .into_iter()
        .enumerate()
        .map(|(index, (weekday, date))| glance_e2e::CalendarDayBounds {
            start_epoch_secs: WEEK_START_UTC + index as i64 * 24 * HOUR,
            end_epoch_secs: WEEK_START_UTC + (index as i64 + 1) * 24 * HOUR,
            utc_offset_secs: 0,
            weekday_label: weekday.into(),
            date_label: date.into(),
        })
        .collect();
    glance_e2e::CalendarWeekSnapshot::new(
        0,
        DAY_START_UTC + 24 * HOUR,
        bounds,
        vec![
            glance_e2e::CalendarItem {
                id: "ev-standup".into(),
                calendar_id: "cal-work".into(),
                title: "Morning Standup".into(),
                color: glance_e2e::CalendarColor::DEFAULT_BLUE,
                start_epoch_secs: DAY_START_UTC + 10 * HOUR,
                end_epoch_secs: DAY_START_UTC + 10 * HOUR + 1_800,
                is_all_day: false,
                kind: glance_e2e::CalendarItemKind::Event,
                utc_offset_secs: None,
            },
            glance_e2e::CalendarItem {
                id: "rem-ship".into(),
                calendar_id: "cal-reminders".into(),
                title: "Ship v1.3.1".into(),
                color: glance_e2e::CalendarColor::DEFAULT_ORANGE,
                start_epoch_secs: DAY_START_UTC + 15 * HOUR,
                end_epoch_secs: DAY_START_UTC + 15 * HOUR,
                is_all_day: false,
                kind: glance_e2e::CalendarItemKind::Reminder { completed: false },
                utc_offset_secs: None,
            },
        ],
        DAY_START_UTC + 10 * HOUR,
    )
}

#[test]
fn calendar_grant_shows_the_week_without_a_relaunch() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::SetCalendarEnabled(true));
    driver.take_actions();
    let content_before = content(driver.as_ref());
    assert!(content_before.calendar.enabled);
    assert!(content_before.calendar.grant_prompt);

    driver.dispatch(PlatformEvent::CalendarAccessRequested);
    assert!(
        driver
            .take_actions()
            .iter()
            .any(|action| matches!(action, glance_e2e::PlatformCommand::RequestCalendarAccess))
    );

    driver.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    assert!(driver.take_actions().iter().any(|action| matches!(
        action,
        glance_e2e::PlatformCommand::RefreshCalendar {
            week: glance_e2e::CalendarWeekRequest::Today
        }
    )));

    driver.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: calendar_snapshot(),
        now_epoch_secs: DAY_START_UTC + 10 * HOUR,
    });
    let view = content(driver.as_ref());
    assert!(!view.calendar.grant_prompt);
    assert_eq!(view.calendar.days, 7);
    assert_eq!(view.calendar.items, 2);
    assert_eq!(view.calendar.selected_day, 1);
    assert_eq!(view.calendar.week_offset, 0);
}

#[test]
fn calendar_day_and_week_navigation_matches_the_loaded_week() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::SetCalendarEnabled(true));
    driver.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    driver.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: calendar_snapshot(),
        now_epoch_secs: DAY_START_UTC + 10 * HOUR,
    });

    driver.dispatch(PlatformEvent::SelectCalendarDay { index: 3 });
    assert_eq!(content(driver.as_ref()).calendar.selected_day, 3);

    driver.take_actions();
    driver.dispatch(PlatformEvent::SelectCalendarWeek { week_offset: -1 });
    assert_eq!(content(driver.as_ref()).calendar.week_offset, -1);
    assert!(driver.take_actions().iter().any(|action| matches!(
        action,
        glance_e2e::PlatformCommand::RefreshCalendar {
            week: glance_e2e::CalendarWeekRequest::Offset(-1)
        }
    )));

    driver.dispatch(PlatformEvent::CalendarToday);
    assert_eq!(content(driver.as_ref()).calendar.week_offset, 0);
}

#[test]
fn toggling_a_reminder_persists_optimistically_and_failure_reverts_only_that_row() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::SetCalendarEnabled(true));
    driver.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    driver.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: calendar_snapshot(),
        now_epoch_secs: DAY_START_UTC + 10 * HOUR,
    });
    driver.take_actions();

    driver.dispatch(PlatformEvent::ToggleReminder {
        id: "rem-ship".into(),
    });
    assert!(driver.take_actions().iter().any(|action| matches!(
        action,
        glance_e2e::PlatformCommand::SetReminderCompleted {
            id,
            completed: true
        } if id == "rem-ship"
    )));
    assert_eq!(driver.content().calendar.items, 2);

    driver.dispatch(PlatformEvent::CalendarReminderSaveFailed {
        id: "rem-ship".into(),
        reverted_completed: false,
    });
    assert!(
        !driver
            .take_actions()
            .iter()
            .any(|action| matches!(action, glance_e2e::PlatformCommand::RefreshCalendar { .. })),
        "a failed save must not refetch the week"
    );
}

// ---------------------------------------------------------------------------
// Share, Quick Look and multi-selection payloads
// ---------------------------------------------------------------------------

#[test]
fn a_share_completion_collapses_only_after_the_pointer_has_left() {
    let mut driver = open_driver();
    let (dir, paths) = temp_files();
    driver.dispatch(PlatformEvent::DropFilesDropped {
        zone: DropZone::AirDrop,
        paths,
    });
    let actions = driver.take_actions();
    let session_id = actions
        .iter()
        .find_map(|action| match action {
            glance_e2e::PlatformCommand::ShareItems { session_id, .. } => Some(*session_id),
            _ => None,
        })
        .expect("airdrop share starts");

    driver.dispatch(PlatformEvent::PointerLeftNotch);
    driver.dispatch(PlatformEvent::ShareCompleted { session_id });
    advance(driver.as_mut(), LEAVE_GRACE);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);
    assert!(!content(driver.as_ref()).share_active);
    std::fs::remove_dir_all(dir).expect("clean temp drop dir");
}

#[test]
fn quick_look_previews_the_selection_and_only_restores_keys_when_glance_still_owns_them() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), HOVER_DELAY);
    driver.dispatch(PlatformEvent::ShelfItemsLoaded(text_entries(3)));
    driver.dispatch(PlatformEvent::SelectTab(glance_e2e::NotchTab::Shelf));
    let ids = content(driver.as_ref()).shelf.visible_ids;
    driver.dispatch(PlatformEvent::SelectShelfItem { id: ids[0].clone() });
    driver.dispatch(PlatformEvent::ToggleShelfSelection { id: ids[2].clone() });

    driver.take_actions();
    driver.dispatch(PlatformEvent::ShelfQuickLookRequested);
    let previews: Vec<_> = driver
        .take_actions()
        .into_iter()
        .filter_map(|action| match action {
            glance_e2e::PlatformCommand::PreviewShelfItems { entries } => Some(entries.len()),
            _ => None,
        })
        .collect();
    assert_eq!(previews, vec![2]);

    driver.take_actions();
    driver.dispatch(PlatformEvent::ShelfQuickLookClosed { resume_keys: false });
    assert!(
        !driver
            .take_actions()
            .iter()
            .any(|action| matches!(action, glance_e2e::PlatformCommand::RequestOverlayKeys)),
        "closing after an app switch must never steal the keys back"
    );
    driver.dispatch(PlatformEvent::ShelfQuickLookClosed { resume_keys: true });
    assert!(
        driver
            .take_actions()
            .iter()
            .any(|action| matches!(action, glance_e2e::PlatformCommand::RequestOverlayKeys))
    );
}

#[test]
fn cmd_c_writes_files_and_texts_in_visual_order() {
    let mut driver = open_driver();
    let (dir, paths) = temp_files();
    let files: Vec<ShelfEntry> = paths.iter().map(ShelfEntry::from_path).collect();
    let mut entries = files;
    entries.push(ShelfEntry::text("hello shelf").expect("valid text"));
    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), HOVER_DELAY);
    driver.dispatch(PlatformEvent::ShelfItemsLoaded(entries));
    driver.dispatch(PlatformEvent::SelectTab(glance_e2e::NotchTab::Shelf));
    let ids = content(driver.as_ref()).shelf.visible_ids;
    driver.dispatch(PlatformEvent::SelectShelfItem { id: ids[0].clone() });
    driver.dispatch(PlatformEvent::ToggleShelfSelection { id: ids[2].clone() });

    driver.take_actions();
    driver.dispatch(PlatformEvent::ShelfCopyRequested);
    let items = driver
        .take_actions()
        .into_iter()
        .find_map(|action| match action {
            glance_e2e::PlatformCommand::WritePasteboardSelection { items } => Some(items),
            _ => None,
        })
        .expect("one clipboard write");
    assert_eq!(items.len(), 2);
    assert!(matches!(items[0], glance_e2e::ShelfClipboardItem::File(_)));
    assert!(matches!(items[1], glance_e2e::ShelfClipboardItem::Text(_)));
    std::fs::remove_dir_all(dir).expect("clean temp drop dir");
}

// REG-047: see docs/regressions.md
#[test]
fn a_tracker_rearm_with_the_pointer_outside_the_expanded_notch_releases_the_hotkey() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    advance(driver.as_mut(), HOVER_DELAY);
    assert!(content(driver.as_ref()).paste_shortcut_registered);

    // A display wake / tracker reset can re-arm the passive monitor while the notch is open
    // and report that the cursor is no longer inside. The scoped chord must not survive that.
    driver.dispatch(PlatformEvent::PointerWakeArmed {
        pointer_inside: false,
    });
    assert!(!content(driver.as_ref()).paste_shortcut_registered);
    advance(driver.as_mut(), LEAVE_GRACE);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);
}

#[test]
fn force_park_cancels_a_pending_media_pause_grace() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        PlaybackState::Playing,
        "Grace",
    )));
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        PlaybackState::Paused,
        "Grace",
    )));
    assert!(
        driver
            .timers()
            .iter()
            .any(|timer| timer.kind == glance_e2e::TimerKind::MediaPauseIdleGrace)
    );

    driver.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::DeepDormant);
    assert!(
        !driver
            .timers()
            .iter()
            .any(|timer| timer.kind == glance_e2e::TimerKind::MediaPauseIdleGrace),
        "a parked notch must not wake for a media grace it can no longer use"
    );
}

#[test]
fn display_suspension_dismisses_a_battery_alert_and_its_timer() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
        70, true, false, false, None,
    ))));
    driver.dispatch(PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
        70, false, false, false, None,
    ))));
    assert!(content(driver.as_ref()).battery_alert.is_some());

    driver.dispatch(PlatformEvent::DisplaysChanged(Vec::new()));
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::DeepDormant);
    assert!(
        !driver
            .timers()
            .iter()
            .any(|timer| timer.kind == glance_e2e::TimerKind::BatteryAlertDismiss),
        "suspension must not leave a transient alert timer armed"
    );
    assert_eq!(content(driver.as_ref()).battery_alert, None);
}

#[test]
fn battery_updates_while_suspended_never_arm_a_transient_alert() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::DisplaysChanged(Vec::new()));
    driver.dispatch(PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
        70, true, false, false, None,
    ))));
    driver.dispatch(PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
        70, false, false, false, None,
    ))));
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::DeepDormant);
    assert_eq!(content(driver.as_ref()).battery_alert, None);
    assert!(
        !driver
            .timers()
            .iter()
            .any(|timer| timer.kind == glance_e2e::TimerKind::BatteryAlertDismiss),
        "a suspended notch cannot show an alert, so it must not arm its timer"
    );
}

#[test]
fn a_hidden_notch_does_not_arm_a_media_pause_grace() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        PlaybackState::Playing,
        "Hidden",
    )));
    driver.dispatch(PlatformEvent::FullscreenStateChanged(vec![
        glance_e2e::DisplayFullscreenState {
            display_uuid: default_display().uuid,
            is_fullscreen: true,
            app_bundle_ids: vec!["com.apple.Safari".into()],
        },
    ]));
    driver.dispatch(PlatformEvent::ForceDeepDormant);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::DeepDormant);

    driver.dispatch(PlatformEvent::MediaPlaybackUpdated(track(
        PlaybackState::Paused,
        "Hidden",
    )));
    assert!(
        !driver
            .timers()
            .iter()
            .any(|timer| timer.kind == glance_e2e::TimerKind::MediaPauseIdleGrace),
        "a notch hidden by full screen has no transition to schedule"
    );
}

#[test]
fn a_fullscreen_hidden_notch_never_arms_a_battery_alert() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
        80, true, false, false, None,
    ))));
    driver.dispatch(PlatformEvent::FullscreenStateChanged(vec![
        glance_e2e::DisplayFullscreenState {
            display_uuid: default_display().uuid,
            is_fullscreen: true,
            app_bundle_ids: vec!["com.apple.Safari".into()],
        },
    ]));
    driver.dispatch(PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
        80, false, false, false, None,
    ))));
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::WarmDormant);
    assert_eq!(content(driver.as_ref()).battery_alert, None);
    assert!(
        !driver
            .timers()
            .iter()
            .any(|timer| timer.kind == glance_e2e::TimerKind::BatteryAlertDismiss),
        "a full-screen hidden notch cannot show the alert, so it must not arm its timer"
    );
}

#[test]
fn sleep_and_wake_reconcile_deadlines_calendar_media_and_displays() {
    let mut driver = open_driver();
    driver.dispatch(PlatformEvent::SetCalendarEnabled(true));
    driver.dispatch(PlatformEvent::NotchClicked);
    driver.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    let monday = 1_763_942_400;
    let week = glance_e2e::CalendarWeekSnapshot::new(
        0,
        monday + 86_400,
        (0..7)
            .map(|i| glance_e2e::CalendarDayBounds {
                start_epoch_secs: monday + i * 86_400,
                end_epoch_secs: monday + (i + 1) * 86_400,
                utc_offset_secs: 0,
                weekday_label: ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][i as usize].into(),
                date_label: format!("{}", 1 + i),
            })
            .collect(),
        Vec::new(),
        monday + 3_600,
    );
    driver.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: week,
        now_epoch_secs: monday + 3_600,
    });
    driver.dispatch(PlatformEvent::PointerEnteredNotch);
    driver.dispatch(PlatformEvent::PointerLeftNotch);
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::ExpandedNotch);
    assert!(
        driver
            .timers()
            .iter()
            .any(|timer| timer.kind == glance_e2e::TimerKind::HoverLeave)
    );
    let _ = driver.take_actions();

    driver.dispatch(PlatformEvent::SystemWillSleep { now: 10.0 });
    assert!(
        driver.timers().is_empty(),
        "sleep must quiesce pending timers: {:?}",
        driver.timers()
    );
    let _ = driver.take_actions();

    // Wake after 2 hours (> 60 s deep_dormant_timeout).
    driver.dispatch(PlatformEvent::SystemDidWake {
        now: 7_210.0,
        wall_epoch_secs: monday + 86_400 + 3_600,
    });
    let actions = driver.take_actions();
    assert!(
        actions.contains(&glance_e2e::PlatformCommand::RefreshCalendar {
            week: glance_e2e::CalendarWeekRequest::Today,
        }),
        "wake must refresh calendar day/week: {actions:?}"
    );
    assert!(
        actions.contains(&glance_e2e::PlatformCommand::ProbeMediaNowPlaying),
        "wake must probe media playback: {actions:?}"
    );
    assert!(
        actions.contains(&glance_e2e::PlatformCommand::ReconcileDisplays),
        "wake must reconcile displays: {actions:?}"
    );
    assert_eq!(driver.phase(), glance_e2e::NotchPhase::DeepDormant);
    assert!(
        driver.timers().is_empty(),
        "zero overdue timers may remain after long sleep: {:?}",
        driver.timers()
    );
    let state = content(driver.as_ref());
    assert!(!state.overlay_visible);
    assert!(state.gpu_parked);
    assert!(!state.surface_warm);
    assert!(state.passive_monitor);
}
