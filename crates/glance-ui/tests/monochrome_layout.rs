//! Ticket #39/#46 layout contract: the notch is the canvas. Media, Calendar and Shelf are
//! cardless, separated by negative space and one 1 px hairline; the compact pill reads
//! spectrum + elapsed/duration → spacer → right-wing metadata (cover on its left,
//! left-aligned text beside it), with the synth on the left hardware-notch-safe wing and the
//! cover outside the housing.

use std::sync::{Arc, Mutex};

use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind,
    CalendarWeekSnapshot, DAYS_PER_WEEK, local_day_start_epoch_secs,
};
use glance_core::display::{NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchPhase, NotchTab};
use glance_core::media::{
    MediaProvider, MediaTrack, PlaybackState, RepeatMode, bound_rgba_and_extract_accent,
};
use glance_core::platform::PlatformCommand;
use glance_core::shelf::ShelfEntry;
use glance_ui::music::{
    KEY_COMPACT_ART, KEY_COMPACT_ARTIST, KEY_COMPACT_META, KEY_COMPACT_SPECTRUM, KEY_COMPACT_TIME,
    KEY_COMPACT_TITLE, KEY_EXPANDED_ART, KEY_MUSIC_EMPTY_ROW, KEY_MUSIC_EMPTY_SUBTITLE,
    KEY_MUSIC_SEEK_BAR, KEY_MUSIC_SEEK_DURATION, KEY_MUSIC_SEEK_ELAPSED, MEDIA_PANE_WIDTH,
    PLAYER_CONTENT_WIDTH, SEEK_TRACK_WIDTH,
};
use glance_ui::notch_shell::{
    KEY_NOTCH_CONTENT, KEY_NOTCH_HEADER, KEY_NOTCH_PANE_DIVIDER, KEY_TAB_ACTIVE_UNDERLINE,
    NotchShellState, on_key, poll, view,
};
use glance_ui::shelf::{KEY_SHELF_GRID, KEY_SHELF_HEADER, KEY_SHELF_SLOT, shelf_item_key};
use glance_ui::theme;
use rune::{Env, Runtime};

const WEEK_START_UTC: i64 = 1_795_392_000;
const NOW_UTC: i64 = 1_795_515_300;
const HOUR: i64 = 3_600;

fn sample_track() -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: Some("com.apple.Music".into()),
        source_label: "Apple Music".into(),
        track_id: "layout-track".into(),
        title: "Midnight City".into(),
        artist: "M83".into(),
        album: "Hurry Up".into(),
        duration_secs: 243.0,
        position_secs: 92.0,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_rate: 1.0,
        playback_state: PlaybackState::Playing,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: Some("layout-art".into()),
    }
}

fn sample_artwork() -> glance_core::media::DecodedArtwork {
    bound_rgba_and_extract_accent(&[32u8, 92, 144, 255].repeat(180 * 180), 180, 180)
        .expect("bounded artwork")
}

fn sample_week() -> CalendarWeekSnapshot {
    const LABELS: [(&str, &str); DAYS_PER_WEEK] = [
        ("MON", "23"),
        ("TUE", "24"),
        ("WED", "25"),
        ("THU", "26"),
        ("FRI", "27"),
        ("SAT", "28"),
        ("SUN", "29"),
    ];
    let bounds: Vec<CalendarDayBounds> = LABELS
        .iter()
        .enumerate()
        .map(|(index, (weekday, date))| CalendarDayBounds {
            start_epoch_secs: WEEK_START_UTC + index as i64 * 24 * HOUR,
            end_epoch_secs: WEEK_START_UTC + (index as i64 + 1) * 24 * HOUR,
            utc_offset_secs: 0,
            weekday_label: (*weekday).into(),
            date_label: (*date).into(),
        })
        .collect();
    let tuesday = WEEK_START_UTC + 24 * HOUR;
    let items = vec![
        CalendarItem {
            id: "layout-standup".into(),
            calendar_id: "cal".into(),
            title: "Standup".into(),
            color: CalendarColor::DEFAULT_BLUE,
            start_epoch_secs: tuesday + 10 * HOUR,
            end_epoch_secs: tuesday + 10 * HOUR + 900,
            is_all_day: false,
            utc_offset_secs: None,
            kind: CalendarItemKind::Event,
        },
        CalendarItem {
            id: "layout-design".into(),
            calendar_id: "cal".into(),
            title: "Design review".into(),
            color: CalendarColor::DEFAULT_BLUE,
            start_epoch_secs: tuesday + 11 * HOUR,
            end_epoch_secs: tuesday + 12 * HOUR,
            is_all_day: false,
            utc_offset_secs: None,
            kind: CalendarItemKind::Event,
        },
    ];
    CalendarWeekSnapshot::new(
        0,
        local_day_start_epoch_secs(NOW_UTC, 0) + 24 * HOUR,
        bounds,
        items,
        NOW_UTC,
    )
}

