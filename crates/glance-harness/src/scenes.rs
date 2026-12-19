//! Deterministic scene fixtures and the Rune headless scene table moved out of the
//! shipped app (#123). The fixtures build pure `glance-core` snapshots; the scene table
//! wires them into `NotchShellState` for `--scene` snapshots in the harness binary.

#[cfg(target_os = "macos")]
use glance_core::battery::{BatteryAlertKind, BatterySnapshot};
#[cfg(target_os = "macos")]
use glance_core::calendar::CalendarAuthStatus;
use glance_core::calendar::{
    CalendarColor, CalendarDayBounds, CalendarItem, CalendarItemKind, CalendarWeekSnapshot,
    DAYS_PER_WEEK, MAX_ITEMS_PER_DAY,
};
#[cfg(target_os = "macos")]
use glance_core::clock::CoreTime;
#[cfg(target_os = "macos")]
use glance_core::display::{DisplayFullscreenState, DisplayGeometry, NotchGeometry, Rect};
#[cfg(target_os = "macos")]
use glance_core::drop::{DropTarget, DropZone};
#[cfg(target_os = "macos")]
use glance_core::machine::{NotchConfig, NotchMachine, NotchPhase, NotchTab};
use glance_core::media::{
    DecodedArtwork, MediaProvider, MediaTrack, PlaybackState, RepeatMode,
    bound_rgba_and_extract_accent,
};
#[cfg(target_os = "macos")]
use glance_core::platform::PlatformEvent;
#[cfg(target_os = "macos")]
use glance_core::share::{ActiveShareSession, ShareTarget};
use glance_core::shelf::{ShelfEntry, ThumbnailImage};

/// Scene names exposed by the headless harness (mirrors `scene_table`).
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub const SCENE_NAMES: &[&str] = &[
    "warm-dormant",
    "deep-dormant",
    "compact-pill",
    "wake-priming",
    "wake-collapsing",
    "compact-music",
    "compact-music-system",
    "expanded",
    "expanded-music",
    "expanded-music-empty",
    "expanded-music-paused",
    "expanded-music-system",
    "expanded-music-unknown",
    "expanded-shelf",
    "expanded-shelf-empty",
    "expanded-shelf-drop-ready",
    "expanded-shelf-hover",
    "expanded-shelf-populated",
    "expanded-shelf-text",
    "expanded-shelf-airdrop-hover",
    "expanded-shelf-drop-error",
    "expanded-shelf-airdrop-drop-error",
    "expanded-shelf-sharing",
    "expanded-calendar",
    "expanded-calendar-request",
    "expanded-calendar-denied",
    "expanded-calendar-empty",
    "expanded-calendar-busy",
    "expanded-calendar-truncated",
    "expanded-calendar-truncated-complete",
    "compact-non-notched",
    "fullscreen-auto-hidden",
    "compact-battery-charging",
    "compact-battery-plugged",
    "compact-battery-unplugged",
    "compact-battery-low",
    "expanded-battery",
    "expanded-battery-plugged",
    "expanded-battery-low-power",
    "expanded-battery-low",
];

// Deterministic scene timestamp: 2026-11-24 10:15:00 UTC (Tuesday of the week starting
// Monday 2026-11-23 00:00 UTC).
pub(crate) const SCENE_DAY_START_UTC: i64 = 1_795_478_400;
pub(crate) const SCENE_WEEK_START_UTC: i64 = SCENE_DAY_START_UTC - 24 * 3_600;
pub(crate) const SCENE_NOW_UTC: i64 = SCENE_DAY_START_UTC + 10 * 3_600 + 15 * 60;

