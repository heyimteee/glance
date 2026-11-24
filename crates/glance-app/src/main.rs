#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::sync::Mutex;
use std::time::Duration;

use glance_core::battery::{BatteryAlertKind, BatterySnapshot};
use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDaySnapshot, CalendarItem, CalendarItemKind,
};
use glance_core::config::{AppConfig, ConfigLoadStatus, ConfigStore};
use glance_core::display::{
    DisplayFullscreenState, DisplayGeometry, NotchDimensions, NotchGeometry, Rect,
    resolve_target_display,
};
use glance_core::machine::{NotchConfig, NotchMachine, NotchPhase, NotchTab};
use glance_core::media::{
    DecodedArtwork, MediaProvider, MediaTrack, PlaybackState, RepeatMode,
    bound_rgba_and_extract_accent,
};
use glance_core::platform::{OverlayInputMode, PlatformCommand, PlatformEvent, SettingsTab};
use glance_core::share::{ActiveShareSession, ShareTarget};
#[cfg(target_os = "macos")]
use glance_core::shelf::decode_base64;
use glance_core::shelf::{ShelfItem, ShelfStore, ThumbnailImage};
use glance_ui::notch_shell::{self, NotchShellState};
use rune::{
    Align, App, AppHandle, AppSpec, DisplayTarget, GpuBackend, KeyPolicy, NativeDisplayId,
    OverlayHandle, OverlayInput, OverlayLevel, OverlayOptions, OverlayPlacement, OverlaySpec,
    RunOptions, ScreenEdge, Tx, WindowOptions, WindowSpec,
};

#[cfg(target_os = "macos")]
type CalendarSlot = Arc<Mutex<Option<glance_macos::calendar::LazyEventKitAdapter>>>;
#[cfg(target_os = "macos")]
type ShelfSlot = Arc<Mutex<Option<glance_macos::shelf::ShelfAdapter>>>;

#[cfg(target_os = "macos")]
thread_local! {
    static DISPLAY_OBSERVER: RefCell<Option<glance_macos::display::DisplayObserver>> =
        const { RefCell::new(None) };
    static FULLSCREEN_MONITOR: RefCell<Option<glance_macos::fullscreen::FullscreenMonitor>> =
        const { RefCell::new(None) };
    static EDGE_MONITOR: RefCell<Option<glance_macos::hover::GlobalEdgeMonitor>> =
        const { RefCell::new(None) };
    static STATUS_ITEM: RefCell<Option<glance_macos::tray::StatusItemController>> =
        const { RefCell::new(None) };
    static CALENDAR_ADAPTER: RefCell<Option<CalendarSlot>> =
        const { RefCell::new(None) };
    static SHELF_ADAPTER: RefCell<Option<ShelfSlot>> =
        const { RefCell::new(None) };
    static AIRDROP_CONTROLLER: RefCell<Option<glance_macos::airdrop::LazyShareController>> =
        const { RefCell::new(None) };
    static MEDIA_MONITOR: RefCell<Option<glance_macos::media::MediaMonitor>> =
        const { RefCell::new(None) };
    static BATTERY_MONITOR: RefCell<Option<glance_macos::battery::BatteryMonitor>> =
        const { RefCell::new(None) };
}

fn notch_config_with_env_overrides(app_config: &AppConfig) -> NotchConfig {
    let mut cfg = app_config.notch_config();
    if let Some(ms) = std::env::var("GLANCE_DEEP_DORMANT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        cfg.deep_dormant_timeout = Duration::from_millis(ms);
    }
    if let Some(ms) = std::env::var("GLANCE_HOVER_DELAY_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        cfg.hover_delay = Duration::from_millis(ms);
    }
    cfg
}

// Deterministic scene timestamp: 2026-11-24 10:15:00 UTC.
const SCENE_DAY_START_UTC: i64 = 1_795_478_400;
const SCENE_NOW_UTC: i64 = SCENE_DAY_START_UTC + 10 * 3_600 + 15 * 60;

fn sample_calendar_scene_snapshot() -> CalendarDaySnapshot {
    CalendarDaySnapshot::from_epoch_and_offset(
        SCENE_NOW_UTC,
        0,
        vec![
            CalendarItem {
                id: "ev-standup".into(),
                calendar_id: "cal-work".into(),
                title: "Engineering Standup".into(),
                color: CalendarColor::DEFAULT_BLUE,
                start_epoch_secs: SCENE_DAY_START_UTC + 10 * 3_600,
                end_epoch_secs: SCENE_DAY_START_UTC + 10 * 3_600 + 30 * 60,
                is_all_day: false,
                kind: CalendarItemKind::Event,
            },
            CalendarItem {
                id: "ev-design".into(),
                calendar_id: "cal-design".into(),
                title: "Notch Motion Review".into(),
                color: CalendarColor::DEFAULT_PURPLE,
                start_epoch_secs: SCENE_DAY_START_UTC + 11 * 3_600,
                end_epoch_secs: SCENE_DAY_START_UTC + 12 * 3_600,
                is_all_day: false,
                kind: CalendarItemKind::Event,
            },
            CalendarItem {
                id: "rem-pr".into(),
                calendar_id: "rem-work".into(),
                title: "Ship EventKit Calendar PR".into(),
                color: CalendarColor::DEFAULT_ORANGE,
                start_epoch_secs: SCENE_DAY_START_UTC + 14 * 3_600,
                end_epoch_secs: SCENE_DAY_START_UTC + 14 * 3_600,
                is_all_day: false,
                kind: CalendarItemKind::Reminder { completed: false },
            },
            CalendarItem {
                id: "ev-late".into(),
                calendar_id: "cal-work".into(),
                title: "Release Readiness Sync".into(),
                color: CalendarColor::DEFAULT_GREEN,
                start_epoch_secs: SCENE_DAY_START_UTC + 16 * 3_600,
                end_epoch_secs: SCENE_DAY_START_UTC + 17 * 3_600,
                is_all_day: false,
                kind: CalendarItemKind::Event,
            },
        ],
    )
}

fn sample_shelf_photo_thumbnail() -> Option<ThumbnailImage> {
    const DIM: u32 = 96;
    const RADIUS: f32 = 14.0;
    let mut rgba = vec![0u8; (DIM * DIM * 4) as usize];
    for y in 0..DIM {
        let ny = y as f32 / (DIM - 1) as f32;
        for x in 0..DIM {
            let nx = x as f32 / (DIM - 1) as f32;
            let alpha = rounded_rect_alpha(x as f32 + 0.5, y as f32 + 0.5, DIM as f32, RADIUS);
            if alpha == 0 {
                continue;
            }
            let sun_dx = nx - 0.66;
            let sun_dy = ny - 0.34;
            let sun_d = (sun_dx * sun_dx + sun_dy * sun_dy).sqrt();
            let hill_a = 0.68 + 0.09 * (nx * 4.2).sin();
            let hill_b = 0.78 + 0.06 * (nx * 5.6 + 1.4).cos();

            let (r, g, b) = if ny > hill_b {
                (26.0, 34.0, 56.0)
            } else if ny > hill_a {
                (44.0, 52.0, 84.0)
            } else if sun_d < 0.16 {
                (255.0, 214.0, 122.0)
            } else {
                let sky_t = ny.clamp(0.0, 1.0);
                (
                    (46.0 + 194.0 * sky_t * sky_t).min(255.0),
                    (92.0 + 96.0 * sky_t).min(255.0),
                    (198.0 - 52.0 * sky_t).max(0.0),
                )
            };
            let idx = ((y * DIM + x) * 4) as usize;
            rgba[idx] = r as u8;
            rgba[idx + 1] = g as u8;
            rgba[idx + 2] = b as u8;
            rgba[idx + 3] = alpha;
        }
    }
    ThumbnailImage::try_new(DIM, DIM, rgba)
}