fn make_runtime(tab: NotchTab) -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
    make_runtime_inner(tab, true)
}

fn make_empty_media_runtime(
    tab: NotchTab,
) -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
    make_runtime_inner(tab, false)
}

fn make_runtime_inner(
    tab: NotchTab,
    with_media: bool,
) -> (Runtime<NotchShellState>, Arc<Mutex<Vec<PlatformCommand>>>) {
    let commands = Arc::new(Mutex::new(Vec::new()));
    let sink_log = Arc::clone(&commands);
    let mut state =
        NotchShellState::new(NotchConfig::default(), NotchGeometry::macbook_pro_default())
            .with_command_sink(Arc::new(move |cmd| {
                if let Ok(mut guard) = sink_log.lock() {
                    guard.push(cmd);
                }
            }));
    if with_media {
        state.set_music_scene(Some(sample_track()), Some(sample_artwork()), 0.42);
    }
    state.set_calendar_scene(CalendarAuthStatus::Authorized, Some(sample_week()), NOW_UTC);
    state.set_scene_tab(tab);
    state.set_scene_phase(NotchPhase::ExpandedNotch);

    let mut rt = Runtime::new(
        state,
        view,
        NotchDimensions::overlay_canvas_size(),
        Env::new(true, 2.0),
    );
    rt.poll = Some(poll);
    rt.on_key = Some(on_key);
    rt.frame(0.0);
    for _ in 0..60 {
        rt.frame(1.0 / 120.0);
    }
    (rt, commands)
}

fn rect(rt: &Runtime<NotchShellState>, key: &str) -> [f32; 4] {
    rt.presented(key)
        .unwrap_or_else(|| panic!("expected key {key:?}"))
        .0
}

fn assert_contained(child: [f32; 4], parent: [f32; 4], label: &str) {
    let eps = 0.5;
    assert!(
        child[0] + eps >= parent[0]
            && child[1] + eps >= parent[1]
            && child[0] + child[2] <= parent[0] + parent[2] + eps
            && child[1] + child[3] <= parent[1] + parent[3] + eps,
        "{label} {child:?} overflows {parent:?}"
    );
}