fn scene_week_bounds() -> Vec<CalendarDayBounds> {
    const LABELS: [(&str, &str); DAYS_PER_WEEK] = [
        ("MON", "23"),
        ("TUE", "24"),
        ("WED", "25"),
        ("THU", "26"),
        ("FRI", "27"),
        ("SAT", "28"),
        ("SUN", "29"),
    ];
    LABELS
        .into_iter()
        .enumerate()
        .map(|(index, (weekday, date))| CalendarDayBounds {
            start_epoch_secs: SCENE_WEEK_START_UTC + index as i64 * 24 * 3_600,
            end_epoch_secs: SCENE_WEEK_START_UTC + (index as i64 + 1) * 24 * 3_600,
            utc_offset_secs: 0,
            weekday_label: weekday.into(),
            date_label: date.into(),
        })
        .collect()
}

pub(crate) fn sample_calendar_scene_snapshot() -> CalendarWeekSnapshot {
    CalendarWeekSnapshot::new(
        0,
        SCENE_DAY_START_UTC + 24 * 3_600,
        scene_week_bounds(),
        vec![
            CalendarItem {
                id: "ev-standup".into(),
                calendar_id: "cal-work".into(),
                title: "Engineering Standup".into(),
                color: CalendarColor::DEFAULT_BLUE,
                start_epoch_secs: SCENE_DAY_START_UTC + 10 * 3_600,
                end_epoch_secs: SCENE_DAY_START_UTC + 10 * 3_600 + 30 * 60,
                is_all_day: false,
                utc_offset_secs: None,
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
                utc_offset_secs: None,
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
                utc_offset_secs: None,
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
                utc_offset_secs: None,
                kind: CalendarItemKind::Event,
            },
            CalendarItem {
                id: "ev-planning".into(),
                calendar_id: "cal-work".into(),
                title: "Friday Planning".into(),
                color: CalendarColor::DEFAULT_PURPLE,
                start_epoch_secs: SCENE_WEEK_START_UTC + 4 * 24 * 3_600 + 15 * 3_600,
                end_epoch_secs: SCENE_WEEK_START_UTC + 4 * 24 * 3_600 + 16 * 3_600,
                is_all_day: false,
                utc_offset_secs: None,
                kind: CalendarItemKind::Event,
            },
        ],
        SCENE_NOW_UTC,
    )
}

pub(crate) fn sample_busy_calendar_scene_snapshot() -> CalendarWeekSnapshot {
    let tuesday = SCENE_DAY_START_UTC;
    let items = (0..14)
        .map(|index| CalendarItem {
            id: format!("ev-busy-{index}"),
            calendar_id: "cal-work".into(),
            title: format!("Deep Work Block {index}"),
            color: CalendarColor::DEFAULT_BLUE,
            start_epoch_secs: tuesday + (8 + index / 2) * 3_600 + (index % 2) * 30 * 60,
            end_epoch_secs: tuesday + (8 + index / 2) * 3_600 + (index % 2) * 30 * 60 + 20 * 60,
            is_all_day: false,
            utc_offset_secs: None,
            kind: CalendarItemKind::Event,
        })
        .collect();
    CalendarWeekSnapshot::new(
        0,
        SCENE_DAY_START_UTC + 24 * 3_600,
        scene_week_bounds(),
        items,
        SCENE_NOW_UTC,
    )
}

pub(crate) fn sample_truncated_calendar_scene_snapshot() -> CalendarWeekSnapshot {
    let tuesday = SCENE_DAY_START_UTC;
    let friday = SCENE_WEEK_START_UTC + 4 * 24 * 3_600;
    let mut items: Vec<CalendarItem> = (0..MAX_ITEMS_PER_DAY + 4)
        .map(|index| CalendarItem {
            id: format!("ev-truncated-{index}"),
            calendar_id: "cal-work".into(),
            title: format!("Deep Work Block {index}"),
            color: CalendarColor::DEFAULT_BLUE,
            start_epoch_secs: tuesday + 7 * 3_600 + index as i64 * 10 * 60,
            end_epoch_secs: tuesday + 7 * 3_600 + index as i64 * 10 * 60 + 8 * 60,
            is_all_day: false,
            utc_offset_secs: None,
            kind: CalendarItemKind::Event,
        })
        .collect();
    items.push(CalendarItem {
        id: "ev-friday-retro".into(),
        calendar_id: "cal-work".into(),
        title: "Friday Retro".into(),
        color: CalendarColor::DEFAULT_GREEN,
        start_epoch_secs: friday + 15 * 3_600,
        end_epoch_secs: friday + 16 * 3_600,
        is_all_day: false,
        utc_offset_secs: None,
        kind: CalendarItemKind::Event,
    });
    CalendarWeekSnapshot::new(
        0,
        SCENE_DAY_START_UTC + 24 * 3_600,
        scene_week_bounds(),
        items,
        SCENE_NOW_UTC,
    )
}

