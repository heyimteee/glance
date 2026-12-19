#![forbid(unsafe_code)]

//! Portable `ManualClock` scenarios for issue #169.
//!
//! Every scenario drives the real `glance_core` state machines with an injected clock and
//! returns in milliseconds: there are no wall-clock sleeps. The released `glance-app` binary
//! links none of this; the dev-only `glance-harness` binary runs it on every host.

use std::time::{Duration, Instant};

use glance_core::calendar::{
    CalendarAuthStatus, CalendarDayBounds, CalendarWeekRequest, CalendarWeekSnapshot,
};
use glance_core::clock::{Clock, CoreTime, ManualClock};
use glance_core::machine::{NotchConfig, NotchMachine, NotchPhase};
use glance_core::media::{MediaProvider, MediaTrack, PlaybackState, RepeatMode, SourceHealth};
use glance_core::media_time::{MediaTimeFrame, next_compact_tick};
use glance_core::platform::{PlatformCommand, PlatformEvent, TimerKind};
use serde_json::{Value, json};

/// The stable names accepted by `--clock-scenario`, in report order.
pub const SCENARIO_NAMES: [&str; 3] = ["hour-long-track", "midnight-rollover", "dormant-delay"];

/// Scenarios that intentionally keep wall-clock sleeps and are not virtualized here.
pub const WALL_CLOCK_KEPT: [&str; 3] = ["notch/hover", "notch/compact-time", "notch/wake"];

const TRACK_DURATION_SECS: f64 = 3_600.0;
const TICK_GUARD_SECS: f64 = 0.002;

/// The result of one CLI invocation.
pub struct Outcome {
    pub ok: bool,
    pub json: String,
}

/// Newline-separated scenario names for `--list-clock-scenarios`.
pub fn list_names() -> String {
    let mut text = SCENARIO_NAMES.join("\n");
    text.push('\n');
    text
}

/// Runs the named scenario, or all scenarios when `selected` is `None`.
pub fn run(selected: Option<&str>) -> Outcome {
    let names: Vec<&str> = match selected {
        Some(name) if SCENARIO_NAMES.contains(&name) => vec![name],
        Some(name) => {
            let value = json!({
                "ok": false,
                "error": format!("unknown clock scenario: {name}"),
                "scenarios": [],
                "wall_clock_kept": WALL_CLOCK_KEPT,
            });
            return Outcome {
                ok: false,
                json: serde_json::to_string_pretty(&value)
                    .unwrap_or_else(|_| "{\"ok\":false}".to_owned()),
            };
        }
        None => SCENARIO_NAMES.to_vec(),
    };

    let mut all_ok = true;
    let mut scenarios = Vec::new();
    for name in names {
        let started = Instant::now();
        let result = match name {
            "hour-long-track" => hour_long_track(),
            "midnight-rollover" => midnight_rollover(),
            "dormant-delay" => dormant_delay(),
            other => Err(format!("unknown clock scenario: {other}")),
        };
        let wall_ms = (started.elapsed().as_secs_f64() * 1_000_000.0).round() / 1_000.0;
        match result {
            Ok(detail) => scenarios.push(json!({
                "name": name,
                "ok": true,
                "wall_ms": wall_ms,
                "detail": detail,
            })),
            Err(error) => {
                all_ok = false;
                scenarios.push(json!({
                    "name": name,
                    "ok": false,
                    "wall_ms": wall_ms,
                    "error": error,
                }));
            }
        }
    }

    let value = json!({
        "ok": all_ok,
        "scenarios": scenarios,
        "wall_clock_kept": WALL_CLOCK_KEPT,
    });
    Outcome {
        ok: all_ok,
        json: serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{\"ok\":false}".to_owned()),
    }
}

fn ensure(condition: bool, message: impl Into<String>) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

