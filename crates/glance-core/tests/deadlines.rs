//! Deterministic-time tests for core-owned deadlines (#126).
//!
//! Every transition advances through `NotchMachine::step(event, now)` and
//! `NotchMachine::poll_deadlines(now)` with an explicit `CoreTime`; nothing reads a host clock.

use std::time::Duration;

use glance_core::battery::BatterySnapshot;
use glance_core::clock::{Clock, CoreTime, ManualClock, SystemClock};
use glance_core::machine::{
    GPU_RELEASE_DELAY, NotchConfig, NotchMachine, NotchPhase, SYNTHETIC_HOVER_DEBOUNCE,
};
use glance_core::platform::{PlatformCommand, PlatformEvent, TimerKind};

fn config() -> NotchConfig {
    NotchConfig {
        hover_delay: Duration::from_millis(250),
        leave_delay: Duration::from_millis(300),
        deep_dormant_timeout: Duration::from_secs(60),
        hover_wake_in_fullscreen: true,
    }
}

fn started_machine(config: NotchConfig) -> NotchMachine {
    let mut machine = NotchMachine::new(config);
    let _ = machine.start_dormant(CoreTime::ZERO);
    machine
}

fn has_command(
    effects: impl IntoIterator<Item = PlatformCommand>,
    wanted: &PlatformCommand,
) -> bool {
    effects.into_iter().any(|command| &command == wanted)
}

#[test]
fn warm_dormant_enters_deep_dormant_only_at_its_deadline() {
    let mut machine = started_machine(config());
    assert_eq!(machine.phase(), NotchPhase::WarmDormant);
    assert_eq!(
        machine.deadline(TimerKind::DeepDormant),
        Some(CoreTime::from_millis(60_000))
    );
    assert_eq!(
        machine.deadline(TimerKind::GpuRelease),
        Some(CoreTime::from_millis(GPU_RELEASE_DELAY.as_millis() as u64))
    );
    assert_eq!(
        machine.next_deadline(),
        Some(CoreTime::from_millis(GPU_RELEASE_DELAY.as_millis() as u64))
    );

    // The short GPU release fires first and keeps the shell warm and dormant.
    let before_deep = CoreTime::from_millis(59_999);
    let effects = machine.poll_deadlines(before_deep);
    assert!(
        has_command(effects, &PlatformCommand::ReleaseGpuSurface),
        "the short idle release fires before the deep timeout"
    );
    assert_eq!(machine.phase(), NotchPhase::WarmDormant);
    assert_eq!(
        machine.deadline(TimerKind::DeepDormant),
        Some(CoreTime::from_millis(60_000))
    );

    let effects = machine.poll_deadlines(CoreTime::from_millis(60_000));
    assert_eq!(machine.phase(), NotchPhase::DeepDormant);
    assert!(
        has_command(effects, &PlatformCommand::ParkGpuSurface),
        "the DeepDormant deadline parks the Metal surface"
    );
    assert!(!machine.has_pending_timers());
    assert_eq!(machine.next_deadline(), None);
}

#[test]
fn hover_delay_opens_at_the_exact_deadline_and_not_early() {
    let mut machine = started_machine(config());
    let entered_at = CoreTime::from_millis(10_000);
    let _ = machine.step(PlatformEvent::PointerEnteredNotch, entered_at);
    assert_eq!(machine.phase(), NotchPhase::WarmDormant);
    assert_eq!(
        machine.deadline(TimerKind::HoverEnter),
        Some(CoreTime::from_millis(10_250))
    );
    assert_eq!(machine.next_deadline(), Some(CoreTime::from_millis(10_250)));

    let early = machine.poll_deadlines(CoreTime::from_millis(10_249));
    assert!(
        !has_command(early, &PlatformCommand::ShowOverlay),
        "the overlay must not open before the hover delay expires"
    );
    assert_eq!(machine.phase(), NotchPhase::WarmDormant);
    assert_eq!(
        machine.deadline(TimerKind::HoverEnter),
        Some(CoreTime::from_millis(10_250))
    );

    let effects = machine.poll_deadlines(CoreTime::from_millis(10_250));
    assert_eq!(machine.phase(), NotchPhase::ExpandedNotch);
    assert!(has_command(effects, &PlatformCommand::ShowOverlay));
    assert!(!machine.has_pending_timers());
    assert_eq!(machine.next_deadline(), None);
}