fn sample_shelf_pdf_thumbnail() -> Option<ThumbnailImage> {
    const DIM: u32 = 96;
    const RADIUS: f32 = 12.0;
    let mut rgba = vec![0u8; (DIM * DIM * 4) as usize];
    for y in 0..DIM {
        for x in 0..DIM {
            // Document page inset cleanly inside 96x96 icon canvas.
            if !(12..=83).contains(&x) || !(6..=89).contains(&y) {
                continue;
            }
            let lx = (x - 12) as f32 + 0.5;
            let ly = (y - 6) as f32 + 0.5;
            let alpha = rounded_box_alpha(lx, ly, 72.0, 84.0, RADIUS);
            if alpha == 0 {
                continue;
            }
            let (r, g, b) = if y < 24 {
                // Warm red-orange PDF header band.
                (236, 86, 68)
            } else if (32..=36).contains(&y) && (22..=68).contains(&x) {
                (52, 58, 68)
            } else if ((44..=47).contains(&y) && (22..=72).contains(&x))
                || ((54..=57).contains(&y) && (22..=64).contains(&x))
                || ((64..=67).contains(&y) && (22..=70).contains(&x))
                || ((74..=77).contains(&y) && (22..=52).contains(&x))
            {
                (148, 156, 168)
            } else {
                (246, 247, 250)
            };
            let idx = ((y * DIM + x) * 4) as usize;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = alpha;
        }
    }
    ThumbnailImage::try_new(DIM, DIM, rgba)
}

fn rounded_rect_alpha(x: f32, y: f32, side: f32, r: f32) -> u8 {
    rounded_box_alpha(x, y, side, side, r)
}

fn rounded_box_alpha(x: f32, y: f32, w: f32, h: f32, r: f32) -> u8 {
    let qx = (x - w * 0.5).abs() - (w * 0.5 - r);
    let qy = (y - h * 0.5).abs() - (h * 0.5 - r);
    let dist = (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - r;
    let coverage = (0.5 - dist).clamp(0.0, 1.0);
    (coverage * 255.0).round() as u8
}

fn sample_populated_shelf_scene() -> (Vec<ShelfItem>, Vec<(String, ThumbnailImage)>) {
    let photo = ShelfItem::from_path_with_meta(
        "/Users/tester/Pictures/Sunset-Coast.png",
        2_450_000,
        false,
        None,
    );
    let pdf = ShelfItem::from_path_with_meta(
        "/Users/tester/Documents/Q4-Roadmap.pdf",
        842_000,
        false,
        None,
    );
    let code = ShelfItem::from_path_with_meta("/Users/tester/Code/shelf.rs", 14_200, false, None);
    let folder =
        ShelfItem::from_path_with_meta("/Users/tester/Projects/Design-Assets", 0, true, None);

    let mut thumbs = Vec::new();
    if let Some(img) = sample_shelf_photo_thumbnail() {
        thumbs.push((photo.id.clone(), img));
    }
    if let Some(img) = sample_shelf_pdf_thumbnail() {
        thumbs.push((pdf.id.clone(), img));
    }

    (vec![photo, pdf, code, folder], thumbs)
}

fn sample_synthwave_artwork() -> Option<DecodedArtwork> {
    const DIM: u32 = 176;
    let mut rgba = vec![0u8; (DIM * DIM * 4) as usize];
    for y in 0..DIM {
        let ny = y as f32 / (DIM - 1) as f32;
        for x in 0..DIM {
            let nx = x as f32 / (DIM - 1) as f32;
            // Deep indigo-to-magenta sky gradient with luminous warm coral sun disc.
            let dx = nx - 0.50;
            let dy = ny - 0.44;
            let dist = (dx * dx + dy * dy).sqrt();

            let (r, g, b) = if dist < 0.27 && (ny < 0.56 || (y / 5).is_multiple_of(2)) {
                let sun_t = ((ny - 0.17) / 0.54).clamp(0.0, 1.0);
                (
                    255.0,
                    (212.0 * (1.0 - sun_t) + 74.0 * sun_t),
                    (96.0 * (1.0 - sun_t) + 148.0 * sun_t),
                )
            } else if ny >= 0.64 {
                // Dark horizon plane with subtle cyan neon grid lines.
                let grid_y = ((ny - 0.64) * 22.0).fract() < 0.14;
                let grid_x = ((nx - 0.5) / (ny - 0.56).max(0.08) * 1.4).fract().abs() < 0.09;
                if grid_y || grid_x {
                    (62.0, 218.0, 245.0)
                } else {
                    (20.0 + 18.0 * (1.0 - ny), 12.0, 48.0 + 35.0 * (1.0 - ny))
                }
            } else {
                let sky_r = 26.0 + 195.0 * ny * ny + 40.0 * nx;
                let sky_g = 14.0 + 38.0 * ny;
                let sky_b = 78.0 + 115.0 * (1.0 - (ny - 0.35).abs());
                (sky_r, sky_g, sky_b)
            };

            let idx = ((y * DIM + x) * 4) as usize;
            rgba[idx] = r.clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = g.clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = b.clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = 255;
        }
    }
    bound_rgba_and_extract_accent(&rgba, DIM, DIM).ok()
}

fn sample_amber_artwork() -> Option<DecodedArtwork> {
    const DIM: u32 = 176;
    let mut rgba = vec![0u8; (DIM * DIM * 4) as usize];
    for y in 0..DIM {
        let ny = y as f32 / (DIM - 1) as f32;
        for x in 0..DIM {
            let nx = x as f32 / (DIM - 1) as f32;
            let dx = nx - 0.5;
            let dy = ny - 0.5;
            let r_dist = (dx * dx + dy * dy).sqrt();
            let ring =
                (r_dist > 0.16 && r_dist < 0.40) && ((r_dist * 45.0) as u32).is_multiple_of(3);
            let (r, g, b) = if r_dist < 0.14 {
                (255.0, 186.0, 56.0)
            } else if ring {
                (238.0, 146.0, 38.0)
            } else {
                (
                    38.0 + 160.0 * (1.0 - ny) * (0.4 + 0.6 * nx),
                    24.0 + 78.0 * (1.0 - ny),
                    14.0 + 20.0 * nx,
                )
            };
            let idx = ((y * DIM + x) * 4) as usize;
            rgba[idx] = r.clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = g.clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = b.clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = 255;
        }
    }
    bound_rgba_and_extract_accent(&rgba, DIM, DIM).ok()
}

fn sample_playing_track() -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::Spotify,
        track_id: "spotify:track:midnight-city".into(),
        title: "Midnight City".into(),
        artist: "M83".into(),
        album: "Hurry Up, We're Dreaming".into(),
        duration_secs: 243.0,
        position_secs: 92.0,
        position_timestamp_secs: 0.0,
        playback_state: PlaybackState::Playing,
        shuffle: false,
        repeat: RepeatMode::Off,
        artwork_key: Some("scene:midnight-city".into()),
    }
}