fn hour_long_track() -> Result<Value, String> {
    let clock = ManualClock::new();
    let mut machine = NotchMachine::new(NotchConfig::default());
    let _ = machine.start_dormant(CoreTime::ZERO);

    let track = MediaTrack {
        provider: MediaProvider::AppleMusic,
        source_bundle_id: Some("com.apple.Music".to_owned()),
        source_label: "Music".to_owned(),
        track_id: "w11-hour-long-track".to_owned(),
        title: "Hour Long Track".to_owned(),
        artist: "Virtual Artist".to_owned(),
        album: "Virtual Album".to_owned(),
        duration_secs: TRACK_DURATION_SECS,
        position_secs: 0.0,
        position_timestamp_secs: 0.0,
        position_known: true,
        playback_state: PlaybackState::Playing,
        playback_rate: 1.0,
        shuffle: Some(false),
        repeat: Some(RepeatMode::Off),
        artwork_key: None,
    };
    let _ = machine.step(PlatformEvent::MediaPlaybackUpdated(track), CoreTime::ZERO);
    ensure(
        machine
            .media()
            .track()
            .is_some_and(|track| track.duration_secs >= 3_600.0),
        "the scene track must be at least an hour long",
    )?;
    ensure(
        machine.media().clock().duration_secs() == TRACK_DURATION_SECS,
        format!(
            "clock duration was {}",
            machine.media().clock().duration_secs()
        ),
    )?;
    ensure(
        machine.media().clock().is_playing(),
        "the media clock did not start playing",
    )?;
    ensure(
        machine.is_media_active(),
        "the media live activity did not become active",
    )?;

    let mut tick_count = 0u32;
    let mut previous_elapsed = 0.0f64;
    let mut min_tick_delay = f64::INFINITY;
    let mut max_tick_delay = 0.0f64;
    loop {
        let elapsed = machine
            .media()
            .clock()
            .elapsed_at(clock.now().as_secs_f64());
        let Some(delay) = next_compact_tick(elapsed, TRACK_DURATION_SECS, true, true, 1.0) else {
            break;
        };
        ensure(
            delay.is_finite() && delay > 0.0 && delay <= 1.0 + TICK_GUARD_SECS + 1e-9,
            format!("tick delay {delay} out of cadence at elapsed {elapsed}"),
        )?;
        clock.advance(Duration::from_secs_f64(delay));
        let next_elapsed = machine
            .media()
            .clock()
            .elapsed_at(clock.now().as_secs_f64());
        ensure(
            next_elapsed >= previous_elapsed,
            format!("elapsed went backwards: {previous_elapsed} -> {next_elapsed}"),
        )?;
        previous_elapsed = next_elapsed;
        min_tick_delay = min_tick_delay.min(delay);
        max_tick_delay = max_tick_delay.max(delay);
        tick_count += 1;
        ensure(
            tick_count <= 4_000,
            "the tick plan did not stop at the end of the hour",
        )?;
    }

    let end_now = clock.now().as_secs_f64();
    let end_elapsed = machine.media().clock().elapsed_at(end_now);
    ensure(
        tick_count == 3_600,
        format!("expected 3600 whole-second ticks, got {tick_count}"),
    )?;
    ensure(
        (end_elapsed - TRACK_DURATION_SECS).abs() <= 1e-6,
        format!("end elapsed {end_elapsed} did not reach {TRACK_DURATION_SECS}"),
    )?;
    let end_remaining = (TRACK_DURATION_SECS - end_elapsed).max(0.0);
    ensure(
        end_remaining.abs() <= 1e-6,
        "remaining time was not zero at end",
    )?;
    ensure(
        next_compact_tick(end_elapsed, TRACK_DURATION_SECS, true, true, 1.0).is_none(),
        "the compact tick plan must return None at the track end",
    )?;

    let track = machine
        .media()
        .track()
        .cloned()
        .ok_or_else(|| "no selected track after playback".to_owned())?;
    let start_frame = MediaTimeFrame::at(&track, machine.media().clock(), 0.0);
    let mid_frame = MediaTimeFrame::at(&track, machine.media().clock(), 1_800.0);
    let end_frame = MediaTimeFrame::at(&track, machine.media().clock(), end_now);
    ensure(
        start_frame.elapsed_secs == 0.0 && start_frame.elapsed_text == "0:00",
        format!("start frame: {start_frame:?}"),
    )?;
    ensure(
        (mid_frame.elapsed_secs - 1_800.0).abs() <= 1e-6
            && mid_frame.elapsed_text == "30:00"
            && (mid_frame.progress - 0.5).abs() <= 1e-6,
        format!("midpoint frame: {mid_frame:?}"),
    )?;
    ensure(
        (end_frame.elapsed_secs - TRACK_DURATION_SECS).abs() <= 1e-6
            && end_frame.elapsed_text == "1:00:00"
            && (end_frame.progress - 1.0).abs() <= 1e-6,
        format!("end frame: {end_frame:?}"),
    )?;

    // End-of-track staleness: the source goes past duration + tolerance without a fresh update,
    // so the ended source is cleared out of playback and the clock is stopped cleanly.
    let stale_at = 3_603.0;
    clock.set(CoreTime::from_secs_f64(stale_at));
    let stale_effects = machine.evaluate_media_staleness(stale_at);
    let stale_commands: Vec<PlatformCommand> = stale_effects.into_iter().collect();
    ensure(
        machine.media().source_health(MediaProvider::AppleMusic) == SourceHealth::Ended,
        format!(
            "source health was {:?}",
            machine.media().source_health(MediaProvider::AppleMusic)
        ),
    )?;
    ensure(
        machine.media().track().is_none(),
        "the ended source is still selected",
    )?;
    ensure(
        machine.media().clock().state() == PlaybackState::Stopped
            && !machine.media().clock().is_active(),
        format!(
            "the media clock was not cleared on staleness: {:?}",
            machine.media().clock().state()
        ),
    )?;
    let stale_elapsed = machine.media().clock().elapsed_at(stale_at + 600.0);
    ensure(
        stale_elapsed == 0.0,
        format!("the cleared stale clock advanced to {stale_elapsed}"),
    )?;
    ensure(
        !machine.is_media_active(),
        "media live activity stayed active after staleness",
    )?;
    ensure(
        !stale_commands.is_empty(),
        "staleness emitted no state transition command",
    )?;

    Ok(json!({
        "duration_secs": TRACK_DURATION_SECS,
        "ticks": tick_count,
        "min_tick_delay_secs": min_tick_delay,
        "max_tick_delay_secs": max_tick_delay,
        "halfway_remaining_secs": TRACK_DURATION_SECS - mid_frame.elapsed_secs,
        "end_remaining_secs": end_remaining,
        "end_elapsed_text": end_frame.elapsed_text,
        "stale_health": "ended",
        "stale_clock_state": "stopped",
        "stale_elapsed_secs": stale_elapsed,
        "stale_commands": stale_commands.len(),
    }))
}