#[test]
fn home_is_a_cardless_split_with_one_vertical_hairline_and_centered_media() {
    let (rt, _) = make_runtime(NotchTab::Home);

    let content = rect(&rt, KEY_NOTCH_CONTENT);
    assert_eq!(content, [57.0, 49.0, 566.0, 125.0]);
    let media = rect(&rt, "slot-media");
    let calendar = rect(&rt, "slot-calendar");
    let divider = rect(&rt, KEY_NOTCH_PANE_DIVIDER);
    assert_eq!(media, [57.0, 49.0, MEDIA_PANE_WIDTH, 125.0]);
    assert_eq!(calendar[0], 366.0);
    assert_eq!(calendar[2], 257.0);
    assert_eq!(divider[2], 1.0);
    assert!(divider[0] > media[0] + media[2]);
    assert!(calendar[0] > divider[0] + divider[2]);

    // No section card fill: the sections float on the near-black canvas.
    let els = rt.elements();
    for key in ["slot-media", "slot-calendar"] {
        let el = els
            .iter()
            .find(|el| el.key.as_deref() == Some(key) && !el.exiting)
            .unwrap_or_else(|| panic!("missing {key}"));
        assert!(
            el.fill.a < 0.01,
            "{key} must not paint a card fill: {:?}",
            el.fill
        );
    }

    // Art is 56 pt at a 6 pt radius; the player block is centered with equal 15 pt gutters.
    let art = rect(&rt, KEY_EXPANDED_ART);
    assert_eq!(art, [72.0, 49.0, 56.0, 56.0]);
    let seek = rect(&rt, KEY_MUSIC_SEEK_BAR);
    assert_eq!(seek, [108.0, 117.5, SEEK_TRACK_WIDTH, 14.0]);
    assert_eq!(SEEK_TRACK_WIDTH, PLAYER_CONTENT_WIDTH - 60.0 - 12.0);
    assert_contained(seek, media, "seek");
    let elapsed = rect(&rt, KEY_MUSIC_SEEK_ELAPSED);
    let duration = rect(&rt, KEY_MUSIC_SEEK_DURATION);
    let left_gutter = elapsed[0] - media[0];
    let right_gutter = media[0] + media[2] - (duration[0] + duration[2]);
    assert!(
        (left_gutter - right_gutter).abs() < 0.5 && (left_gutter - 15.0).abs() < 0.5,
        "seek row must be centered with 15 pt gutters: left={left_gutter}, right={right_gutter}"
    );

    let first = rect(&rt, "music-btn-shuffle");
    let last = rect(&rt, "music-btn-repeat");
    let left_gap = first[0] - media[0];
    let right_gap = media[0] + media[2] - (last[0] + last[2]);
    assert!(
        (left_gap - right_gap).abs() < 0.5 && (left_gap - 59.0).abs() < 0.5,
        "transport must be centered: left={left_gap}, right={right_gap}"
    );
    let play = rect(&rt, "music-btn-play-pause");
    assert!(
        (play[0] + play[2] * 0.5 - (media[0] + media[2] * 0.5)).abs() < 0.5,
        "the play disc must sit on the pane's center axis"
    );

    // Slim 24 pt header with a plain nav underline, not a segmented capsule.
    let header = rect(&rt, KEY_NOTCH_HEADER);
    assert_eq!(header[3], 24.0);
    let underline = rect(&rt, KEY_TAB_ACTIVE_UNDERLINE);
    assert!(underline[3] <= 1.5, "the active rule is 1 px");
    assert!(
        rt.elements()
            .iter()
            .all(|el| el.key.as_deref() != Some("tab-active-capsule"))
    );
    let underline_el = rt
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(KEY_TAB_ACTIVE_UNDERLINE) && !el.exiting)
        .expect("active underline");
    assert_eq!(underline_el.fill, theme::notch::accent());
}

#[test]
fn empty_media_state_is_centered_on_the_player_axis() {
    let (rt, _) = make_empty_media_runtime(NotchTab::Home);
    let media = rect(&rt, "slot-media");
    let row = rect(&rt, KEY_MUSIC_EMPTY_ROW);
    let subtitle = rect(&rt, KEY_MUSIC_EMPTY_SUBTITLE);
    let center = media[0] + media[2] * 0.5;

    assert!(
        (row[0] + row[2] * 0.5 - center).abs() < 0.5,
        "empty-state row must center on the media pane: {row:?} vs pane {media:?}"
    );
    assert!(
        (subtitle[0] + subtitle[2] * 0.5 - center).abs() < 0.5,
        "empty-state subtitle must center on the media pane: {subtitle:?} vs pane {media:?}"
    );
    assert_contained(row, media, "empty-state row");
    assert_contained(subtitle, media, "empty-state subtitle");
}

