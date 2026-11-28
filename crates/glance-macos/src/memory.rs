//! Low-overhead macOS process footprint sampling, `procwatch` telemetry aggregation,
//! and allocator pressure relief.
//!
//! Uses only public Apple system libraries (`libSystem` / `<libproc.h>` / `<malloc/malloc.h>`)
//! and `procwatch` (zero extra daemons or polling threads).

use glance_core::machine::NotchPhase;
use glance_core::telemetry::{
    GAUGE_ARTWORK_RGBA, GAUGE_SHELF_THUMBNAILS, MemoryTelemetry, artwork_rgba_bytes,
    shelf_thumbnail_bytes,
};

/// One `malloc_zone_statistics` reading.
///
/// `size_allocated` is the virtual memory the zone has reserved from the kernel (the
/// `footprint` table's "virtual"), `size_in_use` is the live requested bytes (its "allocated"),
/// and [`Self::frag_pct`] is the free-but-reserved share between them. macOS does not expose a
/// per-zone dirty-page count through this API; the release gate reads that from
/// `/usr/bin/footprint`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MallocZoneSample {
    pub blocks_in_use: u64,
    pub size_in_use: u64,
    pub max_size_in_use: u64,
    pub size_allocated: u64,
}

impl MallocZoneSample {
    /// Reserved-but-unused share of the zone, in percent (`0` when nothing is reserved).
    pub fn frag_pct(self) -> f64 {
        if self.size_allocated == 0 {
            0.0
        } else {
            (1.0 - self.size_in_use as f64 / self.size_allocated as f64) * 100.0
        }
    }
}

/// The default zone (where system `malloc` and Rust's `System` allocator land) and the sum of
/// every registered zone, sampled together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MallocZoneSamples {
    pub default_zone: MallocZoneSample,
    pub all_zones: MallocZoneSample,
}

