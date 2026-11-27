//! Live macOS proof for the hover-scoped `Cmd+V` shortcut backend (#60).
//!
//! **Gated.** This test registers a real system-wide shortcut with Rune's Carbon backend and
//! posts a synthetic chord, so it only runs with `GLANCE_LIVE_HOTKEY=1`. The default chord is
//! the harmless `ctrl+alt+shift+f19`; the real `cmd+v` requires an explicit second gate
//! (`GLANCE_LIVE_HOTKEY_ALLOW_CMD_V=1`) because it also reaches the frontmost app.
//!
//! It proves the exact backend lifecycle the app uses:
//! 1. register returns a native token and the handler fires on the posted chord;
//! 2. unregister stops delivery immediately;
//! 3. a later re-register fires again.
//!
//! It creates no window, never activates Glance, never touches another app's windows, and
//! restores nothing because it changes no user state. The app's background/gate policy is
//! covered by unit tests; this harness must only run when the Mac is free (not during the
//! quiz hold).
//!
//!   GLANCE_LIVE_HOTKEY=1 cargo test -p glance-app --test hotkey_live -- --nocapture
//!   GLANCE_LIVE_HOTKEY=1 GLANCE_LIVE_HOTKEY_CHORD=cmd+v GLANCE_LIVE_HOTKEY_ALLOW_CMD_V=1 \
//!     cargo test -p glance-app --test hotkey_live -- --nocapture

#![cfg(target_os = "macos")]

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use glance_core::hotkey::{ShelfPasteShortcut, ShelfPasteShortcutChange};
use glance_ui::hotkey::RuneShelfPasteShortcut;
use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID};
use rune::{App, AppSpec, el};

const DEFAULT_CHORD: &str = "ctrl+alt+shift+f19";
const CMD_V: &str = "cmd+v";
const F19_KEYCODE: u16 = 80;
const V_KEYCODE: u16 = 9;

fn chord_event(chord: &str) -> (u16, CGEventFlags) {
    match chord {
        CMD_V => (V_KEYCODE, CGEventFlags::MaskCommand),
        _ => (
            F19_KEYCODE,
            CGEventFlags::MaskControl | CGEventFlags::MaskAlternate | CGEventFlags::MaskShift,
        ),
    }
}

fn post_chord(chord: &str) {
    let (keycode, flags) = chord_event(chord);
    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState);
    let down = CGEvent::new_keyboard_event(source.as_deref(), keycode, true)
        .expect("create key-down CGEvent");
    let up = CGEvent::new_keyboard_event(source.as_deref(), keycode, false)
        .expect("create key-up CGEvent");
    CGEvent::set_flags(Some(&down), flags);
    CGEvent::set_flags(Some(&up), flags);
    CGEvent::post(
        objc2_core_graphics::CGEventTapLocation::HIDEventTap,
        Some(&down),
    );
    CGEvent::post(
        objc2_core_graphics::CGEventTapLocation::HIDEventTap,
        Some(&up),
    );
}