// REG-040: see docs/regressions.md
#[test]
fn shelf_airdrop_left_column_and_four_tile_tray_fit_the_expanded_core() {
    let (mut rt, _) = make_runtime(NotchTab::Shelf);
    let items: Vec<ShelfEntry> = (0..4)
        .map(|i| ShelfEntry::from_path(format!("/Users/tester/Files/file-{i}.pdf")))
        .collect();
    let ids: Vec<String> = items.iter().map(|item| item.id().to_string()).collect();
    rt.update(|state, _tx| {
        state.set_shelf_scene(items, Vec::new());
    });
    rt.frame(1.0 / 120.0);

    let core = rect(&rt, glance_ui::notch_shell::KEY_NOTCH_CORE);
    let airdrop = rect(&rt, glance_ui::shelf::KEY_AIRDROP_SLOT);
    let tray = rect(&rt, KEY_SHELF_SLOT);
    let header = rect(&rt, KEY_SHELF_HEADER);
    let grid = rect(&rt, KEY_SHELF_GRID);

    assert_eq!(airdrop, [57.0, 49.0, 154.0, 125.0]);
    assert_eq!(tray, [223.0, 49.0, 400.0, 125.0]);
    assert_eq!(airdrop[1], tray[1], "both columns share the content top");
    assert_eq!(airdrop[3], tray[3], "both columns span the content height");
    assert_eq!(tray[0], airdrop[0] + airdrop[2] + 12.0);
    assert_eq!(header, [235.0, 57.0, 376.0, 14.0]);
    assert_eq!(grid, [235.0, 77.0, 376.0, 89.0]);
    assert!(header[1] + header[3] <= grid[1] + 0.5);

    assert_contained(airdrop, core, "airdrop column");
    assert_contained(tray, core, "shelf tray");
    assert_contained(header, tray, "shelf header");
    assert_contained(grid, tray, "shelf grid");

    for (index, id) in ids.iter().enumerate() {
        let tile = rect(&rt, &shelf_item_key(id));
        assert_eq!(tile[2], 88.0, "each tile is 88 pt wide: {tile:?}");
        assert_eq!(
            tile[0],
            235.0 + index as f32 * 96.0,
            "tiles sit on an 88 pt + 8 pt pitch"
        );
        assert_contained(tile, grid, "shelf tile");
    }

    // The tray and its tiles are cardless; one hairline carries the structure.
    let els = rt.elements();
    for key in [KEY_SHELF_SLOT, &shelf_item_key(&ids[0])] {
        let el = els
            .iter()
            .find(|el| el.key.as_deref() == Some(key) && !el.exiting)
            .expect("shelf element");
        assert!(
            el.fill.a < 0.01,
            "{key} must not paint a card fill in Monochrome"
        );
    }
}

#[test]
fn compact_pill_places_cover_left_of_left_aligned_title_on_the_right_wing() {
    let (mut rt, _) = make_runtime(NotchTab::Home);
    rt.update(|state, _tx| {
        state.set_scene_phase(NotchPhase::CompactPill);
    });
    for _ in 0..80 {
        rt.frame(1.0 / 120.0);
    }

    assert_eq!(rt.state.machine().phase(), NotchPhase::CompactPill);
    let core = rect(&rt, "notch-core");
    assert_eq!(core, [116.0, 0.0, 448.0, 38.0]);
    for key in [
        KEY_COMPACT_ART,
        KEY_COMPACT_TITLE,
        KEY_COMPACT_ARTIST,
        KEY_COMPACT_SPECTRUM,
    ] {
        let el = rect(&rt, key);
        assert_contained(el, core, key);
    }

    // The 202 pt hardware camera housing spans x=239..441 in the 680 pt canvas. The synth owns
    // the left wing at its existing 12 pt inset; the metadata group owns the right wing with
    // the cover on its left.
    let spectrum = rect(&rt, KEY_COMPACT_SPECTRUM);
    assert_eq!(spectrum, [128.0, 12.5, 11.5, 13.0]);
    assert!(
        spectrum[0] + spectrum[2] <= 239.0,
        "compact spectrum must clear the housing: {spectrum:?}"
    );
    let time = rect(&rt, KEY_COMPACT_TIME);
    assert!(
        time[0] > spectrum[0] + spectrum[2],
        "the time cluster must sit right of the spectrum: spectrum {spectrum:?}, time {time:?}"
    );
    assert!(
        (time[0] + time[2] - 227.0).abs() <= 0.5,
        "the time cluster must end 12 pt before the housing at x=227: {time:?}"
    );
    assert!(time[3] > 0.0, "the time cluster must be visible: {time:?}");
    let art = rect(&rt, KEY_COMPACT_ART);
    assert_eq!(art, [449.0, 7.0, 24.0, 24.0]);
    assert!(
        art[0] >= 449.0,
        "compact art must clear the 202 pt housing with the 8 pt notch gap: {art:?}"
    );
    assert!(
        spectrum[0] + spectrum[2] < art[0],
        "the spectrum must sit left of the art: spectrum {spectrum:?}, art {art:?}"
    );

    // Cover first, then left-aligned title/artist. The text begins 7 pt right of the cover at
    // x=480; its 72 pt column ends at the 12 pt inner padding at x=552.
    let meta = rect(&rt, KEY_COMPACT_META);
    let title = rect(&rt, KEY_COMPACT_TITLE);
    let artist = rect(&rt, KEY_COMPACT_ARTIST);
    let meta_left = art[0] + art[2] + 7.0;
    let meta_right = core[0] + core[2] - 12.0;
    assert_eq!(meta[0], meta_left);
    assert_eq!(meta[2], 72.0);
    assert!(
        meta[0] + meta[2] <= meta_right + 0.5,
        "the metadata column must fit the inner padding: {meta:?}"
    );
    for (label, meta_rect) in [("title", title), ("artist", artist)] {
        assert!(
            (meta_rect[0] - meta_left).abs() <= 0.5,
            "{label} must start 7 pt right of the cover: {meta_rect:?}, art {art:?}"
        );
        assert!(
            meta_rect[0] + meta_rect[2] <= meta_right + 0.5,
            "{label} must not overflow the inner padding: {meta_rect:?}"
        );
        assert!(
            meta_rect[0] + meta_rect[2] > meta_rect[0],
            "{label} must render visible text: {meta_rect:?}"
        );
    }
    assert!(
        title[0] >= 480.0,
        "the text must stay right of the housing and notch gap: {title:?}"
    );

    for idx in 0..3 {
        let key = format!("music-spectrum-bar-{idx}");
        assert_contained(rect(&rt, &key), core, &key);
    }
    assert!(
        rt.elements()
            .iter()
            .all(|el| el.key.as_deref() != Some("music-spectrum-bar-3")),
        "the compact spectrum is three thin bars"
    );
}

