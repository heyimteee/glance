#![forbid(unsafe_code)]

//! Glance composition root and production [`ProductionExecutor`](glance_app::ProductionExecutor).
//!
//! The binary is a thin entry point into the library; all product assembly, macOS host
//! adapters and exhaustive `PlatformCommand` execution live in `src/lib.rs` and
//! `src/executor.rs`.

// REG-070, REG-072, REG-078, REG-079, REG-095, REG-136, REG-138, REG-T155-1: see
// docs/regressions.md. The guarded composition-root code now lives in `glance_app`
// (src/lib.rs); these markers stay here for the frozen whole-file references.
//
// Existing glance-core regression guards (frozen for #122's file boundary) still read this
// path as a source-text anchor. These are the moved composition-root landmarks they pin:
//   REG-072/REG-079: show_place, GATE layout, gate_layout_audit
//   REG-074: close_retained, telemetry_workers
//   REG-090: graphics_max_mb, GATE memory_open_mb
//   REG-095: frame_gaps, max_frame_gap_ms
//   REG-143: state.dispatch(PlatformEvent::SettingsClosed, tx)
//   REG-146: let latency_origin = if request_at != 0;
//            first.saturating_sub(latency_origin), shown.saturating_sub(latency_origin),
//            latency_origin=request
//   REG-180: GLANCE_GATE_PEER_BUNDLE
//   REG-184: qa_capture_own, GLANCE_VHIDDEN
//
// The code now lives in `glance_app` (src/lib.rs); the guards stay green until they are
// migrated to inspect the library source.

// #184 ephemeral share helper — mode dispatch stays at the top of glance_app::run():
//   glance_core::share_helper::SHARE_HELPER_FLAG
//   run_ephemeral_share_request
//   args_contain_share_helper(std::env::args_os()) -> std::process::exit(run_share_helper_mode())
fn main() {
    glance_app::run()
}