fn main() {
    if std::env::var("GLANCE_LIVE_HOTKEY").as_deref() != Ok("1") {
        println!(
            "SKIP: hotkey_live registers a real system shortcut; set GLANCE_LIVE_HOTKEY=1 after the quiz hold is lifted"
        );
        return;
    }

    let chord =
        std::env::var("GLANCE_LIVE_HOTKEY_CHORD").unwrap_or_else(|_| DEFAULT_CHORD.to_string());
    if chord == CMD_V && std::env::var("GLANCE_LIVE_HOTKEY_ALLOW_CMD_V").as_deref() != Ok("1") {
        println!(
            "SKIP: cmd+v also reaches the frontmost app; set GLANCE_LIVE_HOTKEY_ALLOW_CMD_V=1 when no quiz or real work is using the keyboard"
        );
        return;
    }
    println!("hotkey_live: registering {chord}");

    // A stuck worker must never leave the test binary running on the user's Mac.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(20));
        eprintln!("hotkey_live: timeout");
        std::process::exit(3);
    });

    let app = App::new(AppSpec::new(
        "Glance hotkey live",
        (160.0, 80.0),
        || (),
        |_, _| el(),
    ))
    .args(Vec::<String>::new())
    .windowless();
    let handle = app.handle();
    let (press_tx, press_rx) = mpsc::channel();

    let run = {
        let handle = handle.clone();
        let worker_chord = chord.clone();
        std::thread::spawn(move || {
            let outcome = run_lifecycle(&handle, &worker_chord, &press_tx, &press_rx);
            handle.quit();
            outcome
        })
    };

    app.run();

    match run.join() {
        Ok(Ok(())) => println!("hotkey_live: PASS ({chord})"),
        Ok(Err(error)) => panic!("hotkey_live failed: {error}"),
        Err(_) => panic!("hotkey_live worker panicked"),
    }
}

fn run_lifecycle(
    handle: &rune::AppHandle<()>,
    chord: &str,
    press_tx: &mpsc::Sender<()>,
    press_rx: &mpsc::Receiver<()>,
) -> Result<(), String> {
    // Registration is refused until the host attaches; retry briefly without a real conflict.
    let mut shortcut = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let backend = RuneShelfPasteShortcut::with_accelerator(handle.clone(), chord, {
            let press_tx = press_tx.clone();
            move || {
                let _sent = press_tx.send(());
            }
        });
        let mut candidate = ShelfPasteShortcut::new(backend);
        match candidate.set_enabled(true) {
            ShelfPasteShortcutChange::Registered => {
                shortcut = Some(candidate);
                break;
            }
            ShelfPasteShortcutChange::Failed(error) => {
                // Before the host attaches, Rune reports NotRunning; retry only that.
                if error.to_string().contains("not running") {
                    std::thread::sleep(Duration::from_millis(50));
                } else {
                    return Err(format!("registering {chord} failed: {error}"));
                }
            }
            _ => {
                return Err("unexpected register outcome".into());
            }
        }
    }
    let Some(mut shortcut) = shortcut else {
        return Err("the shortcut backend never accepted the registration".into());
    };

    post_chord(chord);
    match press_rx.recv_timeout(Duration::from_secs(2)) {
        Ok(()) => {}
        Err(RecvTimeoutError::Timeout) => {
            return Err("registered chord did not reach the handler".into());
        }
        Err(RecvTimeoutError::Disconnected) => return Err("press channel disconnected".into()),
    }

    shortcut.set_enabled(false);
    // Let Carbon retire the hotkey before proving the chord is free again.
    std::thread::sleep(Duration::from_millis(250));
    while press_rx.try_recv().is_ok() {}
    post_chord(chord);
    match press_rx.recv_timeout(Duration::from_millis(400)) {
        Err(RecvTimeoutError::Timeout) => {}
        Ok(()) => return Err("unregistered chord still reached the handler".into()),
        Err(RecvTimeoutError::Disconnected) => return Err("press channel disconnected".into()),
    }

    let backend = RuneShelfPasteShortcut::with_accelerator(handle.clone(), chord, {
        let press_tx = press_tx.clone();
        move || {
            let _sent = press_tx.send(());
        }
    });
    let mut shortcut = ShelfPasteShortcut::new(backend);
    if shortcut.set_enabled(true) != ShelfPasteShortcutChange::Registered {
        return Err("re-registering the same chord failed".into());
    }
    post_chord(chord);
    match press_rx.recv_timeout(Duration::from_secs(2)) {
        Ok(()) => {}
        Err(RecvTimeoutError::Timeout) => {
            return Err("re-registered chord did not reach the handler".into());
        }
        Err(RecvTimeoutError::Disconnected) => return Err("press channel disconnected".into()),
    }
    shortcut.set_enabled(false);
    Ok(())
}
