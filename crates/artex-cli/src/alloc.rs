//! Global allocator wrapper used to report real heap usage in benchmarks.
//!
//! The wrapper delegates every operation to the system allocator and only
//! keeps two relaxed atomic counters: bytes currently allocated and the peak
//! observed since the last reset. This is the only `unsafe` code in Artex.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

static CURRENT: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static BASE: AtomicUsize = AtomicUsize::new(0);

/// Allocator that counts allocated payload bytes.
pub struct CountingAllocator;

impl CountingAllocator {
    fn record_growth(bytes: usize) {
        let now = CURRENT.fetch_add(bytes, Ordering::Relaxed) + bytes;
        PEAK.fetch_max(now, Ordering::Relaxed);
    }

    fn record_shrink(bytes: usize) {
        CURRENT.fetch_sub(bytes, Ordering::Relaxed);
    }
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            Self::record_growth(layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            Self::record_growth(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        Self::record_shrink(layout.size());
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            if new_size >= layout.size() {
                Self::record_growth(new_size - layout.size());
            } else {
                Self::record_shrink(layout.size() - new_size);
            }
        }
        new_ptr
    }
}

/// Reset the peak counter to the current allocation level.
pub fn reset_peak() {
    let current = CURRENT.load(Ordering::Relaxed);
    BASE.store(current, Ordering::Relaxed);
    PEAK.store(current, Ordering::Relaxed);
}

/// Bytes currently allocated as tracked by the wrapper (used by unit tests).
#[cfg(test)]
pub fn current_bytes() -> usize {
    CURRENT.load(Ordering::Relaxed)
}

/// Peak bytes allocated above the level recorded by [`reset_peak`].
pub fn peak_delta_bytes() -> usize {
    PEAK.load(Ordering::Relaxed)
        .saturating_sub(BASE.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_observes_allocations_and_resets() {
        reset_peak();
        let before = current_bytes();
        // Note: peak deltas are only asserted in a dedicated process (the
        // `benchmark --json` integration test), because other unit tests in
        // this binary allocate and free concurrently on separate threads.
        let size = 1024 * 1024;
        let buffer: Vec<u8> = vec![7u8; size];
        assert!(current_bytes() >= before + size);
        drop(buffer);
        assert!(current_bytes() < before + size);
        let _ = peak_delta_bytes();
    }
}