/// Snapshot of the current process's physical footprint and cumulative CPU time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProcessMetrics {
    /// Physical memory footprint (`ri_phys_footprint`), matching macOS Activity Monitor.
    pub phys_footprint_bytes: u64,
    /// Lifetime maximum physical footprint (`ri_lifetime_max_phys_footprint`).
    pub footprint_peak_bytes: u64,
    /// Current resident set size (`ri_resident_size`).
    pub resident_bytes: u64,
    /// Total user + system CPU time across all threads in seconds.
    pub cpu_seconds: f64,
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;
    use std::mem::MaybeUninit;

    use super::ProcessMetrics;

    const RUSAGE_INFO_V4: i32 = 4;

    /// Exact ABI layout of macOS `struct rusage_info_v4` (`<sys/resource.h>`).
    #[repr(C)]
    struct RusageInfoV4 {
        ri_uuid: [u8; 16],
        ri_user_time: u64,
        ri_system_time: u64,
        ri_pkg_idle_wkups: u64,
        ri_interrupt_wkups: u64,
        ri_pageins: u64,
        ri_wired_size: u64,
        ri_resident_size: u64,
        ri_phys_footprint: u64,
        ri_proc_start_abstime: u64,
        ri_proc_exit_abstime: u64,
        ri_child_user_time: u64,
        ri_child_system_time: u64,
        ri_child_pkg_idle_wkups: u64,
        ri_child_interrupt_wkups: u64,
        ri_child_pageins: u64,
        ri_child_elapsed_abstime: u64,
        ri_diskio_bytesread: u64,
        ri_diskio_byteswritten: u64,
        ri_cpu_time_qos_default: u64,
        ri_cpu_time_qos_maintenance: u64,
        ri_cpu_time_qos_background: u64,
        ri_cpu_time_qos_utility: u64,
        ri_cpu_time_qos_legacy: u64,
        ri_cpu_time_qos_user_initiated: u64,
        ri_cpu_time_qos_user_interactive: u64,
        ri_billed_system_time: u64,
        ri_serviced_system_time: u64,
        ri_logical_writes: u64,
        ri_lifetime_max_phys_footprint: u64,
        ri_instructions: u64,
        ri_cycles: u64,
        ri_billed_energy: u64,
        ri_serviced_energy: u64,
        ri_interval_max_phys_footprint: u64,
        ri_runnable_time: u64,
    }

    #[repr(C)]
    struct MachTimebaseInfo {
        numer: u32,
        denom: u32,
    }

    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut c_void) -> i32;
        fn mach_timebase_info(info: *mut MachTimebaseInfo) -> i32;
        fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
        fn malloc_default_zone() -> *mut c_void;
        fn malloc_zone_statistics(zone: *mut c_void, stats: *mut MallocStatistics);
    }

    /// Exact ABI layout of macOS `malloc_statistics_t` (`<malloc/malloc.h>`).
    #[repr(C)]
    struct MallocStatistics {
        blocks_in_use: u32,
        size_in_use: usize,
        max_size_in_use: usize,
        size_allocated: usize,
    }

    impl From<MallocStatistics> for super::MallocZoneSample {
        fn from(stats: MallocStatistics) -> Self {
            Self {
                blocks_in_use: u64::from(stats.blocks_in_use),
                size_in_use: stats.size_in_use as u64,
                max_size_in_use: stats.max_size_in_use as u64,
                size_allocated: stats.size_allocated as u64,
            }
        }
    }

    fn ticks_to_seconds() -> f64 {
        let mut base = MachTimebaseInfo { numer: 0, denom: 0 };
        // SAFETY: `base` is a valid aligned stack buffer for `mach_timebase_info`.
        unsafe {
            mach_timebase_info(&mut base);
        }
        if base.denom == 0 {
            1e-9
        } else {
            f64::from(base.numer) / f64::from(base.denom) / 1e9
        }
    }

    /// Reads the current process's `ri_phys_footprint`, resident size, and CPU seconds.
    pub fn current_process_metrics() -> Option<ProcessMetrics> {
        process_metrics_for_pid(std::process::id())
    }

    /// Reads another process's `rusage_info_v4` metrics (helper RSS measurement).
    pub fn process_metrics_for_pid(pid: u32) -> Option<ProcessMetrics> {
        let pid = i32::try_from(pid).ok()?;
        let mut info = MaybeUninit::<RusageInfoV4>::zeroed();
        // SAFETY: `info` matches macOS `struct rusage_info_v4` for `RUSAGE_INFO_V4`.
        let rc = unsafe { proc_pid_rusage(pid, RUSAGE_INFO_V4, info.as_mut_ptr().cast()) };
        if rc != 0 {
            return None;
        }
        // SAFETY: `proc_pid_rusage` returned 0, initializing `info`.
        let info = unsafe { info.assume_init() };
        let scale = ticks_to_seconds();
        Some(ProcessMetrics {
            phys_footprint_bytes: info.ri_phys_footprint,
            footprint_peak_bytes: info.ri_lifetime_max_phys_footprint,
            resident_bytes: info.ri_resident_size,
            cpu_seconds: (info.ri_user_time.saturating_add(info.ri_system_time)) as f64 * scale,
        })
    }

    /// Asks macOS `libmalloc` to purge unused free magazine pages across all zones back to XNU.
    ///
    /// Called on Deep Dormant entry after parking the Metal surface and dropping ephemeral caches
    /// so physical footprint drops promptly without waiting for lazy magazine reclamation.
    pub fn trim_malloc_zones() {
        // SAFETY: Passing `NULL` for `zone` and `0` for `goal` is documented in `<malloc/malloc.h>`
        // to perform pressure relief across all registered malloc zones.
        unsafe {
            let _ = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        }
    }

    /// Reads `malloc_zone_statistics` for the default zone and for all zones summed.
    ///
    /// Both calls are read-only introspection; passing `NULL` to `malloc_zone_statistics` is the
    /// documented "sum up all zones" form.
    pub fn malloc_zone_samples() -> super::MallocZoneSamples {
        let mut default_stats = MaybeUninit::<MallocStatistics>::zeroed();
        let mut all_stats = MaybeUninit::<MallocStatistics>::zeroed();
        // SAFETY: `default_stats` and `all_stats` are valid out-pointers for the documented
        // `malloc_statistics_t`, and `malloc_default_zone()` returns a live zone pointer (a
        // `NULL` zone argument is the documented all-zones form).
        unsafe {
            let default_zone = malloc_default_zone();
            malloc_zone_statistics(default_zone, default_stats.as_mut_ptr());
            malloc_zone_statistics(std::ptr::null_mut(), all_stats.as_mut_ptr());
            super::MallocZoneSamples {
                default_zone: default_stats.assume_init().into(),
                all_zones: all_stats.assume_init().into(),
            }
        }
    }

    /// Requests one `malloc_zone_pressure_relief` on a short-lived worker after `delay_ms`,
    /// off the main thread and without an idle timer.
    ///
    /// The first caller spawns a named worker; further requests while it runs are coalesced into
    /// one more pass, so a burst of artwork or track changes costs one thread and at most two
    /// relief calls. Once the queue is drained the thread exits, so nothing wakes when idle.
    /// The delay covers pages freed by Rune's `hide()`/`park()` on the next event-loop turn.
    pub fn request_malloc_trim(delay_ms: u64) {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        static REQUESTS: AtomicU64 = AtomicU64::new(0);
        static WORKER: AtomicBool = AtomicBool::new(false);
        /// Shortest delay any pending request asked for; the worker must not make an early
        /// caller wait for a later, longer one.
        static MIN_DELAY_MS: AtomicU64 = AtomicU64::new(u64::MAX);
        MIN_DELAY_MS.fetch_min(delay_ms, Ordering::AcqRel);
        REQUESTS.fetch_add(1, Ordering::Release);
        if WORKER.swap(true, Ordering::AcqRel) {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("glance-malloc-trim".into())
            .spawn(move || {
                let mut done = 0;
                loop {
                    let target = REQUESTS.load(Ordering::Acquire);
                    if target == done {
                        WORKER.store(false, Ordering::Release);
                        // A request that arrived between the load and the store has no worker:
                        // take it back, or hand it to the caller that just spawned one.
                        if REQUESTS.load(Ordering::Acquire) == done
                            || WORKER.swap(true, Ordering::AcqRel)
                        {
                            return;
                        }
                        continue;
                    }
                    let delay = MIN_DELAY_MS.swap(u64::MAX, Ordering::AcqRel);
                    if delay != u64::MAX && delay > 0 {
                        std::thread::sleep(std::time::Duration::from_millis(delay));
                    }
                    trim_malloc_zones();
                    done = target;
                }
            });
        if spawned.is_err() {
            WORKER.store(false, Ordering::Release);
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::{
    current_process_metrics, malloc_zone_samples, process_metrics_for_pid, request_malloc_trim,
    trim_malloc_zones,
};

#[cfg(not(target_os = "macos"))]
pub fn current_process_metrics() -> Option<ProcessMetrics> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn malloc_zone_samples() -> MallocZoneSamples {
    MallocZoneSamples::default()
}

#[cfg(not(target_os = "macos"))]
pub fn process_metrics_for_pid(_pid: u32) -> Option<ProcessMetrics> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn trim_malloc_zones() {}

#[cfg(not(target_os = "macos"))]
pub fn request_malloc_trim(_delay_ms: u64) {}

/// Captures one live [`MemoryTelemetry`] sample from `procwatch::snapshot()`, computing
/// instantaneous CPU utilization percentage against `prev_cpu_s = Some((prev_cpu_secs, prev_time_secs))`.
///
/// Falls back cleanly on non-macOS hosts where `procwatch::snapshot()` returns `None`.
pub fn sample_procwatch_telemetry(
    prev_cpu_s: Option<(f64, f64)>,
    now_secs: f64,
    phase: NotchPhase,
    sample_seq: u64,
) -> (MemoryTelemetry, (f64, f64)) {
    let artwork_fallback = artwork_rgba_bytes();
    let shelf_fallback = shelf_thumbnail_bytes();

    let Some(snap) = procwatch::snapshot() else {
        let fallback = MemoryTelemetry {
            artwork_bytes: artwork_fallback,
            shelf_thumbnail_bytes: shelf_fallback,
            phase,
            sample_seq,
            ..MemoryTelemetry::default()
        };
        let prev_cpu = prev_cpu_s.map_or(0.0, |(cpu, _)| cpu);
        return (fallback, (prev_cpu, now_secs));
    };

    let cpu_pct = match prev_cpu_s {
        Some((prev_cpu, prev_time)) if now_secs > prev_time => {
            let dt = now_secs - prev_time;
            ((snap.cpu_s - prev_cpu).max(0.0) / dt) * 100.0
        }
        _ => 0.0,
    };

    let artwork_bytes = gauge_bytes(&snap, GAUGE_ARTWORK_RGBA, artwork_fallback);
    let shelf_thumbnail_bytes = gauge_bytes(&snap, GAUGE_SHELF_THUMBNAILS, shelf_fallback);
    let heap_live_bytes = snap.heap.as_ref().map_or(0, |h| h.live.max(0) as u64);
    let unaccounted_bytes = snap.unaccounted();

    let telemetry = MemoryTelemetry {
        footprint_bytes: snap.footprint,
        footprint_peak_bytes: snap.footprint_peak,
        resident_bytes: snap.resident,
        cpu_pct,
        open_fds: snap.fds,
        heap_live_bytes,
        artwork_bytes,
        shelf_thumbnail_bytes,
        gpu_driver_bytes: 0,
        unaccounted_bytes,
        phase,
        sample_seq,
    };

    (telemetry, (snap.cpu_s, now_secs))
}

/// Reads one named `procwatch::Gauge` from `snap`, falling back when the gauge was never set.
fn gauge_bytes(snap: &procwatch::Snapshot, name: &str, fallback: u64) -> u64 {
    snap.gauges
        .iter()
        .find(|&&(gauge, _)| gauge == name)
        .map_or(fallback, |&(_, value)| value.max(0) as u64)
}

#[cfg(test)]
mod tests {
    use super::MallocZoneSample;

    #[test]
    fn frag_pct_is_the_unused_share_of_the_zone_reservation() {
        let sample = MallocZoneSample {
            size_in_use: 17,
            size_allocated: 68,
            ..MallocZoneSample::default()
        };
        assert!((sample.frag_pct() - 75.0).abs() < 0.01);
        assert_eq!(MallocZoneSample::default().frag_pct(), 0.0);
    }
}
