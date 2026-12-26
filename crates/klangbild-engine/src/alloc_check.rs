//! Test-only allocator that counts allocations made inside a guarded section,
//! used to prove the audio callback path does not allocate or free.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    sync::atomic::{AtomicU64, Ordering},
};

/// Allocations and frees in guards that were dropped, across all threads.
pub(crate) static VIOLATIONS: AtomicU64 = AtomicU64::new(0);
/// Guarded sections entered.
pub(crate) static SECTIONS: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static GUARDED: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<u64> = const { Cell::new(0) };
}

struct Counting;

fn count() {
    if GUARDED.try_with(Cell::get).unwrap_or(false) {
        COUNT.set(COUNT.get() + 1);
    }
}

// SAFETY: every call is forwarded unchanged to the system allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller upholds `alloc`'s contract.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count();
        // SAFETY: `ptr` came from `System` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        // SAFETY: the caller upholds `realloc`'s contract.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

pub(crate) struct Guard;

impl Guard {
    pub fn new() -> Self {
        SECTIONS.fetch_add(1, Ordering::SeqCst);
        COUNT.set(0);
        GUARDED.set(true);
        Self
    }

    /// Ends the section and returns its own count instead of recording it.
    pub fn finish(self) -> u64 {
        GUARDED.set(false);
        std::mem::forget(self);
        COUNT.get()
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        GUARDED.set(false);
        VIOLATIONS.fetch_add(COUNT.get(), Ordering::SeqCst);
    }
}
