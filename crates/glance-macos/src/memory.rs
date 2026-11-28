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
    const DISPATCH_TIME_NOW: u64 = 0;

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
        static mut _dispatch_main_q: c_void;
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut c_void) -> i32;
        fn mach_timebase_info(info: *mut MachTimebaseInfo) -> i32;
        fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
        fn dispatch_time(when: u64, delta: i64) -> u64;
        fn dispatch_after_f(
            when: u64,
            queue: *mut c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    extern "C" fn run_deferred_trim(_ctx: *mut c_void) {
        trim_malloc_zones();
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

    /// Schedules a single one-shot `malloc_zone_pressure_relief` on the main GCD queue after
    /// `delay_ms` milliseconds so pages freed asynchronously by Rune's `overlay.hide()` / `park()`
    /// on the subsequent event-loop turn are promptly returned to XNU without spawning threads.
    pub fn schedule_deferred_malloc_trim(delay_ms: u64) {
        let delta_ns = i64::try_from(delay_ms.saturating_mul(1_000_000)).unwrap_or(i64::MAX);
        // SAFETY: `_dispatch_main_q` is libSystem's static main GCD queue, `run_deferred_trim`
        // is an `extern "C"` function that never unwinds or dereferences its null context, and
        // `dispatch_after_f` schedules a single one-shot main-queue callback.
        unsafe {
            let when = dispatch_time(DISPATCH_TIME_NOW, delta_ns);
            dispatch_after_f(
                when,
                std::ptr::addr_of_mut!(_dispatch_main_q),
                std::ptr::null_mut(),
                run_deferred_trim,
            );
        }
    }
}

#[cfg(target_os = "macos")]
pub use imp::{
    current_process_metrics, process_metrics_for_pid, schedule_deferred_malloc_trim,
    trim_malloc_zones,
};

#[cfg(not(target_os = "macos"))]
pub fn current_process_metrics() -> Option<ProcessMetrics> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn process_metrics_for_pid(_pid: u32) -> Option<ProcessMetrics> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn trim_malloc_zones() {}

#[cfg(not(target_os = "macos"))]
pub fn schedule_deferred_malloc_trim(_delay_ms: u64) {}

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