fn midnight_rollover() -> Result<Value, String> {
    let utc_offset_secs = 0i32;
    let day_secs = 86_400i64;
    let week_start = 1_800_000_000i64 - (1_800_000_000i64 % day_secs);
    let next_midnight = week_start + day_secs;
    let now_epoch_secs = next_midnight - 30;
    let bounds: Vec<CalendarDayBounds> = (0..7i64)
        .map(|index| {
            let start = week_start + index * day_secs;
            CalendarDayBounds {
                start_epoch_secs: start,
                end_epoch_secs: start + day_secs,
                utc_offset_secs,
                weekday_label: format!("D{index}"),
                date_label: format!("{}", index + 1),
            }
        })
        .collect();
    let snapshot = CalendarWeekSnapshot::new(0, next_midnight, bounds, Vec::new(), now_epoch_secs);
    ensure(
        snapshot.week_start_epoch_secs() == week_start,
        format!(
            "snapshot week start {} != {week_start}",
            snapshot.week_start_epoch_secs()
        ),
    )?;
    let delay = snapshot.duration_until_midnight(now_epoch_secs);
    ensure(
        delay == Duration::from_secs(30),
        format!("snapshot midnight delay was {delay:?}"),
    )?;

    let clock = ManualClock::new();
    let mut machine = NotchMachine::new(NotchConfig::default());
    let _ = machine.step(PlatformEvent::SetCalendarEnabled(true), CoreTime::ZERO);
    let _ = machine.step(
        PlatformEvent::CalendarAuthChanged(CalendarAuthStatus::Authorized),
        CoreTime::ZERO,
    );
    let _ = machine.step(
        PlatformEvent::CalendarUpdated {
            snapshot: snapshot.clone(),
            now_epoch_secs,
        },
        CoreTime::ZERO,
    );
    let deadline = machine.deadline(TimerKind::CalendarMidnightRollover);
    ensure(
        deadline == Some(CoreTime::from_secs_f64(30.0)),
        format!("scheduled midnight deadline was {deadline:?}"),
    )?;
    ensure(
        machine.calendar().snapshot().is_some(),
        "calendar snapshot was not accepted",
    )?;

    let before_due = clock.advance(Duration::from_millis(29_999));
    let before_effects = machine.poll_deadlines(before_due);
    ensure(
        before_effects.is_empty(),
        "a deadline fired before midnight",
    )?;
    ensure(
        machine.deadline_fires() == 0,
        format!("deadline fired early: {}", machine.deadline_fires()),
    )?;

    let at_due = clock.advance(Duration::from_millis(1));
    let due_effects = machine.poll_deadlines(at_due);
    let due_commands: Vec<PlatformCommand> = due_effects.into_iter().collect();
    ensure(
        due_commands.len() == 1,
        format!(
            "expected one midnight rollover command, got {}: {due_commands:?}",
            due_commands.len()
        ),
    )?;
    match &due_commands[0] {
        PlatformCommand::RefreshCalendar { week } => {
            ensure(
                *week == CalendarWeekRequest::WeekStart(week_start),
                format!("midnight refresh did not preserve the week start: {week:?}"),
            )?;
        }
        other => {
            return Err(format!(
                "expected RefreshCalendar at midnight, got {other:?}"
            ));
        }
    }
    ensure(
        machine
            .deadline(TimerKind::CalendarMidnightRollover)
            .is_none(),
        "the midnight rollover deadline stayed armed after firing",
    )?;
    ensure(
        machine.deadline_fires() == 1,
        format!("midnight deadline fired {} times", machine.deadline_fires()),
    )?;
    let (preserved_week_start, preserved_week_end) = {
        let preserved = machine
            .calendar()
            .snapshot()
            .ok_or_else(|| "calendar snapshot disappeared at midnight".to_owned())?;
        ensure(
            preserved.week_start_epoch_secs() == week_start
                && preserved.week_end_epoch_secs() == week_start + 7 * day_secs,
            format!(
                "loaded week boundary changed: {}..{}",
                preserved.week_start_epoch_secs(),
                preserved.week_end_epoch_secs()
            ),
        )?;
        (
            preserved.week_start_epoch_secs(),
            preserved.week_end_epoch_secs(),
        )
    };

    let after_due = clock.advance(Duration::from_secs(10));
    let after_commands: Vec<PlatformCommand> =
        machine.poll_deadlines(after_due).into_iter().collect();
    let extra_refresh = after_commands
        .iter()
        .filter(|command| matches!(command, PlatformCommand::RefreshCalendar { .. }))
        .count();
    ensure(
        extra_refresh == 0 && machine.deadline_fires() == 1,
        format!(
            "rollover repeated: extra_refresh={extra_refresh} fires={}",
            machine.deadline_fires()
        ),
    )?;

    Ok(json!({
        "week_start_epoch_secs": week_start,
        "next_midnight_epoch_secs": next_midnight,
        "seed_epoch_secs": now_epoch_secs,
        "scheduled_delay_ms": 30_000,
        "fired_at_ms": 30_000,
        "rollover_commands": 1,
        "fires": 1,
        "preserved_week_start": preserved_week_start,
        "preserved_week_end": preserved_week_end,
    }))
}

