//! The dev-only Unix-socket endpoint for the typed harness protocol (ADR 0010).
//!
//! Line-delimited JSON in, line-delimited JSON out. The server marshals every read of AppKit
//! state and every act to the main thread; the request thread never touches UI objects. This
//! module is compiled only with the `harness` feature and started only by an explicit
//! `--harness-socket=<path>` argument (ADR 0009).

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use glance_core::harness::{
    Action, Predicate, Request, RequestKind, Response, Snapshot, parse_request,
};

/// The socket path on this process's command line, if any.
pub fn requested_path() -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .find_map(|arg| arg.strip_prefix("--harness-socket=").map(str::to_owned))
        .or_else(|| {
            args.iter()
                .position(|arg| arg == "--harness-socket")
                .and_then(|index| args.get(index + 1))
                .cloned()
        })
        .filter(|path| !path.is_empty())
}

/// Starts the endpoint. `open_settings` runs the product's normal open path on the main thread
/// and reports whether the request was accepted; `simulate_wake` triggers the product's
/// sleep/wake resync path on the overlay thread and verifies zero overdue timers remain (#118).
pub fn spawn(
    path: String,
    open_settings: Arc<dyn Fn() -> bool + Send + Sync + 'static>,
    simulate_wake: Arc<dyn Fn(u64) -> Result<(), String> + Send + Sync + 'static>,
) {
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => eprintln!("glance: harness socket remove failed path={path}: {err}"),
    }
    let listener = match UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("glance: harness socket bind failed path={path}: {err}");
            return;
        }
    };
    if let Ok(metadata) = std::fs::metadata(&path) {
        let mut permissions = metadata.permissions();
        permissions.set_mode(0o600);
        if let Err(err) = std::fs::set_permissions(&path, permissions) {
            eprintln!("glance: harness socket chmod failed path={path}: {err}");
        }
    }
    glance_core::diag::event(glance_core::diag::Level::Info, "harness.socket.ready")
        .private("path", path.clone())
        .field("protocol", glance_core::harness::PROTOCOL_VERSION)
        .emit();
    let spawned = std::thread::Builder::new()
        .name("glance-harness-socket".into())
        .spawn(move || {
            for connection in listener.incoming() {
                match connection {
                    Ok(stream) => {
                        if let Err(err) = serve(stream, &open_settings, &simulate_wake) {
                            eprintln!("glance: harness connection failed: {err}");
                        }
                    }
                    Err(err) => {
                        eprintln!("glance: harness accept failed: {err}");
                        break;
                    }
                }
            }
        });
    if let Err(err) = spawned {
        eprintln!("glance: harness socket thread failed: {err}");
    }
}

fn serve(
    stream: UnixStream,
    open_settings: &Arc<dyn Fn() -> bool + Send + Sync>,
    simulate_wake: &Arc<dyn Fn(u64) -> Result<(), String> + Send + Sync>,
) -> std::io::Result<()> {
    let reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let response = match parse_request(&line) {
            Ok(request) => handle(request, open_settings, simulate_wake),
            Err(error) => Response::error(error),
        };
        let encoded = serde_json::to_string(&response).unwrap_or_else(|error| {
            format!(
                "{{\"version\":{},\"ok\":false,\"error\":\"encode: {error}\"}}",
                glance_core::harness::PROTOCOL_VERSION
            )
        });
        writer.write_all(encoded.as_bytes())?;
        writer.write_all(b"\n")?;
        writer.flush()?;
    }
    Ok(())
}