pub(crate) fn sample_empty_calendar_scene_snapshot() -> CalendarWeekSnapshot {
    CalendarWeekSnapshot::new(
        0,
        SCENE_DAY_START_UTC + 24 * 3_600,
        scene_week_bounds(),
        Vec::new(),
        SCENE_NOW_UTC,
    )
}

/// The scene calendar shifted by `week_offset` weeks (0 current, 1 next), for soak renders.
pub(crate) fn sample_calendar_scene_for_week(week_offset: i32) -> CalendarWeekSnapshot {
    let base = sample_calendar_scene_snapshot();
    if week_offset == 0 {
        return base;
    }
    let shift = i64::from(week_offset) * 7 * 24 * 3_600;
    let bounds = base
        .days()
        .iter()
        .map(|day| CalendarDayBounds {
            start_epoch_secs: day.start_epoch_secs() + shift,
            end_epoch_secs: day.end_epoch_secs() + shift,
            utc_offset_secs: day.utc_offset_secs(),
            weekday_label: day.weekday_label().to_owned(),
            date_label: day.date_label().to_owned(),
        })
        .collect::<Vec<_>>();
    let mut items: Vec<CalendarItem> = Vec::new();
    for day in base.days() {
        for item in day.items() {
            if items.iter().any(|seen| seen.id == item.id) {
                continue;
            }
            items.push(CalendarItem {
                start_epoch_secs: item.start_epoch_secs + shift,
                end_epoch_secs: item.end_epoch_secs + shift,
                ..item.clone()
            });
        }
    }
    let next_midnight = bounds
        .last()
        .map_or(SCENE_DAY_START_UTC + 24 * 3_600 + shift, |day| {
            day.end_epoch_secs
        });
    CalendarWeekSnapshot::new(week_offset, next_midnight, bounds, items, SCENE_NOW_UTC)
}