fn dormant_delay() -> Result<Value, String> {
    let hover_delay = Duration::from_millis(250);
    let leave_delay = Duration::from_millis(500);
    let deep_dormant_timeout = Duration::from_secs(2);
    let config = NotchConfig {
        hover_delay,
        leave_delay,
        deep_dormant_timeout,
        hover_wake_in_fullscreen: true,
    };
    let clock = ManualClock::new();
    let mut machine = NotchMachine::new(config);
    let _ = machine.start_dormant(CoreTime::ZERO);
    ensure(
        machine.phase() == NotchPhase::WarmDormant,
        format!("initial phase was {:?}", machine.phase()),
    )?;
    ensure(
        machine.deadline(TimerKind::DeepDormant) == Some(CoreTime::from_millis(2_000)),
        format!(
            "initial deep dormant deadline was {:?}",
            machine.deadline(TimerKind::DeepDormant)
        ),
    )?;

    let _ = machine.step(PlatformEvent::PointerEnteredNotch, CoreTime::ZERO);
    ensure(
        machine.phase() == NotchPhase::WarmDormant && machine.is_hovered(),
        "pointer entry did not arm the hover state while still dormant",
    )?;
    ensure(
        machine.deadline(TimerKind::HoverEnter) == Some(CoreTime::from_millis(250)),
        format!(
            "hover-enter deadline was {:?}",
            machine.deadline(TimerKind::HoverEnter)
        ),
    )?;
    ensure(
        machine.deadline(TimerKind::DeepDormant).is_none(),
        "deep dormant stayed armed after pointer entry",
    )?;

    let before_hover = clock.advance(Duration::from_millis(249));
    let early = machine.poll_deadlines(before_hover);
    ensure(
        early.is_empty() && machine.phase() == NotchPhase::WarmDormant,
        format!("hover-enter fired early: phase {:?}", machine.phase()),
    )?;
    ensure(
        machine.deadline_fires() == 0,
        "deadline fired before 250 ms",
    )?;

    let at_hover = clock.advance(Duration::from_millis(1));
    let _ = machine.poll_deadlines(at_hover);
    ensure(
        machine.phase() == NotchPhase::ExpandedNotch,
        format!(
            "expected ExpandedNotch after hover delay, got {:?}",
            machine.phase()
        ),
    )?;
    ensure(
        machine.deadline_fires() == 1,
        format!("hover-enter fires was {}", machine.deadline_fires()),
    )?;

    let _ = machine.step(PlatformEvent::PointerLeftNotch, at_hover);
    ensure(
        machine.phase() == NotchPhase::ExpandedNotch,
        "pointer leave collapsed immediately instead of using the grace delay",
    )?;
    ensure(
        machine.deadline(TimerKind::HoverLeave) == Some(CoreTime::from_millis(750)),
        format!(
            "hover-leave deadline was {:?}",
            machine.deadline(TimerKind::HoverLeave)
        ),
    )?;

    let before_leave = clock.advance(Duration::from_millis(499));
    let leave_early = machine.poll_deadlines(before_leave);
    ensure(
        leave_early.is_empty() && machine.phase() == NotchPhase::ExpandedNotch,
        format!("collapse fired early: phase {:?}", machine.phase()),
    )?;
    ensure(
        machine.deadline_fires() == 1,
        "collapse deadline fired early",
    )?;

    let at_leave = clock.advance(Duration::from_millis(1));
    let _ = machine.poll_deadlines(at_leave);
    ensure(
        machine.phase() == NotchPhase::WarmDormant,
        format!(
            "expected WarmDormant after grace, got {:?}",
            machine.phase()
        ),
    )?;
    ensure(
        machine.deadline_fires() == 2,
        format!("collapse fires was {}", machine.deadline_fires()),
    )?;
    ensure(
        machine.deadline(TimerKind::DeepDormant) == Some(CoreTime::from_millis(2_750)),
        format!(
            "deep dormant deadline was {:?}",
            machine.deadline(TimerKind::DeepDormant)
        ),
    )?;

    let before_dormant = clock.advance(Duration::from_millis(1_999));
    let dormant_early = machine.poll_deadlines(before_dormant);
    ensure(
        dormant_early.is_empty() && machine.phase() == NotchPhase::WarmDormant,
        format!("deep dormant fired early: phase {:?}", machine.phase()),
    )?;
    ensure(
        machine.deadline_fires() == 2,
        "deep dormant deadline fired early",
    )?;

    let at_dormant = clock.advance(Duration::from_millis(1));
    let _ = machine.poll_deadlines(at_dormant);
    ensure(
        machine.phase() == NotchPhase::DeepDormant,
        format!(
            "expected DeepDormant after inactivity, got {:?}",
            machine.phase()
        ),
    )?;
    ensure(
        machine.deadline_fires() == 3,
        format!("dormant fires was {}", machine.deadline_fires()),
    )?;
    ensure(
        machine.is_gpu_released() && !machine.has_pending_timers(),
        "DeepDormant must release the GPU and leave no pending timer",
    )?;

    Ok(json!({
        "hover_delay_ms": 250,
        "leave_delay_ms": 500,
        "deep_dormant_delay_ms": 2_000,
        "transitions": [
            {"at_ms": 250, "to": "expanded_notch"},
            {"at_ms": 750, "to": "warm_dormant"},
            {"at_ms": 2_750, "to": "deep_dormant"}
        ],
        "deadline_fires": machine.deadline_fires(),
        "final_phase": machine.phase().label(),
        "manual_clock_ms": clock.now().as_duration().as_millis() as u64,
    }))
}