#[test]
fn leave_grace_collapses_only_after_the_leave_delay() {
    let mut machine = started_machine(config());
    let _ = machine.step(
        PlatformEvent::PointerEnteredNotch,
        CoreTime::from_millis(1_000),
    );
    let _ = machine.poll_deadlines(CoreTime::from_millis(1_250));
    assert_eq!(machine.phase(), NotchPhase::ExpandedNotch);

    let _ = machine.step(
        PlatformEvent::PointerLeftNotch,
        CoreTime::from_millis(2_000),
    );
    assert_eq!(machine.phase(), NotchPhase::ExpandedNotch);
    assert_eq!(
        machine.deadline(TimerKind::HoverLeave),
        Some(CoreTime::from_millis(2_300))
    );

    let early = machine.poll_deadlines(CoreTime::from_millis(2_299));
    assert!(
        !has_command(early, &PlatformCommand::EnterWarmDormant),
        "the notch must hold during the leave grace"
    );
    assert_eq!(machine.phase(), NotchPhase::ExpandedNotch);

    let effects = machine.poll_deadlines(CoreTime::from_millis(2_300));
    assert_eq!(machine.phase(), NotchPhase::WarmDormant);
    assert!(has_command(effects, &PlatformCommand::EnterWarmDormant));
    assert_eq!(machine.deadline(TimerKind::HoverLeave), None);
}

#[test]
fn preview_timeout_collapses_at_its_deadline() {
    let mut machine = started_machine(config());
    let _ = machine.step(
        PlatformEvent::PreviewNotch { duration_ms: 1_000 },
        CoreTime::from_millis(5_000),
    );
    assert_eq!(machine.phase(), NotchPhase::ExpandedNotch);
    assert_eq!(
        machine.deadline(TimerKind::PreviewToggle),
        Some(CoreTime::from_millis(6_000))
    );

    let early = machine.poll_deadlines(CoreTime::from_millis(5_999));
    assert!(
        !has_command(early, &PlatformCommand::EnterWarmDormant),
        "preview must not collapse early"
    );
    assert_eq!(machine.phase(), NotchPhase::ExpandedNotch);

    let effects = machine.poll_deadlines(CoreTime::from_millis(6_000));
    assert_eq!(machine.phase(), NotchPhase::WarmDormant);
    assert!(has_command(effects, &PlatformCommand::EnterWarmDormant));
    assert_eq!(machine.deadline(TimerKind::PreviewToggle), None);
}

#[test]
fn cancelled_and_rearmed_deadlines_make_polling_the_old_instant_inert() {
    let mut machine = started_machine(config());

    // Arm HoverEnter at 1.25s, cancel it at 1.1s, then re-arm a later one at 1.45s.
    let _ = machine.step(
        PlatformEvent::PointerEnteredNotch,
        CoreTime::from_millis(1_000),
    );
    let stale_deadline = machine
        .deadline(TimerKind::HoverEnter)
        .expect("first hover deadline");
    assert_eq!(stale_deadline, CoreTime::from_millis(1_250));

    let _ = machine.step(
        PlatformEvent::PointerLeftNotch,
        CoreTime::from_millis(1_100),
    );
    assert_eq!(machine.deadline(TimerKind::HoverEnter), None);

    let _ = machine.step(
        PlatformEvent::PointerEnteredNotch,
        CoreTime::from_millis(1_200),
    );
    let rearmed_deadline = machine
        .deadline(TimerKind::HoverEnter)
        .expect("re-armed hover deadline");
    assert_eq!(rearmed_deadline, CoreTime::from_millis(1_450));
    assert_ne!(stale_deadline, rearmed_deadline);

    // Polling at the old instant must not fire the new deadline or open the notch.
    let stale_effects = machine.poll_deadlines(stale_deadline);
    assert!(
        !has_command(stale_effects, &PlatformCommand::ShowOverlay),
        "the replaced deadline must not open the notch at its stale instant"
    );
    assert_eq!(machine.phase(), NotchPhase::WarmDormant);
    assert_eq!(
        machine.deadline(TimerKind::HoverEnter),
        Some(rearmed_deadline)
    );

    let effects = machine.poll_deadlines(rearmed_deadline);
    assert_eq!(machine.phase(), NotchPhase::ExpandedNotch);
    assert!(has_command(effects, &PlatformCommand::ShowOverlay));

    // Re-arming PreviewToggle replaces the earlier collapse instant; old instant stays inert.
    let _ = machine.step(
        PlatformEvent::PreviewNotch { duration_ms: 1_000 },
        CoreTime::from_millis(2_000),
    );
    let stale_preview = machine
        .deadline(TimerKind::PreviewToggle)
        .expect("first preview deadline");
    assert_eq!(stale_preview, CoreTime::from_millis(3_000));

    let _ = machine.step(
        PlatformEvent::PreviewNotch { duration_ms: 2_000 },
        CoreTime::from_millis(2_500),
    );
    let live_preview = machine
        .deadline(TimerKind::PreviewToggle)
        .expect("second preview deadline");
    assert_eq!(live_preview, CoreTime::from_millis(4_500));
    assert_ne!(stale_preview, live_preview);

    let stale_effects = machine.poll_deadlines(stale_preview);
    assert!(
        !has_command(stale_effects, &PlatformCommand::EnterWarmDormant),
        "the earlier preview instant must not collapse the re-armed reveal"
    );
    assert_eq!(machine.phase(), NotchPhase::ExpandedNotch);

    let effects = machine.poll_deadlines(live_preview);
    assert_eq!(machine.phase(), NotchPhase::WarmDormant);
    assert!(has_command(effects, &PlatformCommand::EnterWarmDormant));
}

