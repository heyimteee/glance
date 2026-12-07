//! Serial telemetry queue for the Memory pane.
//!
//! The main thread only decides *which* sample is due; the worker runs procwatch/malloc stats
//! and posts an immutable result back to the main queue. The controller applies it only when a
//! visible value changed and drops it if the window is gone.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};

use glance_core::machine::NotchPhase;
use glance_core::settings::{SettingsLightSampler, SettingsLightUsage, SettingsTelemetrySampler};
use glance_core::telemetry::MemoryTelemetry;

/// Proves from the log that telemetry ran on the worker thread, never on main.
fn log_sample(kind: &'static str) {
    glance_core::diag::event(glance_core::diag::Level::Debug, "settings.telemetry")
        .field("kind", kind)
        .field("thread", thread::current().name().unwrap_or("unnamed"))
        .field("main", false)
        .emit();
}

pub enum Request {
    Full { phase: NotchPhase, seq: u64 },
    Light,
    Stop,
}

pub enum Response {
    Full(MemoryTelemetry),
    Light(SettingsLightUsage),
}

static PENDING: Mutex<Option<Response>> = Mutex::new(None);

/// Live telemetry workers. The gate asserts this is zero after a close (the worker joined).
static LIVE_WORKERS: AtomicU64 = AtomicU64::new(0);

/// Number of telemetry worker threads currently alive.
pub fn live_workers() -> u64 {
    LIVE_WORKERS.load(Ordering::Relaxed)
}

pub struct TelemetryQueue {
    tx: Sender<Request>,
    join: Option<JoinHandle<()>>,
}

impl TelemetryQueue {
    pub fn start(full: SettingsTelemetrySampler, light: SettingsLightSampler) -> Self {
        let (tx, rx) = mpsc::channel::<Request>();
        let join = thread::Builder::new()
            .name("glance-telemetry".into())
            .spawn(move || {
                while let Ok(request) = rx.recv() {
                    match request {
                        Request::Stop => break,
                        Request::Full { phase, seq } => {
                            log_sample("full");
                            let sample = full(phase, seq);
                            post(Response::Full(sample));
                        }
                        Request::Light => {
                            log_sample("light");
                            post(Response::Light(light()));
                        }
                    }
                }
            })
            .ok();
        if join.is_some() {
            LIVE_WORKERS.fetch_add(1, Ordering::Relaxed);
        }
        Self { tx, join }
    }

    pub fn request(&self, request: Request) -> bool {
        self.tx.send(request).is_ok()
    }

    pub fn stop(&mut self) {
        self.tx.send(Request::Stop).ok();
        if let Some(join) = self.join.take() {
            join.join().ok();
            LIVE_WORKERS.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl Drop for TelemetryQueue {
    fn drop(&mut self) {
        self.stop();
    }
}

fn post(response: Response) {
    if let Ok(mut pending) = PENDING.lock() {
        *pending = Some(response);
    }
    super::schedule_main_unsend(|| {
        let Some(response) = PENDING.lock().ok().and_then(|mut pending| pending.take()) else {
            return;
        };
        super::CURRENT_CONTROLLER.with(|slot| {
            if let Some(controller) = slot.borrow().clone() {
                controller.apply_telemetry_response(response);
            }
        });
    });
}