fn sample_paused_track() -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::AppleMusic,
        track_id: "am:instant-crush".into(),
        title: "Instant Crush (feat. Julian Casablancas)".into(),
        artist: "Daft Punk".into(),
        album: "Random Access Memories".into(),
        duration_secs: 337.0,
        position_secs: 184.0,
        position_timestamp_secs: 0.0,
        playback_state: PlaybackState::Paused,
        shuffle: true,
        repeat: RepeatMode::One,
        artwork_key: Some("scene:instant-crush".into()),
    }
}

fn notch_app_spec() -> AppSpec<NotchShellState> {
    AppSpec {
        title: "Glance",
        size: NotchDimensions::overlay_canvas_size(),
        min_size: Some((0.0, 0.0)),
        init: || NotchShellState::new(NotchConfig::default(), NotchGeometry::macbook_pro_default()),
        view: notch_shell::view,
        scenes: &[
            ("warm-dormant", |s| {
                s.set_scene_phase(NotchPhase::WarmDormant);
            }),
            ("deep-dormant", |s| {
                s.set_scene_phase(NotchPhase::DeepDormant);
            }),
            ("compact-pill", |s| {
                s.set_scene_phase(NotchPhase::CompactPill);
            }),
            ("compact-music", |s| {
                s.set_scene_phase(NotchPhase::CompactPill);
                s.set_music_scene(
                    Some(sample_playing_track()),
                    sample_synthwave_artwork(),
                    0.42,
                );
            }),
            ("expanded", |s| {
                s.set_scene_tab(NotchTab::Home);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
            }),
            ("expanded-music", |s| {
                s.set_scene_tab(NotchTab::Home);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
                s.set_music_scene(
                    Some(sample_playing_track()),
                    sample_synthwave_artwork(),
                    0.42,
                );
                s.set_calendar_scene(
                    CalendarAuthStatus::Authorized,
                    Some(sample_calendar_scene_snapshot()),
                    SCENE_NOW_UTC,
                );
            }),
            ("expanded-music-paused", |s| {
                s.set_scene_tab(NotchTab::Home);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
                s.set_music_scene(Some(sample_paused_track()), sample_amber_artwork(), 0.0);
                s.set_calendar_scene(
                    CalendarAuthStatus::Authorized,
                    Some(sample_calendar_scene_snapshot()),
                    SCENE_NOW_UTC,
                );
            }),
            ("expanded-shelf", |s| {
                s.set_scene_tab(NotchTab::Shelf);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
            }),
            ("expanded-shelf-empty", |s| {
                s.set_scene_tab(NotchTab::Shelf);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
                s.set_shelf_scene(Vec::new(), false, Vec::new());
            }),
            ("expanded-shelf-hover", |s| {
                s.set_scene_tab(NotchTab::Shelf);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
                s.set_shelf_scene(Vec::new(), true, Vec::new());
            }),
            ("expanded-shelf-populated", |s| {
                s.set_scene_tab(NotchTab::Shelf);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
                let (items, thumbs) = sample_populated_shelf_scene();
                s.set_shelf_scene(items, false, thumbs);
            }),
            ("expanded-shelf-airdrop-hover", |s| {
                s.set_scene_tab(NotchTab::Shelf);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
                s.set_shelf_scene(Vec::new(), false, Vec::new());
                s.set_share_scene(true, None, None);
            }),
            ("expanded-shelf-sharing", |s| {
                s.set_scene_tab(NotchTab::Shelf);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
                let (items, thumbs) = sample_populated_shelf_scene();
                s.set_shelf_scene(items, false, thumbs);
                s.set_share_scene(
                    false,
                    Some(ActiveShareSession {
                        session_id: 1,
                        target: ShareTarget::AirDrop,
                        item_count: 2,
                    }),
                    None,
                );
            }),
            ("expanded-calendar", |s| {
                s.set_scene_tab(NotchTab::Home);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
                s.set_calendar_scene(
                    CalendarAuthStatus::Authorized,
                    Some(sample_calendar_scene_snapshot()),
                    SCENE_NOW_UTC,
                );
            }),
            ("expanded-calendar-request", |s| {
                s.set_scene_tab(NotchTab::Home);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
                s.set_calendar_scene(CalendarAuthStatus::NotDetermined, None, SCENE_NOW_UTC);
            }),
            ("expanded-calendar-denied", |s| {
                s.set_scene_tab(NotchTab::Home);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
                s.set_calendar_scene(CalendarAuthStatus::Denied, None, SCENE_NOW_UTC);
            }),
            ("expanded-calendar-empty", |s| {
                s.set_scene_tab(NotchTab::Home);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
                s.set_calendar_scene(
                    CalendarAuthStatus::Authorized,
                    Some(CalendarDaySnapshot::from_epoch_and_offset(
                        SCENE_NOW_UTC,
                        0,
                        Vec::new(),
                    )),
                    SCENE_NOW_UTC,
                );
            }),
            ("compact-non-notched", |s| {
                *s.machine_mut() =
                    NotchMachine::with_geometry(NotchConfig::default(), NotchGeometry::fallback());
                s.set_scene_phase(NotchPhase::CompactPill);
            }),
            ("fullscreen-auto-hidden", |s| {
                let display = DisplayGeometry {
                    uuid: "SCENE-MACBOOK-UUID".into(),
                    display_id: 1,
                    name: Some("Built-in Retina Display".into()),
                    frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
                    visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
                    scale: 2.0,
                    safe_area_top: 38.0,
                    aux_top_left_width: 646.0,
                    aux_top_right_width: 646.0,
                    is_primary: true,
                };
                let _ = s
                    .machine_mut()
                    .handle(PlatformEvent::DisplaysChanged(vec![display]));
                let _ = s
                    .machine_mut()
                    .handle(PlatformEvent::MediaPlaybackUpdated(sample_playing_track()));
                let _ = s
                    .machine_mut()
                    .handle(PlatformEvent::FullscreenStateChanged(vec![
                        DisplayFullscreenState {
                            display_uuid: "SCENE-MACBOOK-UUID".into(),
                            is_fullscreen: true,
                            app_bundle_ids: vec!["com.apple.Safari".into()],
                        },
                    ]));
            }),
            ("compact-battery-charging", |s| {
                s.set_scene_phase(NotchPhase::CompactPill);
                s.set_battery_scene(
                    Some(BatterySnapshot::new(82, true, true, false, Some(42))),
                    Some(BatteryAlertKind::PluggedIn),
                );
            }),
            ("compact-battery-plugged", |s| {
                s.set_scene_phase(NotchPhase::CompactPill);
                s.set_battery_scene(
                    Some(BatterySnapshot::new(80, true, false, false, None)),
                    Some(BatteryAlertKind::PluggedIn),
                );
            }),
            ("compact-battery-unplugged", |s| {
                s.set_scene_phase(NotchPhase::CompactPill);
                s.set_battery_scene(
                    Some(BatterySnapshot::new(74, false, false, false, None)),
                    Some(BatteryAlertKind::Unplugged),
                );
            }),
            ("compact-battery-low", |s| {
                s.set_scene_phase(NotchPhase::CompactPill);
                s.set_battery_scene(
                    Some(BatterySnapshot::new(18, false, false, false, None)),
                    Some(BatteryAlertKind::LowBattery),
                );
            }),
            ("expanded-battery", |s| {
                s.set_scene_tab(NotchTab::Home);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
                s.set_calendar_scene(
                    CalendarAuthStatus::Authorized,
                    Some(sample_calendar_scene_snapshot()),
                    SCENE_NOW_UTC,
                );
                s.set_battery_scene(
                    Some(BatterySnapshot::new(82, true, true, false, Some(42))),
                    None,
                );
            }),
            ("expanded-battery-plugged", |s| {
                s.set_scene_tab(NotchTab::Home);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
                s.set_battery_scene(
                    Some(BatterySnapshot::new(80, true, false, false, None)),
                    None,
                );
            }),
            ("expanded-battery-low-power", |s| {
                s.set_scene_tab(NotchTab::Home);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
                s.set_battery_scene(
                    Some(BatterySnapshot::new(54, false, false, true, None)),
                    None,
                );
            }),
            ("expanded-battery-low", |s| {
                s.set_scene_tab(NotchTab::Home);
                s.set_scene_phase(NotchPhase::ExpandedNotch);
                s.set_battery_scene(
                    Some(BatterySnapshot::new(15, false, false, false, None)),
                    None,
                );
            }),
        ],
        fonts: &[],
        families: (
            "-apple-system, BlinkMacSystemFont, sans-serif",
            "SF Mono, Menlo, monospace",
        ),
        setup: None,
        poll: Some(notch_shell::poll),
        on_key: Some(notch_shell::on_key),
    }
}