pub(crate) fn sample_shelf_photo_thumbnail() -> Option<ThumbnailImage> {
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
                (28.0, 31.0, 38.0)
            } else if ny > hill_a {
                (44.0, 48.0, 58.0)
            } else if sun_d < 0.16 {
                (226.0, 198.0, 152.0)
            } else {
                let sky_t = ny.clamp(0.0, 1.0);
                (
                    (58.0 + 112.0 * sky_t * sky_t).min(255.0),
                    (74.0 + 72.0 * sky_t).min(255.0),
                    (104.0 + 18.0 * (1.0 - sky_t)).max(0.0),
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

pub(crate) fn sample_shelf_pdf_thumbnail() -> Option<ThumbnailImage> {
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
                // Muted terracotta PDF header band.
                (196, 120, 110)
            } else if (32..=36).contains(&y) && (22..=68).contains(&x) {
                (54, 54, 60)
            } else if ((44..=47).contains(&y) && (22..=72).contains(&x))
                || ((54..=57).contains(&y) && (22..=64).contains(&x))
                || ((64..=67).contains(&y) && (22..=70).contains(&x))
                || ((74..=77).contains(&y) && (22..=52).contains(&x))
            {
                (148, 146, 142)
            } else {
                (243, 242, 238)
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

pub(crate) fn sample_populated_shelf_scene() -> (Vec<ShelfEntry>, Vec<(String, ThumbnailImage)>) {
    let photo = ShelfEntry::from_path_with_meta(
        "/Users/tester/Pictures/Sunset-Coast.png",
        2_450_000,
        false,
        None,
    );
    let pdf = ShelfEntry::from_path_with_meta(
        "/Users/tester/Documents/Q4-Roadmap.pdf",
        842_000,
        false,
        None,
    );
    let code = ShelfEntry::from_path_with_meta("/Users/tester/Code/shelf.rs", 14_200, false, None);
    let folder =
        ShelfEntry::from_path_with_meta("/Users/tester/Projects/Design-Assets", 0, true, None);
    let note = ShelfEntry::text("Remember to ship the v1.2 Shelf\nText snippets stay bounded")
        .expect("sample text shelf entry");

    let mut thumbs = Vec::new();
    if let Some(img) = sample_shelf_photo_thumbnail() {
        thumbs.push((photo.id().to_owned(), img));
    }
    if let Some(img) = sample_shelf_pdf_thumbnail() {
        thumbs.push((pdf.id().to_owned(), img));
    }

    (vec![note, photo, pdf, code, folder], thumbs)
}

/// Minimalist fine-art dusk horizon album cover: warm sandstone/terracotta sun disc suspended
/// over layered muted slate silhouettes (zero neon hues or cyber grids).
pub(crate) fn sample_horizon_artwork() -> Option<DecodedArtwork> {
    const DIM: u32 = 176;
    let mut rgba = vec![0u8; (DIM * DIM * 4) as usize];
    for y in 0..DIM {
        let ny = y as f32 / (DIM - 1) as f32;
        for x in 0..DIM {
            let nx = x as f32 / (DIM - 1) as f32;
            let dx = nx - 0.50;
            let dy = ny - 0.42;
            let dist = (dx * dx + dy * dy).sqrt();

            // Layered minimal organic ridges across the lower third.
            let ridge_far = 0.62 + 0.032 * (nx * 4.4 + 0.6).sin();
            let ridge_mid = 0.72 + 0.028 * (nx * 5.2 + 2.3).cos();
            let ridge_near = 0.83 + 0.022 * (nx * 3.8 + 1.1).sin();

            let (r, g, b) = if ny >= ridge_near {
                (24.0, 25.0, 29.0)
            } else if ny >= ridge_mid {
                (38.0, 41.0, 48.0)
            } else if ny >= ridge_far {
                (58.0, 62.0, 72.0)
            } else if dist < 0.22 {
                // Soft sandstone-to-terracotta dusk disc.
                let t = ((ny - 0.20) / 0.44).clamp(0.0, 1.0);
                (
                    220.0 * (1.0 - t) + 188.0 * t,
                    184.0 * (1.0 - t) + 132.0 * t,
                    146.0 * (1.0 - t) + 104.0 * t,
                )
            } else {
                // Quiet charcoal-slate sky warming subtly toward the horizon.
                let horizon_t = (ny / ridge_far).clamp(0.0, 1.0);
                let glow = (1.0 - (dist / 0.55).clamp(0.0, 1.0)).powi(2);
                let sky_r = 34.0 + 88.0 * horizon_t * horizon_t + 36.0 * glow;
                let sky_g = 36.0 + 68.0 * horizon_t * horizon_t + 26.0 * glow;
                let sky_b = 44.0 + 52.0 * horizon_t + 16.0 * glow;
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

pub(crate) fn sample_amber_artwork() -> Option<DecodedArtwork> {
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
                (206.0, 174.0, 124.0)
            } else if ring {
                (156.0, 132.0, 98.0)
            } else {
                (
                    30.0 + 78.0 * (1.0 - ny) * (0.4 + 0.6 * nx),
                    28.0 + 54.0 * (1.0 - ny),
                    26.0 + 28.0 * nx,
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

/// Per-cycle cover art for the soak. When the gate passes `GLANCE_SOAK_ARTWORK`, the real
/// ImageIO decode path runs on a PNG; otherwise this synthetic 176 px cover matches the
/// product's `ARTWORK_MAX_DIM` bound.
pub(crate) fn sample_soak_artwork(dim: u32, phase: u32) -> Option<DecodedArtwork> {
    let mut rgba = vec![0u8; (dim * dim * 4) as usize];
    for y in 0..dim {
        let ny = y as f32 / (dim - 1) as f32;
        for x in 0..dim {
            let nx = x as f32 / (dim - 1) as f32;
            let dx = nx - 0.5;
            let dy = ny - 0.46;
            let dist = (dx * dx + dy * dy).sqrt();
            let ring = (dist * 90.0) as u32;
            let (r, g, b) = if dist < 0.24 {
                let t = (ny * 1.6).clamp(0.0, 1.0);
                (236.0 - 46.0 * t, 206.0 - 72.0 * t, 168.0 - 58.0 * t)
            } else if (ring + phase).is_multiple_of(11) {
                (198.0, 176.0, 146.0)
            } else {
                let glow = (1.0 - dist).clamp(0.0, 1.0).powi(2);
                (
                    26.0 + 92.0 * (1.0 - ny) + 34.0 * glow,
                    27.0 + 70.0 * (1.0 - ny) + 24.0 * glow,
                    31.0 + 48.0 * (1.0 - ny) + 18.0 * glow,
                )
            };
            let idx = ((y * dim + x) * 4) as usize;
            rgba[idx] = r.clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = g.clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = b.clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = 255;
        }
    }
    bound_rgba_and_extract_accent(&rgba, dim, dim).ok()
}

/// Three 96 px Shelf thumbnails, matching `THUMBNAIL_MAX_DIMENSION`.
pub(crate) fn sample_soak_shelf_scene() -> (Vec<ShelfEntry>, Vec<(String, ThumbnailImage)>) {
    const DIM: u32 = 96;
    let entries = [
        (
            "/Users/tester/Pictures/Soak-Coast.png",
            "photo",
            (52.0, 84.0, 120.0),
        ),
        (
            "/Users/tester/Documents/Soak-Plan.pdf",
            "pdf",
            (176.0, 64.0, 58.0),
        ),
        ("/Users/tester/Code/soak.rs", "code", (74.0, 132.0, 96.0)),
    ];
    let mut items = Vec::new();
    let mut thumbs = Vec::new();
    for (path, tone, base) in entries {
        let entry = ShelfEntry::from_path_with_meta(path, 2_450_000, false, None);
        let id = entry.id().to_owned();
        let mut rgba = vec![0u8; (DIM * DIM * 4) as usize];
        for y in 0..DIM {
            let ny = y as f32 / (DIM - 1) as f32;
            for x in 0..DIM {
                let nx = x as f32 / (DIM - 1) as f32;
                let band = ((nx * 7.0 + ny * 3.0) as u32).is_multiple_of(3);
                let weight = if band { 1.18 } else { 0.82 };
                let idx = ((y * DIM + x) * 4) as usize;
                rgba[idx] = (base.0 * weight + 24.0 * nx).clamp(0.0, 255.0) as u8;
                rgba[idx + 1] = (base.1 * weight + 18.0 * ny).clamp(0.0, 255.0) as u8;
                rgba[idx + 2] = (base.2 * weight + 30.0 * (1.0 - ny)).clamp(0.0, 255.0) as u8;
                rgba[idx + 3] = 255;
            }
        }
        if let Some(thumb) = ThumbnailImage::try_new(DIM, DIM, rgba) {
            thumbs.push((id, thumb));
        }
        let _ = tone;
        items.push(entry);
    }
    if let Some(note) = ShelfEntry::text("Soak note: buffers and layouts stay bounded") {
        items.push(note);
    }
    (items, thumbs)
}

pub(crate) fn sample_playing_track() -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::Spotify,
        source_bundle_id: Some("com.spotify.client".into()),
        source_label: "Spotify".into(),
        track_id: "spotify:track:midnight-city".into(),
        title: "Midnight City".into(),
        artist: "M83".into(),
        album: "Hurry Up, We're Dreaming".into(),
        duration_secs: 243.0,
        position_secs: 92.0,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_rate: 1.0,
        playback_state: PlaybackState::Playing,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: Some("scene:midnight-city".into()),
    }
}

pub(crate) fn sample_paused_track() -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: Some("com.apple.Music".into()),
        source_label: "Apple Music".into(),
        track_id: "am:instant-crush".into(),
        title: "Instant Crush (feat. Julian Casablancas)".into(),
        artist: "Daft Punk".into(),
        album: "Random Access Memories".into(),
        duration_secs: 337.0,
        position_secs: 184.0,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_rate: 1.0,
        playback_state: PlaybackState::Paused,
        shuffle: Some(true),
        repeat: Some(RepeatMode::One),
        artwork_key: Some("scene:instant-crush".into()),
    }
}

pub(crate) fn sample_system_track() -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::MediaRemote,
        source_bundle_id: Some("net.imput.helium".into()),
        source_label: "Helium".into(),
        track_id: "system:helium:lofi".into(),
        title: "Lofi Beats to Relax To".into(),
        artist: "Chill Channel".into(),
        album: "YouTube".into(),
        duration_secs: 3_600.0,
        position_secs: 1_200.0,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_rate: 1.0,
        playback_state: PlaybackState::Playing,
        // Browser sessions do not report shuffle/repeat (spec #88 US25): unknown.
        shuffle: None,
        repeat: None,
        artwork_key: Some("scene:horizon".into()),
    }
}

pub(crate) fn sample_unknown_system_track() -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::MediaRemote,
        source_bundle_id: None,
        source_label: String::new(),
        track_id: "system:unknown:browser".into(),
        title: "Now Playing Video".into(),
        artist: "Some Channel".into(),
        album: String::new(),
        duration_secs: 0.0,
        position_secs: 0.0,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_rate: 1.0,
        playback_state: PlaybackState::Playing,
        shuffle: None,
        repeat: None,
        artwork_key: None,
    }
}

#[cfg(target_os = "macos")]
pub fn scene_table() -> &'static [glance_app::host::SceneFixture] {
    &[
        ("warm-dormant", |s| {
            s.set_scene_phase(NotchPhase::WarmDormant);
        }),
        ("deep-dormant", |s| {
            s.set_scene_phase(NotchPhase::DeepDormant);
        }),
        ("compact-pill", |s| {
            s.set_scene_phase(NotchPhase::CompactPill);
        }),
        ("wake-priming", |s| {
            s.set_scene_wake_priming();
        }),
        ("wake-collapsing", |s| {
            s.set_scene_wake_collapsing();
        }),
        ("compact-music", |s| {
            s.set_scene_phase(NotchPhase::CompactPill);
            s.set_music_scene(Some(sample_playing_track()), sample_horizon_artwork(), 0.42);
        }),
        ("compact-music-system", |s| {
            s.set_scene_phase(NotchPhase::CompactPill);
            s.set_music_scene(Some(sample_system_track()), sample_horizon_artwork(), 0.42);
        }),
        ("expanded", |s| {
            s.set_scene_tab(NotchTab::Home);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
        }),
        ("expanded-music", |s| {
            s.set_scene_tab(NotchTab::Home);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
            s.set_music_scene(Some(sample_playing_track()), sample_horizon_artwork(), 0.42);
            s.set_calendar_scene(
                CalendarAuthStatus::Authorized,
                Some(sample_calendar_scene_snapshot()),
                SCENE_NOW_UTC,
            );
        }),
        ("expanded-music-empty", |s| {
            s.set_scene_tab(NotchTab::Home);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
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
        ("expanded-music-system", |s| {
            s.set_scene_tab(NotchTab::Home);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
            s.set_music_scene(Some(sample_system_track()), sample_horizon_artwork(), 0.42);
            s.set_calendar_scene(
                CalendarAuthStatus::Authorized,
                Some(sample_calendar_scene_snapshot()),
                SCENE_NOW_UTC,
            );
        }),
        ("expanded-music-unknown", |s| {
            s.set_scene_tab(NotchTab::Home);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
            s.set_music_scene(Some(sample_unknown_system_track()), None, 0.0);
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
            s.set_shelf_scene(Vec::new(), Vec::new());
        }),
        ("expanded-shelf-drop-ready", |s| {
            s.set_scene_tab(NotchTab::Shelf);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
            s.set_shelf_scene(Vec::new(), Vec::new());
            s.set_drop_scene(DropTarget {
                active: true,
                zone: None,
            });
        }),
        ("expanded-shelf-hover", |s| {
            s.set_scene_tab(NotchTab::Shelf);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
            s.set_shelf_scene(Vec::new(), Vec::new());
            s.set_drop_scene(DropTarget {
                active: true,
                zone: Some(DropZone::Shelf),
            });
        }),
        ("expanded-shelf-populated", |s| {
            s.set_scene_tab(NotchTab::Shelf);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
            let (items, thumbs) = sample_populated_shelf_scene();
            s.set_shelf_scene(items, thumbs);
        }),
        ("expanded-shelf-text", |s| {
            s.set_scene_tab(NotchTab::Shelf);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
            let items: Vec<ShelfEntry> = [
                "Ship the v1.3 Shelf\nwith four text tiles per page",
                "First line only\nSecond line never renders",
                "Cmd+V works while hovering\nthe notch stays unfocused",
                "Four pages hold all sixteen items",
            ]
            .into_iter()
            .map(|text| ShelfEntry::text(text).expect("sample text shelf entry"))
            .collect();
            s.set_shelf_scene(items, Vec::new());
        }),
        ("expanded-shelf-airdrop-hover", |s| {
            s.set_scene_tab(NotchTab::Shelf);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
            s.set_shelf_scene(Vec::new(), Vec::new());
            s.set_drop_scene(DropTarget {
                active: true,
                zone: Some(DropZone::AirDrop),
            });
        }),
        ("expanded-shelf-drop-error", |s| {
            s.set_scene_tab(NotchTab::Shelf);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
            s.set_shelf_scene(Vec::new(), Vec::new());
            s.set_drop_rejection_scene(DropZone::Shelf, "Payload too large (max 64.0 MB)");
        }),
        ("expanded-shelf-airdrop-drop-error", |s| {
            s.set_scene_tab(NotchTab::Shelf);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
            s.set_shelf_scene(Vec::new(), Vec::new());
            s.set_drop_rejection_scene(
                DropZone::AirDrop,
                "That image can’t be dropped (unknown image format)",
            );
        }),
        ("expanded-shelf-sharing", |s| {
            s.set_scene_tab(NotchTab::Shelf);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
            let (items, thumbs) = sample_populated_shelf_scene();
            s.set_shelf_scene(items, thumbs);
            s.set_share_scene(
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
                Some(sample_empty_calendar_scene_snapshot()),
                SCENE_NOW_UTC,
            );
        }),
        ("expanded-calendar-busy", |s| {
            s.set_scene_tab(NotchTab::Home);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
            s.set_calendar_scene(
                CalendarAuthStatus::Authorized,
                Some(sample_busy_calendar_scene_snapshot()),
                SCENE_NOW_UTC,
            );
        }),
        ("expanded-calendar-truncated", |s| {
            s.set_scene_tab(NotchTab::Home);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
            s.set_calendar_scene(
                CalendarAuthStatus::Authorized,
                Some(sample_truncated_calendar_scene_snapshot()),
                SCENE_NOW_UTC,
            );
        }),
        ("expanded-calendar-truncated-complete", |s| {
            s.set_scene_tab(NotchTab::Home);
            s.set_scene_phase(NotchPhase::ExpandedNotch);
            s.set_calendar_scene(
                CalendarAuthStatus::Authorized,
                Some(sample_truncated_calendar_scene_snapshot()),
                SCENE_NOW_UTC,
            );
            // Friday is complete in the same truncated week: it must not show "+N".
            s.set_calendar_selected_day_scene(4);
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
            let _ = s.machine_mut().step(
                PlatformEvent::DisplaysChanged(vec![display]),
                CoreTime::ZERO,
            );
            let _ = s.machine_mut().step(
                PlatformEvent::MediaPlaybackUpdated(sample_playing_track()),
                CoreTime::ZERO,
            );
            let _ = s.machine_mut().step(
                PlatformEvent::FullscreenStateChanged(vec![DisplayFullscreenState {
                    display_uuid: "SCENE-MACBOOK-UUID".into(),
                    is_fullscreen: true,
                    app_bundle_ids: vec!["com.apple.Safari".into()],
                }]),
                CoreTime::ZERO,
            );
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
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_names_are_unique_and_include_core_fixtures() {
        let mut names = SCENE_NAMES.to_vec();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len(), "scene names must be unique");
        assert_eq!(before, 40, "the headless fixture table carries 40 scenes");
        for expected in [
            "warm-dormant",
            "deep-dormant",
            "compact-music",
            "expanded",
            "expanded-shelf-populated",
            "expanded-calendar",
        ] {
            assert!(SCENE_NAMES.contains(&expected), "missing scene {expected}");
        }
    }

    #[test]
    fn pure_scene_fixtures_build_deterministic_data() {
        let week = sample_calendar_scene_snapshot();
        assert_eq!(week.week_offset_weeks(), 0);
        assert!(!week.days().is_empty());
        let busy = sample_busy_calendar_scene_snapshot();
        assert_ne!(week.days().len(), 0);
        assert!(busy.days().iter().map(|d| d.items().len()).sum::<usize>() >= 14);
        let truncated = sample_truncated_calendar_scene_snapshot();
        assert!(
            truncated
                .days()
                .iter()
                .map(|d| d.items().len())
                .sum::<usize>()
                >= 14
        );
        let empty = sample_empty_calendar_scene_snapshot();
        assert_eq!(
            empty.days().iter().map(|d| d.items().len()).sum::<usize>(),
            0
        );
        let shifted = sample_calendar_scene_for_week(1);
        assert_eq!(shifted.week_offset_weeks(), 1);
        let (items, thumbs) = sample_populated_shelf_scene();
        assert!(!items.is_empty());
        assert!(!thumbs.is_empty());
        let (soak_items, soak_thumbs) = sample_soak_shelf_scene();
        assert!(!soak_items.is_empty());
        assert!(!soak_thumbs.is_empty());
        let playing = sample_playing_track();
        assert_eq!(playing.playback_state, PlaybackState::Playing);
        let paused = sample_paused_track();
        assert_eq!(paused.playback_state, PlaybackState::Paused);
        assert!(sample_system_track().provider == MediaProvider::MediaRemote);
        assert!(sample_unknown_system_track().provider == MediaProvider::MediaRemote);
        assert!(sample_horizon_artwork().is_some());
        assert!(sample_amber_artwork().is_some());
        assert!(sample_soak_artwork(64, 3).is_some());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn scene_table_matches_declared_names() {
        let table = scene_table();
        let table_names: Vec<&str> = table.iter().map(|(name, _)| *name).collect();
        assert_eq!(table_names, SCENE_NAMES);
    }
}
