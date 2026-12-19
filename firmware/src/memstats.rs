//! RAM counters for `GET /api/status` and the console: the high-water mark
//! of the main stack and the peak use of the heap.
//!
//! The main stack (`_stack_end` .. `_stack_start` of esp-hal's linker
//! script, the stack of esp-rtos' main task, on which the embassy executor
//! and interrupts taken during it run) is filled with a pattern at boot;
//! the part that no longer holds the pattern has been used. The threads of
//! the WiFi driver have their own stacks on the heap: they count in the
//! heap figures.
//!
//! The heap peak is kept by esp-alloc (feature `internal-heap-stats`).

/// Fill value of unused stack.
const PAINT: u32 = 0x5afe_57ac;
/// Left untouched below the stack pointer while painting.
const MARGIN: usize = 1024;

unsafe extern "C" {
    static _stack_start: u32;
    static _stack_end: u32;
    /// Stack guard word of esp-hal, above `_stack_end`; never painted.
    static __stack_chk_guard: u32;
}

fn bounds() -> (usize, usize, usize) {
    let top = (&raw const _stack_start) as usize;
    let bottom = (&raw const _stack_end) as usize;
    let guard = (&raw const __stack_chk_guard) as usize;
    (bottom, guard, top)
}

fn stack_pointer() -> usize {
    let sp: usize;
    // SAFETY: reads a register
    unsafe { core::arch::asm!("mv {}, sp", out(reg) sp) };
    sp
}

/// Fills the unused main stack with the pattern. Call once, early in `main`.
pub fn paint() {
    let (_, guard, top) = bounds();
    let sp = stack_pointer();
    let from = guard + 4;
    if sp <= from + MARGIN || sp > top {
        // not on the main stack (should not happen): leave it
        return;
    }
    let to = (sp - MARGIN) & !3;
    let mut p = from;
    while p < to {
        // SAFETY: between the guard word and below the stack pointer of the
        // only running code: memory of the main stack that is not in use
        unsafe { (p as *mut u32).write_volatile(PAINT) };
        p += 4;
    }
}

/// Main stack: (size, bytes used at most since boot).
pub fn stack() -> (usize, usize) {
    let (bottom, guard, top) = bounds();
    let mut p = guard + 4;
    while p < top {
        // SAFETY: inside the main stack
        if unsafe { (p as *const u32).read_volatile() } != PAINT {
            break;
        }
        p += 4;
    }
    (top - bottom, top - p)
}

/// Heap: bytes in use at most since boot.
pub fn heap_peak() -> usize {
    esp_alloc::HEAP.stats().max_usage
}