fn load_runtime_config() -> (Option<Arc<ConfigStore>>, AppConfig) {
    match ConfigStore::default_location() {
        Ok(store) => {
            let loaded = store.load_or_default();
            if let ConfigLoadStatus::RecoveredFromCorrupt { reason } = loaded.status {
                eprintln!(
                    "glance: recovered default config after invalid {}: {reason}",
                    store.path().display()
                );
            }
            (Some(Arc::new(store)), loaded.config)
        }
        Err(err) => {
            eprintln!("glance: using default config (persistence disabled): {err}");
            (None, AppConfig::default())
        }
    }
}

fn resolve_initial_display_target(
    displays: &[DisplayGeometry],
    config: &AppConfig,
    active_display_uuid: Option<&str>,
) -> (DisplayTarget, Option<u32>, NotchGeometry, bool) {
    let selection = resolve_target_display(
        displays,
        config.preferred_display_uuid.as_deref(),
        config.auto_switch_display,
        active_display_uuid,
    );
    match selection.display() {
        Some(display) => (
            DisplayTarget::Native(NativeDisplayId::MacOS(display.display_id)),
            Some(display.display_id),
            NotchGeometry::from_display(display),
            false,
        ),
        None => (
            DisplayTarget::Primary,
            None,
            NotchGeometry::fallback(),
            selection.is_suspended(),
        ),
    }
}

fn trim_ephemeral_caches() {
    glance_macos::memory::trim_malloc_zones();
    glance_macos::memory::schedule_deferred_malloc_trim(200);
}

fn handle_open_settings(tab: SettingsTab) {
    // Lazy Settings window lands in #11; keep this hook zero-cost until invoked.
    eprintln!("glance: settings requested ({tab:?})");
}

fn load_runtime_shelf_store() -> Option<Arc<ShelfStore>> {
    match ShelfStore::default_location() {
        Ok(store) => Some(Arc::new(store)),
        Err(err) => {
            eprintln!("glance: shelf persistence disabled: {err}");
            None
        }
    }
}

#[cfg(target_os = "macos")]
fn spawn_startup_shelf_loader(store: Arc<ShelfStore>, overlay: OverlayHandle<NotchShellState>) {
    if !store.path().exists() {
        return;
    }
    if let Err(err) = std::thread::Builder::new()
        .name("glance-shelf-init".into())
        .spawn(move || {
            let items = glance_macos::shelf::load_and_validate_shelf_store(&store);
            if !items.is_empty() {
                overlay.update(move |state, tx| {
                    let _ = state.dispatch(PlatformEvent::ShelfItemsLoaded(items), tx);
                });
            }
        })
    {
        eprintln!("glance: failed to spawn shelf startup loader: {err}");
    }
}

