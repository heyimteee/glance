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

use glance_core::focus::FocusSnapshot;
use glance_core::hotkey::{ShelfPasteShortcut, ShelfPasteShortcutChange};
use glance_macos::focus::capture_focus_snapshot;
use glance_ui::hotkey::RuneShelfPasteShortcut;
use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID};
use rune::{App, AppSpec, el};

const DEFAULT_CHORD: &str = "ctrl+alt+shift+f19";
const CMD_V: &str = "cmd+v";
const F19_KEYCODE: u16 = 80;
const V_KEYCODE: u16 = 9;

/// Quits the Rune host on normal return and during an unwinding panic.
struct QuitOnDrop(rune::AppHandle<()>);

impl Drop for QuitOnDrop {
    fn drop(&mut self) {
        self.0.quit();
    }
}

/// Captures focus evidence on the Rune/AppKit main thread from the test worker.
fn capture_focus(handle: &rune::AppHandle<()>) -> Result<FocusSnapshot, String> {
    let (tx, rx) = mpsc::channel();
    handle.update(move |_state, _tx| {
        let _sent = tx.send(capture_focus_snapshot());
    });
    rx.recv_timeout(Duration::from_secs(2))
        .map_err(|_| "focus snapshot timed out".to_string())
}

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
            let _quit = QuitOnDrop(handle.clone());
            run_lifecycle(&handle, &worker_chord, &press_tx, &press_rx)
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
    // Captured on the Rune/AppKit main thread before the first registration. The queued update
    // also proves the host loop is up, so the retry loop below only starts after it.
    let focus_before = capture_focus(handle)?;
    if focus_before.glance_active {
        return Err("the windowless test app became active before registration".into());
    }
    if focus_before
        .frontmost_app
        .as_ref()
        .is_some_and(|app| app.pid() == std::process::id() as i32)
    {
        return Err("the test app is frontmost; run it from an idle session".into());
    }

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

    // Dropping an active controller must release the native token: this is the teardown and
    // unwinding-panic path the app relies on. Post once more and prove delivery stopped.
    drop(shortcut);
    std::thread::sleep(Duration::from_millis(250));
    while press_rx.try_recv().is_ok() {}
    post_chord(chord);
    match press_rx.recv_timeout(Duration::from_millis(400)) {
        Err(RecvTimeoutError::Timeout) => {}
        Ok(()) => return Err("dropping the controller left the chord registered".into()),
        Err(RecvTimeoutError::Disconnected) => return Err("press channel disconnected".into()),
    }

    let focus_after = capture_focus(handle)?;
    let changed = focus_after.changed_from(&focus_before);
    if changed.frontmost_app || changed.key_window || changed.active {
        return Err(format!(
            "focus changed: frontmost {} -> {}, key_window {:?} -> {:?}, active {} -> {}",
            focus_before.frontmost_label(),
            focus_after.frontmost_label(),
            focus_before.key_window,
            focus_after.key_window,
            focus_before.glance_active,
            focus_after.glance_active
        ));
    }
    if focus_after.glance_active {
        return Err("the windowless test app became active during the hotkey lifecycle".into());
    }
    println!(
        "LIVE_HOTKEY_FOCUS unchanged=true frontmost={} key_window={:?} active={}",
        focus_after.frontmost_label(),
        focus_after.key_window,
        focus_after.glance_active
    );
    Ok(())
}