#[test]
fn rearming_the_same_deadline_kind_replaces_its_instant() {
    let mut machine = started_machine(config());
    let seed = CoreTime::from_millis(1_000);
    let _ = machine.step(
        PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(60, false, false, false, None))),
        seed,
    );
    let _ = machine.step(
        PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(60, true, true, false, Some(60)))),
        seed,
    );
    let stale_deadline = machine
        .deadline(TimerKind::BatteryAlertDismiss)
        .expect("plug alert arms its dismiss deadline");
    assert_eq!(stale_deadline, CoreTime::from_millis(4_000));

    // A second triggered alert re-arms the same slot at a later instant without a cancel.
    let _ = machine.poll_deadlines(CoreTime::from_millis(1_500));
    let _ = machine.step(
        PlatformEvent::BatteryUpdated(Some(BatterySnapshot::new(60, false, false, false, None))),
        CoreTime::from_millis(1_500),
    );
    let live_deadline = machine
        .deadline(TimerKind::BatteryAlertDismiss)
        .expect("unplug alert re-arms its dismiss deadline");
    assert_eq!(live_deadline, CoreTime::from_millis(4_500));
    assert_ne!(stale_deadline, live_deadline);

    let stale_effects = machine.poll_deadlines(stale_deadline);
    assert!(
        stale_effects.into_iter().next().is_none(),
        "the replaced dismiss instant must be inert"
    );
    assert_eq!(machine.phase(), NotchPhase::CompactPill);
    assert!(machine.battery().has_active_alert());

    let _ = machine.poll_deadlines(live_deadline);
    assert_eq!(machine.phase(), NotchPhase::WarmDormant);
    assert!(!machine.battery().has_active_alert());
}

#[test]
fn synthetic_hover_debounce_uses_core_time() {
    let mut machine = started_machine(config());
    let _ = machine.step(
        PlatformEvent::PointerWakeArmed {
            pointer_inside: true,
        },
        CoreTime::from_millis(1_000),
    );
    assert_eq!(
        machine.deadline(TimerKind::SyntheticHoverEnter),
        Some(CoreTime::from_millis(
            1_000 + SYNTHETIC_HOVER_DEBOUNCE.as_millis() as u64
        ))
    );
    let _ = machine.poll_deadlines(CoreTime::from_millis(
        1_000 + SYNTHETIC_HOVER_DEBOUNCE.as_millis() as u64,
    ));
    assert!(machine.is_hovered());
    assert_eq!(
        machine.deadline(TimerKind::HoverEnter),
        Some(CoreTime::from_millis(
            1_000 + SYNTHETIC_HOVER_DEBOUNCE.as_millis() as u64 + 250
        ))
    );
}

#[test]
fn manual_clock_is_deterministic_and_can_drive_the_machine() {
    fn read<C: Clock>(clock: &C) -> CoreTime {
        clock.now()
    }

    let clock = ManualClock::new();
    assert_eq!(clock.now(), CoreTime::ZERO);
    let shared = clock.clone();
    assert_eq!(
        clock.advance(Duration::from_millis(150)),
        CoreTime::from_millis(150)
    );
    clock.set(CoreTime::from_secs_f64(2.5));
    assert_eq!(read(&clock), CoreTime::from_millis(2_500));
    assert_eq!(shared.now(), CoreTime::from_millis(2_500));
    assert_eq!(read(&clock).as_secs_f64(), 2.5);

    assert_eq!(
        CoreTime::from_millis(10).saturating_add(Duration::from_millis(5)),
        CoreTime::from_millis(15)
    );
    assert_eq!(
        CoreTime::from_millis(10).checked_sub(Duration::from_millis(4)),
        Some(CoreTime::from_millis(6))
    );
    assert_eq!(
        CoreTime::from_millis(10).checked_sub(Duration::from_millis(11)),
        None
    );
    assert_eq!(CoreTime::from_secs_f64(f64::NAN), CoreTime::ZERO);

    let mut machine = started_machine(config());
    machine.start_dormant(clock.now());
    clock.advance(Duration::from_secs(61));
    let _ = machine.poll_deadlines(clock.now());
    assert_eq!(machine.phase(), NotchPhase::DeepDormant);

    let system = SystemClock::new();
    let before = system.now();
    let after = system.now();
    assert!(after >= before);
}