#[test]
fn compact_uses_the_real_220_pt_notch_width_and_ellipsizes_long_metadata() {
    // The reference 14" Mac reports a 220 pt hardware housing, not the 202 pt synthetic
    // fallback. Keep an 8 pt cover clearance and give the remaining wing to the text.
    let mut track = sample_track();
    track.title = "A Very Long Song Title That Cannot Fit".into();
    track.artist = "A Very Long Artist Name".into();

    let mut state = NotchShellState::new(
        NotchConfig::default(),
        NotchGeometry {
            width: 220.0,
            height: 38.0,
            has_hardware_notch: true,
            menu_bar_height: 38.0,
        },
    );
    state.set_music_scene(Some(track), Some(sample_artwork()), 0.42);
    state.set_scene_phase(NotchPhase::CompactPill);

    let mut rt = Runtime::new(
        state,
        view,
        NotchDimensions::overlay_canvas_size(),
        Env::new(true, 2.0),
    );
    rt.poll = Some(poll);
    rt.on_key = Some(on_key);
    for _ in 0..80 {
        rt.frame(1.0 / 120.0);
    }

    let core = rect(&rt, "notch-core");
    assert_eq!(core, [116.0, 0.0, 448.0, 38.0]);

    // The real 220 pt housing spans x=230..450 in the 680 pt canvas. The cover starts at
    // 458 (8 pt gap), and the metadata column gets 63 pt: 114 pt wing - 12 outer padding -
    // 24 cover - 7 gap - 8 notch gap.
    let art = rect(&rt, KEY_COMPACT_ART);
    assert_eq!(art, [458.0, 7.0, 24.0, 24.0]);
    assert!(
        art[0] - 450.0 >= 7.5,
        "the cover must clear the real 220 pt housing with the notch gap: {art:?}"
    );

    let meta = rect(&rt, KEY_COMPACT_META);
    assert_eq!(meta[0], 489.0);
    assert_eq!(meta[2], 63.0);
    for key in [KEY_COMPACT_TITLE, KEY_COMPACT_ARTIST] {
        let text = rect(&rt, key);
        assert!(
            (text[0] - 489.0).abs() <= 0.5,
            "{key} must start at the metadata left edge: {text:?}"
        );
        assert!(
            text[2] <= 63.5,
            "{key} must ellipsize inside the 63 pt column: {text:?}"
        );
        assert!(text[2] > 0.0, "{key} must render visible text: {text:?}");
    }
    assert_contained(art, core, "compact art");
}
