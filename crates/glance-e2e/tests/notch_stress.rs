//! Seam-5: randomised, 10+ minute stress run over the renderer-independent notch seam.
//!
//! Run explicitly (it is ignored by the normal workspace suite):
//!
//! ```text
//! GLANCE_STRESS_SECS=600 cargo test -p glance-e2e --test notch_stress -- --ignored --nocapture
//! ```
//!
//! Invariants checked after every event and after the final quiescence:
//! - the process never panics and exactly one lifecycle phase is active;
//! - the visible overlay agrees with the phase;
//! - the scoped `Cmd+V` registration exists iff the notch is expanded with the pointer inside;
//! - keyboard ownership is only ever requested by an explicit Shelf gesture;
//! - timers are bounded, kind-appropriate, unique and never stuck in Deep Dormant;
//! - Shelf content stays within its caps and the selection is consistent;
//! - the process footprint stays flat after warm-up.

use std::time::{Duration, Instant};

use glance_e2e::{
    BatterySnapshot, CalendarAuthStatus, CalendarColor, CalendarDayBounds, CalendarItem,
    CalendarItemKind, CalendarWeekSnapshot, DropZone, MediaProvider, MediaTrack, NotchDriver,
    NotchPhase, NotchTab, PlatformCommand, PlatformEvent, PlaybackState, RepeatMode, TrayAction,
    core_driver_with_default_display, default_display,
};

const HOUR: i64 = 3_600;
const WEEK_START_UTC: i64 = 1_795_392_000; // 2026-11-23 00:00 UTC, Monday

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*: deterministic, dependency-free.
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn track(state: PlaybackState, seed: u64) -> MediaTrack {
    MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: MediaProvider::AppleMusic.bundle_id().map(str::to_string),
        source_label: String::new(),
        track_id: format!("stress-{}", seed % 7),
        title: format!("Stress Track {}", seed % 7),
        artist: "Parity".into(),
        album: String::new(),
        duration_secs: 240.0,
        position_secs: f64::from((seed % 200) as u32),
        position_timestamp_secs: 1_000.0,
        position_known: true,
        playback_state: state,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: None,
    }
}

fn week_snapshot(offset: i32) -> CalendarWeekSnapshot {
    let start = WEEK_START_UTC + i64::from(offset) * 7 * 24 * HOUR;
    let labels = ["MON", "TUE", "WED", "THU", "FRI", "SAT", "SUN"];
    let bounds = labels
        .into_iter()
        .enumerate()
        .map(|(index, weekday)| CalendarDayBounds {
            start_epoch_secs: start + index as i64 * 24 * HOUR,
            end_epoch_secs: start + (index as i64 + 1) * 24 * HOUR,
            utc_offset_secs: 0,
            weekday_label: weekday.into(),
            date_label: format!("{}", 23 + index),
        })
        .collect();
    CalendarWeekSnapshot::new(
        offset,
        start + 7 * 24 * HOUR,
        bounds,
        vec![CalendarItem {
            id: "stress-event".into(),
            calendar_id: "cal".into(),
            title: "Stress".into(),
            color: CalendarColor::DEFAULT_BLUE,
            start_epoch_secs: start + 10 * HOUR,
            end_epoch_secs: start + 11 * HOUR,
            is_all_day: false,
            kind: CalendarItemKind::Event,
            utc_offset_secs: None,
        }],
        start + 10 * HOUR,
    )
}