fn wire_overlay_command_sink(
    overlay: &OverlayHandle<NotchShellState>,
    app_handle: AppHandle<NotchShellState>,
    config_store: Option<Arc<ConfigStore>>,
    shelf_store: Option<Arc<ShelfStore>>,
    initial_displays: Vec<DisplayGeometry>,
    initial_active_display_uuid: Option<String>,
    initial_fullscreen_states: Vec<DisplayFullscreenState>,
) {
    let cmd_overlay = overlay.clone();
    #[cfg(target_os = "macos")]
    let calendar_slot: CalendarSlot = Arc::new(Mutex::new(None));
    #[cfg(target_os = "macos")]
    let shelf_slot: ShelfSlot = Arc::new(Mutex::new(None));
    #[cfg(not(target_os = "macos"))]
    let _ = shelf_store;
    #[cfg(target_os = "macos")]
    {
        let quit_slot = Arc::clone(&calendar_slot);
        CALENDAR_ADAPTER.with(|slot| {
            *slot.borrow_mut() = Some(quit_slot);
        });
        let quit_shelf = Arc::clone(&shelf_slot);
        SHELF_ADAPTER.with(|slot| {
            *slot.borrow_mut() = Some(quit_shelf);
        });
    }

    let sink = Arc::new(move |cmd: PlatformCommand| match cmd {
        PlatformCommand::SetOverlayDisplay { display_id } => {
            let target = display_id.map_or(DisplayTarget::Primary, |id| {
                DisplayTarget::Native(NativeDisplayId::MacOS(id))
            });
            cmd_overlay.set_display(target);
            #[cfg(target_os = "macos")]
            EDGE_MONITOR.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(monitor) = guard.as_mut()
                {
                    monitor.set_target_display(display_id);
                }
            });
        }
        PlatformCommand::ResizeOverlay { width, height } => {
            cmd_overlay.resize((width, height));
        }
        PlatformCommand::SetOverlayInput(mode) => {
            let input = match mode {
                OverlayInputMode::None => OverlayInput::None,
                OverlayInputMode::Regions => OverlayInput::Regions,
            };
            cmd_overlay.set_input(input);
        }
        PlatformCommand::ShowOverlay => {
            cmd_overlay.show();
        }
        PlatformCommand::EnterWarmDormant => {
            // In WarmDormant, `view()` renders an empty transparent root with `OverlayInput::None`
            // at compact 260x44 size: resign key status immediately, stop CVDisplayLink & pointer
            // polling after 1 clear frame, and purge free malloc magazines while keeping the Metal
            // surface warm for sub-5 ms reveal without burning CPU.
            glance_macos::hover::resign_key_window();
            if cmd_overlay.window_number().is_none() {
                cmd_overlay.show();
            }
            glance_macos::memory::schedule_deferred_malloc_trim(200);
        }
        PlatformCommand::ParkGpuSurface => {
            // Configured with `release_gpu_when_hidden()`: hiding immediately drops the Metal
            // surface, CAMetalLayer drawables, NSPanel, Gpu, and Renderer on macOS.
            cmd_overlay.hide();
        }
        PlatformCommand::TrimEphemeralCaches => {
            #[cfg(target_os = "macos")]
            {
                if let Ok(mut guard) = shelf_slot.lock()
                    && let Some(adapter) = guard.as_mut()
                {
                    adapter.shutdown();
                }
                AIRDROP_CONTROLLER.with(|slot| {
                    if let Ok(mut guard) = slot.try_borrow_mut()
                        && guard.as_ref().is_some_and(|c| !c.has_active_session())
                    {
                        let _ = guard.take();
                    }
                });
            }
            trim_ephemeral_caches();
        }
        PlatformCommand::SetPassiveEdgeMonitor { enabled } => {
            #[cfg(target_os = "macos")]
            EDGE_MONITOR.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(monitor) = guard.as_mut()
                {
                    monitor.set_enabled(enabled);
                }
            });
            #[cfg(not(target_os = "macos"))]
            let _ = enabled;
        }
        PlatformCommand::RequestOverlayKeys => {
            cmd_overlay.request_keys();
        }
        PlatformCommand::InitCalendar => {
            #[cfg(target_os = "macos")]
            with_lazy_calendar(&calendar_slot, &cmd_overlay, |adapter| adapter.init());
        }
        PlatformCommand::RequestCalendarAccess => {
            #[cfg(target_os = "macos")]
            with_lazy_calendar(&calendar_slot, &cmd_overlay, |adapter| {
                adapter.request_access();
            });
        }
        PlatformCommand::RefreshCalendar => {
            #[cfg(target_os = "macos")]
            with_lazy_calendar(&calendar_slot, &cmd_overlay, |adapter| adapter.refresh());
        }
        PlatformCommand::SetReminderCompleted { id, completed } => {
            #[cfg(target_os = "macos")]
            with_lazy_calendar(&calendar_slot, &cmd_overlay, |adapter| {
                adapter.set_reminder_completed(id, completed);
            });
            #[cfg(not(target_os = "macos"))]
            let _ = (id, completed);
        }
        PlatformCommand::ShutdownCalendar =>
        {
            #[cfg(target_os = "macos")]
            if let Ok(mut guard) = calendar_slot.lock() {
                let _ = guard.take();
            }
        }
        PlatformCommand::SaveShelf(items) => {
            #[cfg(target_os = "macos")]
            with_lazy_shelf(&shelf_slot, &shelf_store, &cmd_overlay, |adapter| {
                adapter.save_items(items);
            });
            #[cfg(not(target_os = "macos"))]
            let _ = items;
        }
        PlatformCommand::PrepareShelfItem { id, path, epoch } => {
            #[cfg(target_os = "macos")]
            with_lazy_shelf(&shelf_slot, &shelf_store, &cmd_overlay, |adapter| {
                adapter.prepare_item(id, path, epoch);
            });
            #[cfg(not(target_os = "macos"))]
            let _ = (id, path, epoch);
        }
        PlatformCommand::RequestShelfThumbnail {
            id,
            path,
            bookmark_b64,
            epoch,
        } => {
            #[cfg(target_os = "macos")]
            with_lazy_shelf(&shelf_slot, &shelf_store, &cmd_overlay, |adapter| {
                adapter.request_thumbnail(id, path, bookmark_b64, epoch);
            });
            #[cfg(not(target_os = "macos"))]
            let _ = (id, path, bookmark_b64, epoch);
        }
        PlatformCommand::RevealShelfItem { path, bookmark_b64 } => {
            #[cfg(target_os = "macos")]
            {
                let bm_bytes = bookmark_b64.as_deref().and_then(decode_base64);
                let _ = glance_macos::shelf::reveal_in_finder(&path, bm_bytes.as_deref());
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (path, bookmark_b64);
        }
        PlatformCommand::ShareItems {
            session_id,
            target,
            items,
            anchor,
        } => {
            #[cfg(target_os = "macos")]
            with_lazy_airdrop(&cmd_overlay, |controller| {
                controller.share_items(
                    session_id,
                    target,
                    &items,
                    anchor,
                    cmd_overlay.window_number(),
                );
            });
            #[cfg(not(target_os = "macos"))]
            let _ = (session_id, target, items, anchor);
        }
        PlatformCommand::CancelShare { session_id } => {
            #[cfg(target_os = "macos")]
            AIRDROP_CONTROLLER.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(controller) = guard.as_mut()
                {
                    controller.cancel_session(Some(session_id));
                }
            });
            #[cfg(not(target_os = "macos"))]
            let _ = session_id;
        }
        PlatformCommand::SetExcludeFromCapture { excluded } => {
            cmd_overlay.set_exclude_from_capture(excluded);
            #[cfg(target_os = "macos")]
            STATUS_ITEM.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(tray) = guard.as_mut()
                {
                    tray.set_exclude_from_capture(excluded);
                }
            });
        }
        PlatformCommand::SetMenuBarIconVisible { visible } => {
            #[cfg(target_os = "macos")]
            STATUS_ITEM.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(tray) = guard.as_mut()
                {
                    tray.set_visible(visible);
                }
            });
            #[cfg(not(target_os = "macos"))]
            let _ = visible;
        }
        PlatformCommand::SaveConfig(cfg) => {
            if let Some(store) = &config_store
                && let Err(err) = store.save(&cfg)
            {
                eprintln!("glance: failed to save config: {err}");
            }
        }
        PlatformCommand::OpenSettings { tab } => {
            handle_open_settings(tab);
        }
        PlatformCommand::QuitApp => {
            app_handle.quit();
        }
        PlatformCommand::SendMediaCommand { provider, command } => {
            #[cfg(target_os = "macos")]
            MEDIA_MONITOR.with(|slot| {
                if let Ok(guard) = slot.try_borrow()
                    && let Some(monitor) = guard.as_ref()
                {
                    monitor.send_command(provider, command);
                }
            });
            #[cfg(not(target_os = "macos"))]
            let _ = (provider, command);
        }
        PlatformCommand::SetUniversalMediaRemote { enabled } => {
            #[cfg(target_os = "macos")]
            MEDIA_MONITOR.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(monitor) = guard.as_mut()
                {
                    monitor.set_universal_media_remote(enabled);
                }
            });
            #[cfg(not(target_os = "macos"))]
            let _ = enabled;
        }
        PlatformCommand::ScheduleTimer { .. } | PlatformCommand::CancelTimer { .. } => {}
    });

    overlay.update(move |state, tx| {
        state.set_command_sink(sink);
        if initial_active_display_uuid.is_some() {
            let _ = state.dispatch(
                PlatformEvent::ActiveDisplayChanged {
                    display_uuid: initial_active_display_uuid,
                },
                tx,
            );
        }
        if !initial_fullscreen_states.is_empty() {
            let _ = state.dispatch(
                PlatformEvent::FullscreenStateChanged(initial_fullscreen_states),
                tx,
            );
        }
        let _ = state.set_displays(initial_displays, tx);
        let _ = state.start_dormant(tx);
    });
}

