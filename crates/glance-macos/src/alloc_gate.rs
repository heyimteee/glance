//! The app's global allocator: `std::alloc::System` behind the `glance-core` allocation
//! gate (#120). This crate hosts the `unsafe` `GlobalAlloc` impl because `glance-core` and
//! `glance-app` both forbid unsafe code; the gate state and accounting live in
//! `glance_core::alloc_gate`.
//!
//! While the gate is OFF (the launch state, and every moment Settings is not showing
//! Memory & Performance) each entry point loads the gate flag once and delegates straight
//! to `System` - zero atomic read-modify-writes, zero `procwatch` accounting. While ON it
//! records successful traffic into the signed session counters; see `alloc_gate` in
//! glance-core for the alloc-off/free-on semantics.

use std::alloc::{GlobalAlloc, Layout, System};

use glance_core::alloc_gate::{AllocGate, global_gate};

/// Global allocator that counts only while its [`AllocGate`] is enabled.
pub struct GatedCountingAlloc {
    gate: &'static AllocGate,
}

impl GatedCountingAlloc {
    /// An allocator recording into `gate`.
    pub const fn new(gate: &'static AllocGate) -> Self {
        Self { gate }
    }

    /// An allocator recording into the process-global gate (`glance_core::alloc_gate`).
    pub const fn system() -> Self {
        Self {
            gate: global_gate(),
        }
    }
}

// SAFETY: every method forwards the caller's `GlobalAlloc` contract and layout to
// `System` unchanged; the gate recording only reads atomics and never touches the heap.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for GatedCountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwards the caller's contract and valid `layout` to `System`.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            self.gate.record_alloc(layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwards the caller's contract and valid `layout` to `System`.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            self.gate.record_alloc_zeroed(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: caller guarantees `ptr` came from this allocator with `layout`; like
        // `procwatch::Counting`, the free is recorded after the real deallocation.
        unsafe { System.dealloc(ptr, layout) };
        self.gate.record_dealloc(layout.size());
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: caller guarantees the `GlobalAlloc::realloc` contract for `System`.
        let next = unsafe { System.realloc(ptr, layout, new_size) };
        if !next.is_null() {
            self.gate.record_realloc(layout.size(), new_size);
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use std::alloc::GlobalAlloc as _;

    use super::GatedCountingAlloc;
    use glance_core::alloc_gate::AllocGate;

    fn layout(size: usize) -> std::alloc::Layout {
        std::alloc::Layout::from_size_align(size, 16).expect("test layout fits")
    }

    #[test]
    fn allocator_counts_nothing_while_off_and_session_traffic_while_on() {
        static GATE: AllocGate = AllocGate::new();
        let alloc = GatedCountingAlloc::new(&GATE);
        let size = layout(64);

        // OFF: a real allocation is served and freed without moving any counter.
        // SAFETY: `size` is a valid layout and the pointer is freed exactly once below.
        let off_ptr = unsafe { alloc.alloc(size) };
        assert!(!off_ptr.is_null());
        // SAFETY: `off_ptr` is live for this layout.
        unsafe { off_ptr.write(7u8) };
        assert_eq!(GATE.snapshot().allocations, 0);
        assert_eq!(GATE.snapshot().live_delta_bytes, 0);

        // ON: allocating now counts, and freeing the OFF allocation drives the signed
        // session delta negative instead of underflowing (REG-T120-1 at the allocator seam).
        GATE.set_enabled(true);
        // SAFETY: as above; the OFF block is freed exactly once, with its own layout.
        unsafe { alloc.dealloc(off_ptr, size) };
        let snap = GATE.snapshot();
        assert_eq!(snap.live_delta_bytes, -64);
        assert_eq!(snap.allocations, 0);

        // SAFETY: valid layout, freed once below.
        let ptr = unsafe { alloc.alloc(size) };
        assert!(!ptr.is_null());
        let snap = GATE.snapshot();
        assert_eq!(snap.live_delta_bytes, 0);
        assert_eq!(snap.allocations, 1);

        // SAFETY: `ptr` is live for `size`.
        unsafe { alloc.dealloc(ptr, size) };
        assert_eq!(GATE.snapshot().live_delta_bytes, -64);
        GATE.set_enabled(false);
    }

    #[test]
    fn alloc_zeroed_and_realloc_record_net_traffic_and_failure_records_nothing() {
        static GATE: AllocGate = AllocGate::new();
        let alloc = GatedCountingAlloc::new(&GATE);
        GATE.set_enabled(true);

        // SAFETY: valid layout, freed once below.
        let ptr = unsafe { alloc.alloc_zeroed(layout(32)) };
        assert!(!ptr.is_null());
        // SAFETY: `ptr` is live and zero-initialised for 32 bytes.
        assert_eq!(unsafe { ptr.read() }, 0);
        assert_eq!(GATE.snapshot().live_delta_bytes, 32);

        // SAFETY: reallocating a live 32-byte block to 96 bytes keeps it valid.
        let grown = unsafe { alloc.realloc(ptr, layout(32), 96) };
        assert!(!grown.is_null());
        assert_eq!(GATE.snapshot().live_delta_bytes, 96);
        assert_eq!(GATE.snapshot().allocations, 2);

        // A failed realloc leaves the old block (and the counters) untouched.
        // SAFETY: same live block; the huge request fails without freeing it.
        let failed = unsafe { alloc.realloc(grown, layout(96), 1 << 62) };
        assert!(failed.is_null());
        assert_eq!(GATE.snapshot().live_delta_bytes, 96);
        assert_eq!(GATE.snapshot().allocations, 2);

        // SAFETY: `grown` is still live for 96 bytes after the failed realloc.
        unsafe { alloc.dealloc(grown, layout(96)) };
        assert_eq!(GATE.snapshot().live_delta_bytes, 0);
        GATE.set_enabled(false);
    }
}
