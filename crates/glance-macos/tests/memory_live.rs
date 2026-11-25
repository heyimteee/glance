//! Live macOS `procwatch` telemetry & Counting allocator integration test.

#[global_allocator]
static ALLOC: procwatch::alloc::Counting = procwatch::alloc::Counting::system();

#[cfg(target_os = "macos")]
fn main() {
    use glance_core::machine::NotchPhase;
    use glance_core::telemetry::{set_artwork_rgba_bytes, set_shelf_thumbnail_bytes};
    use glance_macos::memory::sample_procwatch_telemetry;

    set_artwork_rgba_bytes(65_536);
    set_shelf_thumbnail_bytes(147_456);

    let (sample1, prev) = sample_procwatch_telemetry(None, 1.0, NotchPhase::WarmDormant, 1);
    assert!(
        sample1.footprint_bytes > 0,
        "expected non-zero footprint_bytes, got {}",
        sample1.footprint_bytes
    );
    assert!(
        sample1.footprint_peak_bytes >= sample1.footprint_bytes,
        "peak {} must be >= current footprint {}",
        sample1.footprint_peak_bytes,
        sample1.footprint_bytes
    );
    assert!(sample1.resident_bytes > 0);
    assert!(sample1.open_fds > 0);
    assert!(
        sample1.heap_live_bytes > 0,
        "Counting global allocator must report non-zero heap_live_bytes"
    );
    assert!(
        sample1.unaccounted_bytes.is_some(),
        "Counting global allocator must populate procwatch unaccounted()"
    );
    assert_eq!(sample1.artwork_bytes, 65_536);
    assert_eq!(sample1.shelf_thumbnail_bytes, 147_456);
    assert_eq!(sample1.phase, NotchPhase::WarmDormant);
    assert_eq!(sample1.sample_seq, 1);
    assert_eq!(sample1.cpu_pct, 0.0);

    // Second sample after a short interval computes non-negative CPU % and tracks updated gauges.
    set_artwork_rgba_bytes(0);
    set_shelf_thumbnail_bytes(0);
    std::thread::sleep(std::time::Duration::from_millis(20));

    let (sample2, _next) = sample_procwatch_telemetry(Some(prev), 1.02, NotchPhase::DeepDormant, 2);
    assert!(sample2.cpu_pct >= 0.0 && sample2.cpu_pct.is_finite());
    assert_eq!(sample2.artwork_bytes, 0);
    assert_eq!(sample2.shelf_thumbnail_bytes, 0);
    assert_eq!(sample2.phase, NotchPhase::DeepDormant);
    assert_eq!(sample2.sample_seq, 2);

    eprintln!(
        "memory_live OK: footprint={:.2} MB peak={:.2} MB resident={:.2} MB heap={:.2} MB fds={} unaccounted={:?}",
        sample2.footprint_mb(),
        sample2.peak_mb(),
        sample2.resident_mb(),
        sample2.heap_live_mb(),
        sample2.open_fds,
        sample2.unaccounted_bytes,
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