#[cfg(target_os = "macos")]
fn with_lazy_calendar(
    slot: &CalendarSlot,
    overlay: &OverlayHandle<NotchShellState>,
    f: impl FnOnce(&mut glance_macos::calendar::LazyEventKitAdapter),
) {
    if let Ok(mut guard) = slot.lock() {
        let adapter = guard.get_or_insert_with(|| {
            let cb_overlay = overlay.clone();
            glance_macos::calendar::LazyEventKitAdapter::new(Arc::new(move |ev: PlatformEvent| {
                cb_overlay.update(move |state, tx| {
                    let _ = state.dispatch(ev, tx);
                });
            }))
        });
        f(adapter);
    }
}

#[cfg(target_os = "macos")]
fn with_lazy_shelf(
    slot: &ShelfSlot,
    store: &Option<Arc<ShelfStore>>,
    overlay: &OverlayHandle<NotchShellState>,
    f: impl FnOnce(&mut glance_macos::shelf::ShelfAdapter),
) {
    if let Ok(mut guard) = slot.lock() {
        let adapter = guard.get_or_insert_with(|| {
            let cb_overlay = overlay.clone();
            glance_macos::shelf::ShelfAdapter::new(
                store.clone(),
                Arc::new(move |ev: PlatformEvent| {
                    cb_overlay.update(move |state, tx| {
                        let _ = state.dispatch(ev, tx);
                    });
                }),
            )
        });
        f(adapter);
    }
}

#[cfg(target_os = "macos")]
fn with_lazy_airdrop(
    overlay: &OverlayHandle<NotchShellState>,
    f: impl FnOnce(&mut glance_macos::airdrop::LazyShareController),
) {
    AIRDROP_CONTROLLER.with(|slot| {
        if let Ok(mut guard) = slot.try_borrow_mut() {
            if guard.is_none() {
                let cb_overlay = overlay.clone();
                *guard = glance_macos::airdrop::create_lazy_share_controller(Arc::new(
                    move |ev: PlatformEvent| {
                        cb_overlay.update(move |state, tx| {
                            let _ = state.dispatch(ev, tx);
                        });
                    },
                ));
            }
            if let Some(controller) = guard.as_mut() {
                f(controller);
            }
        }
    });
}

fn on_quit(_state: &mut NotchShellState, _tx: &mut Tx) {
    #[cfg(target_os = "macos")]
    {
        EDGE_MONITOR.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut() {
                let _ = guard.take();
            }
        });
        STATUS_ITEM.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut() {
                let _ = guard.take();
            }
        });
        DISPLAY_OBSERVER.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut() {
                let _ = guard.take();
            }
        });
        FULLSCREEN_MONITOR.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut() {
                let _ = guard.take();
            }
        });
        CALENDAR_ADAPTER.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut()
                && let Some(cal_slot) = guard.take()
                && let Ok(mut adapter_guard) = cal_slot.lock()
            {
                let _ = adapter_guard.take();
            }
        });
        SHELF_ADAPTER.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut()
                && let Some(shelf_slot) = guard.take()
                && let Ok(mut adapter_guard) = shelf_slot.lock()
            {
                let _ = adapter_guard.take();
            }
        });
        AIRDROP_CONTROLLER.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut() {
                let _ = guard.take();
            }
        });
        MEDIA_MONITOR.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut() {
                let _ = guard.take();
            }
        });
        BATTERY_MONITOR.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut() {
                let _ = guard.take();
            }
        });
    }
}