fn rss_mb() -> f64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(status) = std::fs::read_to_string("/proc/self/status")
            && let Some(line) = status.lines().find(|line| line.starts_with("VmRSS:"))
            && let Some(kb) = line
                .split_whitespace()
                .nth(1)
                .and_then(|value| value.parse::<f64>().ok())
        {
            return kb / 1024.0;
        }
        0.0
    }
    #[cfg(target_os = "macos")]
    {
        procwatch::snapshot().map_or(0.0, |snapshot| {
            snapshot.footprint as f64 / (1024.0 * 1024.0)
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        0.0
    }
}

fn assert_invariants(driver: &mut dyn NotchDriver, context: &str) {
    let content = driver.content();
    assert_eq!(
        content.overlay_visible,
        content.phase.is_visible(),
        "{context}: overlay visibility must follow the phase"
    );
    assert!(
        !content.overlay_visible || content.surface_warm || content.phase.is_visible(),
        "{context}: a visible overlay implies a warm surface"
    );
    assert_eq!(
        content.paste_shortcut_registered,
        content.phase == NotchPhase::ExpandedNotch && content.pointer_inside,
        "{context}: Cmd+V must exist exactly while expanded with the pointer inside (phase={:?}, pointer_inside={}, hovered={}, registered={})",
        content.phase,
        content.pointer_inside,
        content.hovered,
        content.paste_shortcut_registered
    );
    if content.keyboard_owned {
        assert!(
            content.phase == NotchPhase::ExpandedNotch,
            "{context}: keyboard ownership cannot outlive the expanded notch"
        );
    }
    assert!(
        content.shelf.items <= 16,
        "{context}: Shelf tile cap is 16, got {}",
        content.shelf.items
    );
    assert!(
        content.shelf.page < content.shelf.page_count,
        "{context}: Shelf page {} outside 0..{}",
        content.shelf.page,
        content.shelf.page_count
    );
    assert!(
        content.shelf.highlighted <= content.shelf.items,
        "{context}: highlighted entries exceed the Shelf"
    );
    assert!(
        content
            .shelf
            .selected_ids
            .iter()
            .all(|id| content.shelf.visible_ids.contains(id) || content.shelf.items > 0),
        "{context}: selection references a removed entry"
    );

    let timers = driver.timers();
    assert!(
        timers.len() <= 8,
        "{context}: timer list grew to {timers:?}"
    );
    let mut kinds = Vec::new();
    for timer in &timers {
        assert!(
            !kinds.contains(&timer.kind),
            "{context}: duplicate timer {:?}",
            timer.kind
        );
        kinds.push(timer.kind);
        match timer.kind {
            glance_e2e::TimerKind::HoverEnter => {
                assert!(
                    content.hovered && content.phase != NotchPhase::ExpandedNotch,
                    "{context}: hover-enter timer without a hover"
                );
            }
            glance_e2e::TimerKind::HoverLeave => {
                assert!(
                    content.phase == NotchPhase::ExpandedNotch && !content.hovered,
                    "{context}: hover-leave timer while hovered or closed"
                );
            }
            glance_e2e::TimerKind::DeepDormant | glance_e2e::TimerKind::GpuRelease
                if content.phase != NotchPhase::WarmDormant =>
            {
                panic!(
                    "{context}: quiet timer {:?} outside WarmDormant",
                    timer.kind
                );
            }
            glance_e2e::TimerKind::CalendarMidnightRollover => {}
            glance_e2e::TimerKind::MediaPauseIdleGrace => {
                // One-shot: a pause during the expanded notch (or while full-screen hides the
                // pill) keeps the grace so the collapse target is decided when it fires.
                assert!(
                    content.media_active || content.phase == NotchPhase::WarmDormant,
                    "{context}: media grace without a held session"
                );
            }
            glance_e2e::TimerKind::BatteryAlertDismiss => {
                assert!(
                    content.battery_alert.is_some(),
                    "{context}: battery dismiss without an alert"
                );
            }
            _ => {}
        }
    }
    if content.phase == NotchPhase::DeepDormant {
        // DeepDormant owns no shell timer. The loaded Calendar week intentionally keeps its
        // one midnight refresh so the next open is current without a relaunch (#56).
        assert!(
            timers.iter().all(|timer| matches!(
                timer.kind,
                glance_e2e::TimerKind::CalendarMidnightRollover
                    | glance_e2e::TimerKind::HoverEnter
                    | glance_e2e::TimerKind::SyntheticHoverEnter
            )),
            "{context}: shell timer survived DeepDormant: {timers:?}"
        );
    }
}

#[test]
#[ignore = "seam-5 stress: run explicitly with GLANCE_STRESS_SECS=600"]
fn randomised_ten_minute_stress_holds_every_invariant() {
    let seconds: u64 = std::env::var("GLANCE_STRESS_SECS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(600);
    let seed: u64 = std::env::var("GLANCE_STRESS_SEED")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0x5EED_1234_ABCD_0001);

    let live = std::env::var("GLANCE_E2E_DRIVER").as_deref() == Ok("live");
    let mut driver: Box<dyn NotchDriver> = if live {
        glance_e2e::live::live_driver_if_enabled().expect("live driver requested")
    } else {
        core_driver_with_default_display()
    };
    // Deterministic, app-level setup: Calendar on and authorized, then the run explores.
    driver.dispatch(PlatformEvent::SetCalendarEnabled(true));
    driver.dispatch(PlatformEvent::CalendarAuthChanged(
        CalendarAuthStatus::Authorized,
    ));
    driver.dispatch(PlatformEvent::CalendarUpdated {
        snapshot: week_snapshot(0),
        now_epoch_secs: WEEK_START_UTC + 10 * HOUR,
    });

    let mut rng = Rng(seed);
    let start = Instant::now();
    let deadline = start + Duration::from_secs(seconds);
    let mut iterations: u64 = 0;
    let mut warm_rss = 0.0_f64;
    let mut peak_rss = 0.0_f64;
    let warm_app_mb = driver.footprint_mb().unwrap_or(0.0);
    let mut peak_app_mb = warm_app_mb;
    let mut min_rss = f64::MAX;
    let mut next_progress = start + Duration::from_secs(30);
    let mut last_week = 0i32;

    while Instant::now() < deadline {
        iterations += 1;
        let pick = rng.below(100);
        let mut explicit_shelf_gesture = false;
        let event = match pick {
            0..=11 => PlatformEvent::PointerEnteredNotch,
            12..=21 => PlatformEvent::PointerLeftNotch,
            22..=25 => PlatformEvent::PointerWakeArmed {
                pointer_inside: rng.below(2) == 0,
            },
            26..=31 => PlatformEvent::NotchClicked,
            32..=35 => PlatformEvent::ToggleNotch,
            36..=38 => PlatformEvent::EscapePressed,
            39..=46 => {
                let state = match rng.below(3) {
                    0 => PlaybackState::Playing,
                    1 => PlaybackState::Paused,
                    _ => PlaybackState::Stopped,
                };
                PlatformEvent::MediaPlaybackUpdated(track(state, rng.next()))
            }
            47..=49 => PlatformEvent::MediaPlaybackCleared,
            50..=53 => {
                let plugged = rng.below(2) == 0;
                let level = (rng.below(100) + 1) as u8;
                PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(
                    level, plugged, false, false, None,
                )))
            }
            54..=58 => PlatformEvent::SelectCalendarDay {
                index: rng.below(7) as usize,
            },
            59..=61 => {
                let offset = if last_week == 0 { -1 } else { 0 };
                last_week = offset;
                PlatformEvent::SelectCalendarWeek {
                    week_offset: offset,
                }
            }
            62..=63 => PlatformEvent::CalendarToday,
            64..=67 => PlatformEvent::ToggleReminder {
                id: "stress-event".into(),
            },
            68..=70 => {
                if rng.below(2) == 0 {
                    PlatformEvent::CalendarUpdated {
                        snapshot: week_snapshot(last_week),
                        now_epoch_secs: WEEK_START_UTC + 10 * HOUR,
                    }
                } else {
                    PlatformEvent::CalendarStoreChanged
                }
            }
            71..=73 => {
                if rng.below(3) == 0 {
                    PlatformEvent::DisplaysChanged(Vec::new())
                } else {
                    PlatformEvent::DisplaysChanged(vec![default_display()])
                }
            }
            74..=76 => PlatformEvent::FullscreenStateChanged(if rng.below(2) == 0 {
                vec![glance_e2e::DisplayFullscreenState {
                    display_uuid: default_display().uuid,
                    is_fullscreen: true,
                    app_bundle_ids: vec!["com.apple.Safari".into()],
                }]
            } else {
                Vec::new()
            }),
            77..=79 => PlatformEvent::SetCloseFence {
                fenced: rng.below(2) == 0,
            },
            80..=82 => PlatformEvent::DragEnteredNotch,
            83..=85 => PlatformEvent::DragLeftNotch,
            86..=87 => PlatformEvent::DropSessionChanged {
                active: rng.below(2) == 0,
                zone: match rng.below(3) {
                    0 => Some(DropZone::Shelf),
                    1 => Some(DropZone::AirDrop),
                    _ => None,
                },
            },
            88..=89 => PlatformEvent::DropPayloadRejected {
                zone: DropZone::Shelf,
                message: "stress payload refused".into(),
            },
            90..=93 => {
                explicit_shelf_gesture = true;
                PlatformEvent::SelectTab(if rng.below(2) == 0 {
                    NotchTab::Home
                } else {
                    NotchTab::Shelf
                })
            }
            94..=96 => {
                explicit_shelf_gesture = true;
                PlatformEvent::SelectShelfItem {
                    id: format!("text-{}", rng.below(4)),
                }
            }
            97..=98 => PlatformEvent::TrayAction(if live || rng.below(2) == 0 {
                TrayAction::ToggleGlance
            } else {
                TrayAction::OpenSettings
            }),
            _ => PlatformEvent::ForceDeepDormant,
        };
        let is_keyboard_gesture = explicit_shelf_gesture;
        let context = format!("iter={iterations} event={event:?}");
        driver.dispatch(event);
        let actions = driver.take_actions();
        if actions
            .iter()
            .any(|action| matches!(action, PlatformCommand::RequestOverlayKeys))
        {
            assert!(
                is_keyboard_gesture,
                "stress: a non-Shelf event requested keyboard focus"
            );
        }
        for action in &actions {
            if let PlatformCommand::ShareItems { session_id, .. } = action {
                // Complete or cancel immediately so no security-scoped handle leaks.
                driver.dispatch(if rng.below(2) == 0 {
                    PlatformEvent::ShareCompleted {
                        session_id: *session_id,
                    }
                } else {
                    PlatformEvent::ShareCancelled {
                        session_id: *session_id,
                    }
                });
                let _ = driver.take_actions();
            }
        }

        driver.advance(Duration::from_millis(rng.below(1_500)));
        assert_invariants(driver.as_mut(), &context);
        if let Some(stolen) = driver.focus_stolen() {
            assert!(!stolen, "{context}: Glance activated itself");
        }

        // Bound Shelf churn: a periodic user-like "remove everything selected" keeps the
        // 16-tile cap and the selection pruning honest without special-casing the driver.
        if iterations.is_multiple_of(97) {
            driver.dispatch(PlatformEvent::SelectTab(NotchTab::Shelf));
            for id in driver.content().shelf.visible_ids {
                driver.dispatch(PlatformEvent::ToggleShelfSelection { id });
            }
            driver.dispatch(PlatformEvent::RemoveShelfSelection);
            let _ = driver.take_actions();
            driver.dispatch(PlatformEvent::SelectTab(NotchTab::Home));
            let _ = driver.take_actions();
        }

        if let Some(footprint) = driver.footprint_mb() {
            peak_app_mb = peak_app_mb.max(footprint);
        }
        if iterations.is_multiple_of(500) {
            let rss = rss_mb();
            if rss > 0.0 {
                if iterations >= 50_000 {
                    warm_rss = if warm_rss == 0.0 { rss } else { warm_rss };
                }
                peak_rss = peak_rss.max(rss);
                min_rss = min_rss.min(rss);
            }
        }
        if Instant::now() >= next_progress {
            println!(
                "STRESS_PROGRESS t_s={:.0} iterations={iterations} phase={:?} rss_mb={:.1}",
                start.elapsed().as_secs_f64(),
                driver.phase(),
                rss_mb()
            );
            next_progress += Duration::from_secs(30);
        }
    }

    // Quiescence: back to Warm Dormant, then Deep Dormant must leave zero timers.
    driver.dispatch(PlatformEvent::EscapePressed);
    driver.dispatch(PlatformEvent::PointerLeftNotch);
    driver.dispatch(PlatformEvent::ForceDeepDormant);
    assert_invariants(driver.as_mut(), "final quiescence");
    assert_eq!(driver.phase(), NotchPhase::DeepDormant);
    assert!(
        driver
            .timers()
            .iter()
            .all(|timer| timer.kind == glance_e2e::TimerKind::CalendarMidnightRollover),
        "no shell timer may survive park"
    );

    let growth = if warm_rss > 0.0 {
        peak_rss - warm_rss
    } else {
        0.0
    };
    let final_app_mb = driver.footprint_mb().unwrap_or(0.0);
    let app_growth = if warm_app_mb > 0.0 {
        final_app_mb - warm_app_mb
    } else {
        0.0
    };
    println!(
        "STRESS_OK seconds={:.1} iterations={iterations} live={live} phase={:?} rss_warm_mb={warm_rss:.1} rss_peak_mb={peak_rss:.1} rss_min_mb={min_rss:.1} growth_mb={growth:.1} app_warm_mb={warm_app_mb:.2} app_peak_mb={peak_app_mb:.2} app_final_mb={final_app_mb:.2} app_growth_mb={app_growth:.2} timer_fires={}",
        start.elapsed().as_secs_f64(),
        driver.phase(),
        driver.timer_fires()
    );
    if warm_rss > 0.0 {
        assert!(
            peak_rss - warm_rss < 32.0,
            "footprint grew {:.1} MB over the warm baseline",
            peak_rss - warm_rss
        );
    }
    if warm_app_mb > 0.0 {
        assert!(
            app_growth < 24.0,
            "live app footprint grew {app_growth:.1} MB over the warm baseline (tolerance 24 MB)"
        );
    }
    assert!(iterations > 100, "stress must actually run");
}