fn handle(
    request: Request,
    open_settings: &Arc<dyn Fn() -> bool + Send + Sync>,
    simulate_wake: &Arc<dyn Fn(u64) -> Result<(), String> + Send + Sync>,
) -> Response {
    match request.kind {
        RequestKind::Snapshot => match snapshot_on_main() {
            Ok(snapshot) => Response::snapshot(snapshot),
            Err(error) => Response::error(error),
        },
        RequestKind::Act { action } => match apply(action, open_settings, simulate_wake) {
            Ok(()) => match snapshot_on_main() {
                Ok(snapshot) => Response::snapshot(snapshot),
                Err(error) => Response::error(error),
            },
            Err(error) => Response::error(error),
        },
        RequestKind::Wait {
            predicate,
            timeout_ms,
        } => wait(predicate, Duration::from_millis(u64::from(timeout_ms))),
    }
}

fn apply(
    action: Action,
    open_settings: &Arc<dyn Fn() -> bool + Send + Sync>,
    simulate_wake: &Arc<dyn Fn(u64) -> Result<(), String> + Send + Sync>,
) -> Result<(), String> {
    match action {
        Action::Open => {
            open(open_settings)?;
            wait_for(Predicate::Open, Duration::from_secs(10)).map(|_| ())
        }
        Action::Close => {
            on_main(|| glance_macos::settings_window::harness::act(&Action::Close))??;
            wait_for(Predicate::Closed, Duration::from_secs(10)).map(|_| ())
        }
        Action::Reopen => {
            if on_main(glance_macos::settings_window::is_open)? {
                on_main(|| glance_macos::settings_window::harness::act(&Action::Close))??;
                wait_for(Predicate::Closed, Duration::from_secs(10))?;
            }
            open(open_settings)?;
            wait_for(Predicate::Open, Duration::from_secs(10)).map(|_| ())
        }
        action @ (Action::ShowPage { .. } | Action::Resize { .. }) => {
            let predicate = match &action {
                Action::ShowPage { tab } => Predicate::Page { tab: *tab },
                Action::Resize { width, height } => Predicate::Size {
                    width: *width,
                    height: *height,
                    tolerance: 1.0,
                },
                _ => unreachable!(),
            };
            on_main(move || glance_macos::settings_window::harness::act(&action))??;
            wait_for(predicate, Duration::from_secs(10)).map(|_| ())
        }
        Action::SimulateWake { sleep_ms } => simulate_wake(sleep_ms),
    }
}

fn open(open_settings: &Arc<dyn Fn() -> bool + Send + Sync>) -> Result<(), String> {
    // A second open while Settings is up is the product's reopen path; both are accepted.
    if on_main(glance_macos::settings_window::is_open)? {
        return Ok(());
    }
    if open_settings() {
        Ok(())
    } else {
        Err(String::from(
            "the product did not accept the Settings open request",
        ))
    }
}

fn wait(predicate: Predicate, timeout: Duration) -> Response {
    match wait_for(predicate, timeout) {
        Ok(snapshot) => Response::snapshot(snapshot),
        Err(error) => {
            let snapshot = snapshot_on_main().ok();
            let mut response = Response::error(error);
            response.snapshot = snapshot;
            response
        }
    }
}

fn wait_for(predicate: Predicate, timeout: Duration) -> Result<Snapshot, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let snapshot = snapshot_on_main()?;
        if glance_macos::settings_window::harness::predicate_holds(&predicate, &snapshot.settings) {
            return Ok(snapshot);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "wait timed out after {} ms for {predicate:?}",
                timeout.as_millis()
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn snapshot_on_main() -> Result<Snapshot, String> {
    // Attach the process subsystem health report (#119) so a harness snapshot shows a
    // failed tray/edge/display install as typed state, not just a log line.
    on_main(glance_macos::settings_window::harness::snapshot).map(|mut snapshot| {
        snapshot.subsystems = glance_core::health::report().entries().to_vec();
        snapshot
    })
}

fn on_main<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    let (tx, rx) = mpsc::channel();
    glance_macos::settings_window::qa_schedule_main(move || {
        if tx.send(work()).is_err() {
            // The request thread timed out or disconnected; nothing to observe.
        }
    });
    rx.recv_timeout(Duration::from_secs(10))
        .map_err(|_| String::from("main thread did not answer within 10 s"))
}