fn attach_native_notch_overlay(
    app: &mut App<NotchShellState>,
    app_handle: AppHandle<NotchShellState>,
) {
    let (config_store, initial_config) = load_runtime_config();
    let shelf_store = load_runtime_shelf_store();

    #[cfg(target_os = "macos")]
    let initial_displays = glance_macos::display::current_displays();
    #[cfg(not(target_os = "macos"))]
    let initial_displays = Vec::new();

    #[cfg(target_os = "macos")]
    let mut initial_active_display_uuid = glance_macos::display::current_active_display_uuid();
    #[cfg(not(target_os = "macos"))]
    let initial_active_display_uuid: Option<String> = None;

    let (display_target, initial_target_id, initial_geometry, initially_suspended) =
        resolve_initial_display_target(
            &initial_displays,
            &initial_config,
            initial_active_display_uuid.as_deref(),
        );
    let effective_notch_config = notch_config_with_env_overrides(&initial_config);

    let mut overlay_spec = OverlaySpec::new(
        "Glance Notch",
        NotchDimensions::warm_dormant_canvas_size(),
        notch_shell::view,
    );
    overlay_spec.edge = ScreenEdge::Top;
    overlay_spec.margin = 0.0;
    overlay_spec.align = Align::Center;
    overlay_spec.inset = 0.0;
    overlay_spec.interactive = true;

    let configured = overlay_spec
        .options(OverlayOptions {
            placement: Some(OverlayPlacement::Edge {
                edge: ScreenEdge::Top,
                margin: 0.0,
                align: Align::Center,
                inset: 0.0,
            }),
            display: display_target,
            follow_pointer: false,
            level: OverlayLevel::AboveOverlays,
            exclude_from_capture: initial_config.exclude_from_capture,
            keys: KeyPolicy::OnDemand,
            input: OverlayInput::None,
            prewarm: !initially_suspended,
            xwayland_input: false,
        })
        .release_gpu_when_hidden()
        .animate_reveal()
        .poll(notch_shell::poll)
        .on_key(notch_shell::on_key);

    #[cfg(target_os = "macos")]
    let universal_media_remote = initial_config.universal_media_remote;
    #[cfg(target_os = "macos")]
    let tray_config = glance_macos::tray::TrayConfig {
        visible: initial_config.show_menu_bar_icon,
        exclude_from_capture: initial_config.exclude_from_capture,
    };

    let mut initial_state = NotchShellState::from_app_config(initial_config, initial_geometry);
    if effective_notch_config != initial_state.machine().config() {
        initial_state
            .machine_mut()
            .set_config(effective_notch_config);
    }
    let overlay = app.overlay(configured, initial_state);

    let mut initial_fullscreen_states = Vec::new();

    #[cfg(target_os = "macos")]
    {
        let edge_overlay = overlay.clone();
        if let Some(monitor) = glance_macos::hover::install_passive_edge_monitor(
            initial_displays.clone(),
            initial_target_id,
            move |wake_event| {
                edge_overlay.update(move |state, tx| {
                    let _ = state.dispatch(wake_event.into_platform_event(), tx);
                });
            },
        ) {
            EDGE_MONITOR.with(|slot| {
                *slot.borrow_mut() = Some(monitor);
            });
        }

        let tray_overlay = overlay.clone();
        if let Some(controller) =
            glance_macos::tray::install_status_item(tray_config, move |action| {
                tray_overlay.update(move |state, tx| {
                    let _ = state.dispatch(PlatformEvent::TrayAction(action), tx);
                });
            })
        {
            STATUS_ITEM.with(|slot| {
                *slot.borrow_mut() = Some(controller);
            });
        }

        let observer_overlay = overlay.clone();
        if let Some(observer) =
            glance_macos::display::install_screen_change_observer(move |updated_displays| {
                let active_uuid = glance_macos::display::current_active_display_uuid();
                EDGE_MONITOR.with(|slot| {
                    if let Ok(mut guard) = slot.try_borrow_mut()
                        && let Some(monitor) = guard.as_mut()
                    {
                        monitor.set_displays(updated_displays.clone());
                    }
                });
                observer_overlay.update(move |state, tx| {
                    let _ = state.dispatch(
                        PlatformEvent::ActiveDisplayChanged {
                            display_uuid: active_uuid,
                        },
                        tx,
                    );
                    let _ = state.set_displays(updated_displays, tx);
                });
            })
        {
            DISPLAY_OBSERVER.with(|slot| {
                *slot.borrow_mut() = Some(observer);
            });
        }

        let fullscreen_overlay = overlay.clone();
        if let Some(monitor) = glance_macos::fullscreen::install_fullscreen_monitor(move |event| {
            fullscreen_overlay.update(move |state, tx| {
                let _ = state.dispatch(event, tx);
            });
        }) {
            initial_fullscreen_states = monitor.initial_fullscreen_states();
            if let Some(active) = monitor.initial_active_display_uuid() {
                initial_active_display_uuid = Some(active);
            }
            FULLSCREEN_MONITOR.with(|slot| {
                *slot.borrow_mut() = Some(monitor);
            });
        }

        let media_overlay = overlay.clone();
        let media_monitor = glance_macos::media::MediaMonitor::new(
            universal_media_remote,
            Arc::new(move |update| match update {
                glance_macos::media::MediaUpdate::Playback {
                    mut track,
                    captured_age_secs,
                } => {
                    media_overlay.update(move |state, tx| {
                        track.position_timestamp_secs = (tx.clock() - captured_age_secs).max(0.0);
                        let _ = state.dispatch(PlatformEvent::MediaPlaybackUpdated(track), tx);
                    });
                }
                glance_macos::media::MediaUpdate::Cleared => {
                    media_overlay.update(|state, tx| {
                        let _ = state.dispatch(PlatformEvent::MediaPlaybackCleared, tx);
                    });
                }
                glance_macos::media::MediaUpdate::Artwork(decoded) => {
                    media_overlay.update(move |state, tx| {
                        let _ = state.set_artwork(decoded, tx);
                    });
                }
            }),
        );
        media_monitor.probe_running_players();
        MEDIA_MONITOR.with(|slot| {
            *slot.borrow_mut() = Some(media_monitor);
        });

        let battery_overlay = overlay.clone();
        if let Some(monitor) = glance_macos::battery::install_battery_monitor(move |event| {
            battery_overlay.update(move |state, tx| {
                let _ = state.dispatch(event, tx);
            });
        }) {
            let initial_battery = monitor.initial_snapshot();
            BATTERY_MONITOR.with(|slot| {
                *slot.borrow_mut() = Some(monitor);
            });
            overlay.update(move |state, tx| {
                let _ = state.dispatch(PlatformEvent::BatteryUpdated(initial_battery), tx);
            });
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = initial_target_id;

    wire_overlay_command_sink(
        &overlay,
        app_handle.clone(),
        config_store,
        shelf_store.clone(),
        initial_displays,
        initial_active_display_uuid,
        initial_fullscreen_states,
    );

    #[cfg(target_os = "macos")]
    if let Some(store) = shelf_store {
        spawn_startup_shelf_loader(store, overlay.clone());
    }

    if std::env::var_os("GLANCE_DORMANT_PROBE").is_some() {
        spawn_dormant_probe(overlay, app_handle);
    }
}

/// Optional live macOS probe (`GLANCE_DORMANT_PROBE=1`) verifying WarmDormant footprint,
/// zero idle drawable callbacks, sub-5 ms WarmDormant reveal, DeepDormant Metal parking
/// (`window_number == None` & `surface_description == None`), idle CPU %, and clean unpark.
fn spawn_dormant_probe(
    overlay: OverlayHandle<NotchShellState>,
    app_handle: AppHandle<NotchShellState>,
) {
    use std::time::Instant;

    if let Err(err) = std::thread::Builder::new()
        .name("glance-dormant-probe".into())
        .spawn(move || {
            let mb = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);

            // 1. Settle startup WarmDormant (past Apple Metal driver's launch cache init),
            //    then sample a clean 2.0s steady-state idle window.
            std::thread::sleep(Duration::from_millis(3000));
            let s_init0 = overlay.surface_stats();
            let m_init0 = glance_macos::memory::current_process_metrics().unwrap_or_default();
            let t_init0 = Instant::now();
            std::thread::sleep(Duration::from_millis(2000));
            let dt_init = t_init0.elapsed().as_secs_f64();
            let s_init1 = overlay.surface_stats();
            let m_init1 = glance_macos::memory::current_process_metrics().unwrap_or_default();
            let init_cpu_pct =
                ((m_init1.cpu_seconds - m_init0.cpu_seconds).max(0.0) / dt_init) * 100.0;
            println!(
                "PROBE warm_dormant_initial footprint_mb={:.2} resident_mb={:.2} cpu_pct={:.4} presents_delta={} redraws_delta={} turns_delta={} wakes_delta={} pacing={} window_number={:?}",
                mb(m_init1.phys_footprint_bytes),
                mb(m_init1.resident_bytes),
                init_cpu_pct,
                s_init1
                    .totals
                    .presents
                    .saturating_sub(s_init0.totals.presents),
                s_init1
                    .totals
                    .redraws
                    .saturating_sub(s_init0.totals.redraws),
                s_init1.totals.turns.saturating_sub(s_init0.totals.turns),
                s_init1.totals.wakes.saturating_sub(s_init0.totals.wakes),
                s_init1.pacing,
                overlay.window_number(),
            );

            // 2. First expand (warms CoreText fonts & layout once), settle 2.5s, measure ExpandedNotch.
            let cold_presents = overlay.surface_stats().totals.presents;
            let cold_start = Instant::now();
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
            });
            let mut cold_reveal_ms = -1.0;
            while cold_start.elapsed() < Duration::from_secs(2) {
                if overlay.surface_stats().totals.presents > cold_presents {
                    cold_reveal_ms = cold_start.elapsed().as_secs_f64() * 1000.0;
                    break;
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            std::thread::sleep(Duration::from_millis(2500));
            let expanded_m = glance_macos::memory::current_process_metrics().unwrap_or_default();
            println!(
                "PROBE expanded footprint_mb={:.2} cold_first_reveal_ms={:.3} window_number={:?}",
                mb(expanded_m.phys_footprint_bytes),
                cold_reveal_ms,
                overlay.window_number(),
            );

            // 3. Collapse into post-close WarmDormant, allow Metal driver purge threads to settle,
            //    then sample a clean 2.5s steady-state idle window.
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
            });
            std::thread::sleep(Duration::from_millis(3000));
            let s0 = overlay.surface_stats();
            let m0 = glance_macos::memory::current_process_metrics().unwrap_or_default();
            let t0 = Instant::now();
            std::thread::sleep(Duration::from_millis(2500));
            let dt = t0.elapsed().as_secs_f64();
            let s1 = overlay.surface_stats();
            let m1 = glance_macos::memory::current_process_metrics().unwrap_or_default();
            let warm_cpu_pct = ((m1.cpu_seconds - m0.cpu_seconds).max(0.0) / dt) * 100.0;
            let warm_presents_delta = s1.totals.presents.saturating_sub(s0.totals.presents);
            let warm_redraws_delta = s1.totals.redraws.saturating_sub(s0.totals.redraws);
            let warm_turns_delta = s1.totals.turns.saturating_sub(s0.totals.turns);
            let warm_wakes_delta = s1.totals.wakes.saturating_sub(s0.totals.wakes);
            let warm_win = overlay.window_number();
            println!(
                "PROBE warm_dormant footprint_mb={:.2} resident_mb={:.2} cpu_pct={:.4} presents_delta={} redraws_delta={} turns_delta={} wakes_delta={} pacing={} window_number={:?} surface={:?}",
                mb(m1.phys_footprint_bytes),
                mb(m1.resident_bytes),
                warm_cpu_pct,
                warm_presents_delta,
                warm_redraws_delta,
                warm_turns_delta,
                warm_wakes_delta,
                s1.pacing,
                warm_win,
                overlay.surface_description(),
            );

            // 4. Measure WarmDormant -> ExpandedNotch reveal latency (retained surface + warm fonts).
            let before = overlay.surface_stats().totals;
            let reveal_start = Instant::now();
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::PointerEnteredNotch, tx);
            });
            let mut redraw_ms = -1.0;
            let mut present_ms = -1.0;
            while reveal_start.elapsed() < Duration::from_secs(2) {
                let now_totals = overlay.surface_stats().totals;
                if redraw_ms < 0.0 && now_totals.redraws > before.redraws {
                    redraw_ms = reveal_start.elapsed().as_secs_f64() * 1000.0;
                }
                if now_totals.presents > before.presents {
                    present_ms = reveal_start.elapsed().as_secs_f64() * 1000.0;
                    break;
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            println!(
                "PROBE warm_reveal redraw_ms={:.3} present_ms={:.3} window_number={:?}",
                redraw_ms,
                present_ms,
                overlay.window_number(),
            );

            // 5. Collapse back to WarmDormant, then wait for DeepDormant timeout to park Metal.
            std::thread::sleep(Duration::from_millis(200));
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::EscapePressed, tx);
            });
            let wait_start = Instant::now();
            while wait_start.elapsed() < Duration::from_secs(15) {
                if overlay.window_number().is_none() && overlay.surface_description().is_none() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            // Allow XNU / Metal teardown to settle, then sample 2.5s steady-state idle DeepDormant.
            std::thread::sleep(Duration::from_millis(1500));
            let ds0 = overlay.surface_stats();
            let dm0 = glance_macos::memory::current_process_metrics().unwrap_or_default();
            let dt0 = Instant::now();
            std::thread::sleep(Duration::from_millis(2500));
            let ddt = dt0.elapsed().as_secs_f64();
            let ds1 = overlay.surface_stats();
            let dm1 = glance_macos::memory::current_process_metrics().unwrap_or_default();
            let deep_cpu_pct = ((dm1.cpu_seconds - dm0.cpu_seconds).max(0.0) / ddt) * 100.0;
            println!(
                "PROBE deep_dormant footprint_mb={:.2} peak_mb={:.2} resident_mb={:.2} cpu_pct={:.4} turns_delta={} wakes_delta={} pacing={} window_number={:?} surface={:?}",
                mb(dm1.phys_footprint_bytes),
                mb(dm1.footprint_peak_bytes),
                mb(dm1.resident_bytes),
                deep_cpu_pct,
                ds1.totals.turns.saturating_sub(ds0.totals.turns),
                ds1.totals.wakes.saturating_sub(ds0.totals.wakes),
                ds1.pacing,
                overlay.window_number(),
                overlay.surface_description(),
            );

            // 6. Wake from DeepDormant via DragEnteredNotch and confirm clean Metal unpark.
            let wake_start = Instant::now();
            overlay.update(|state, tx| {
                let _ = state.dispatch(PlatformEvent::DragEnteredNotch, tx);
            });
            let mut deep_wake_ms = -1.0;
            while wake_start.elapsed() < Duration::from_secs(3) {
                if overlay.window_number().is_some() && overlay.surface_description().is_some() {
                    deep_wake_ms = wake_start.elapsed().as_secs_f64() * 1000.0;
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            println!(
                "PROBE deep_wake latency_ms={:.3} window_number={:?} surface={:?}",
                deep_wake_ms,
                overlay.window_number(),
                overlay.surface_description(),
            );

            std::thread::sleep(Duration::from_millis(150));
            app_handle.quit();
        })
    {
        eprintln!("failed to spawn dormant probe thread: {err}");
    }
}

fn main() {
    rune::prewarm_gpu_on(GpuBackend::Metal);

    let headless = rune::is_headless();
    rune::run_windows_with(RunOptions { accessory: true }, move |_displays| {
        let mut app = App::new(notch_app_spec())
            .accessory()
            .gpu_backend(GpuBackend::Metal)
            .windowless()
            .on_quit(on_quit);
        let app_handle = app.handle();

        if !headless {
            attach_native_notch_overlay(&mut app, app_handle);
        }

        vec![WindowSpec::from_app("notch", app).options(WindowOptions {
            transparent: true,
            borderless: true,
            ..Default::default()
        })]
    });
}
