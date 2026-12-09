//! Serial telemetry queue for the Memory pane.
//!
//! The main thread only decides *which* sample is due; the worker runs procwatch/malloc stats
//! and posts an immutable result back to the main queue. The controller applies it only when a
//! visible value changed and drops it if the window is gone.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use glance_core::machine::NotchPhase;
use glance_core::settings::{SettingsLightSampler, SettingsLightUsage, SettingsTelemetrySampler};
use glance_core::telemetry::MemoryTelemetry;
use glance_core::worker::{WorkerConfig, WorkerHandle, WorkerSender};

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
}

/// Bounded grace for telemetry worker teardown (#116): a sample stuck in a
/// procwatch walk detaches after this window instead of blocking Settings close.
const TELEMETRY_WORKER_SHUTDOWN_GRACE: Duration = Duration::from_millis(50);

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

/// Decrements [`LIVE_WORKERS`] when the worker body actually exits (including a
/// detached stuck sample), so the count never claims a live thread is gone.
struct LiveWorkerGuard;

impl Drop for LiveWorkerGuard {
    fn drop(&mut self) {
        LIVE_WORKERS.fetch_sub(1, Ordering::Relaxed);
    }
}

pub struct TelemetryQueue {
    tx: Option<WorkerSender<Request>>,
    handle: Option<WorkerHandle>,
}

impl TelemetryQueue {
    pub fn start(full: SettingsTelemetrySampler, light: SettingsLightSampler) -> Self {
        let spawned = WorkerHandle::spawn_with_mailbox(
            WorkerConfig::new("glance-telemetry")
                .with_shutdown_grace(TELEMETRY_WORKER_SHUTDOWN_GRACE),
            move |rx, _token| {
                let _live_worker = LiveWorkerGuard;
                while let Some(request) = rx.recv() {
                    match request {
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
            },
        )
        .ok();
        let (tx, handle) = match spawned {
            Some((tx, handle)) => {
                LIVE_WORKERS.fetch_add(1, Ordering::Relaxed);
                (Some(tx), Some(handle))
            }
            None => (None, None),
        };
        Self { tx, handle }
    }

    pub fn request(&self, request: Request) -> bool {
        self.tx.as_ref().is_some_and(|tx| tx.send(request))
    }

    pub fn stop(&mut self) {
        // Dropping our sender plus the bounded stop closes the mailbox, waking a
        // blocked receiver; a worker stuck in a sample detaches after the grace.
        self.tx.take();
        if let Some(mut handle) = self.handle.take() {
            // `LIVE_WORKERS` is decremented by the worker body's guard on exit,
            // so a detached (still-running) sample is never reported as gone.
            let _ = handle.stop(TELEMETRY_WORKER_SHUTDOWN_GRACE);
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
    super::schedule_main(|| {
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
