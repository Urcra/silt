//! Handing memory a process freed back to the system (ADR 0187).
//!
//! glibc keeps what a long process frees in its arenas until `malloc_trim`,
//! so a daemon's resident memory would stay at its highest. musl gives it
//! back on its own; macOS's and Windows' heaps mostly do, and are asked to
//! give back the rest when a lot was freed at once.

#[cfg(all(target_os = "linux", target_env = "gnu"))]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Allocations from this size on are mapped on their own, and unmapped as
/// they're freed. glibc raises its threshold, up to 32 MiB, each time such
/// a block is freed, so a daemon's large temporary buffers (a history read,
/// a search's texts, a diff) would otherwise come from the arenas and stay.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const MAP_FROM: libc::c_int = 1 << 20;

/// How much more the arenas may hold free than they did at their least
/// since the last trim before it's handed back. A trim leaves the chunks
/// it hands back counted as free, so what they held free once trimmed
/// isn't resident.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const FREED_KEPT: usize = 64 << 20;

/// The least the arenas held free since the last trim.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
static LEAST_FREE: AtomicUsize = AtomicUsize::new(0);

/// Set while a trim runs, so ticks don't pile them up.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
static TRIMMING: AtomicBool = AtomicBool::new(false);

/// Whether to trim, the arenas holding `free` now and `least` at their
/// least since the last trim.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn trim_due(free: usize, least: usize) -> bool {
    free.saturating_sub(least) > FREED_KEPT
}

/// Sets the allocator up for a long-running process, before its threads
/// start.
pub fn configure() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[expect(unsafe_code, reason = "glibc's mallopt has no safe wrapper")]
    // SAFETY: mallopt only changes the allocator's settings, under its lock.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, MAP_FROM);
    }
}

/// Hands memory freed since back to the system once more than a little
/// was freed since the last time, on a thread of its own: a trim walks
/// every arena. Cheap enough for each tick when there's nothing to hand
/// back.
pub fn release_freed() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        #[expect(unsafe_code, reason = "glibc's mallinfo2 has no safe wrapper")]
        // SAFETY: mallinfo2 only reads the arenas' counts, under their locks.
        let free = unsafe { libc::mallinfo2() }.fordblks;
        let least = LEAST_FREE.fetch_min(free, Ordering::AcqRel).min(free);
        if !trim_due(free, least) || TRIMMING.swap(true, Ordering::AcqRel) {
            return;
        }
        LEAST_FREE.store(free, Ordering::Release);
        let spawned = std::thread::Builder::new().name("silt-trim".into()).spawn(|| {
            return_freed_memory();
            TRIMMING.store(false, Ordering::Release);
        });
        if spawned.is_err() {
            TRIMMING.store(false, Ordering::Release);
        }
    }
}

/// Calls [`release_freed`] every `every`, on a thread of its own, for a
/// long-running process with no tick to call it from, such as the server.
pub fn release_freed_every(every: std::time::Duration) {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    drop(std::thread::Builder::new().name("silt-release".into()).spawn(move || {
        loop {
            std::thread::sleep(every);
            release_freed();
        }
    }));
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    let _ = every;
}

/// Hands back everything freed so far, now: for once a lot was let go of,
/// as when a family is.
pub fn return_freed_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[expect(unsafe_code, reason = "glibc's malloc_trim has no safe wrapper")]
    // SAFETY: malloc_trim only releases free memory and is thread-safe.
    unsafe {
        libc::malloc_trim(0);
    }
    #[cfg(target_os = "macos")]
    #[expect(unsafe_code, reason = "libmalloc's pressure relief has no safe wrapper")]
    // SAFETY: with no zone, it asks every zone to hand back free pages, and
    // is thread-safe.
    unsafe {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }
        malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
    #[cfg(windows)]
    #[expect(unsafe_code, reason = "Win32's heap calls have no safe wrapper")]
    // SAFETY: the process heap, which Rust allocates from, outlives the
    // process's threads, and compacting it is serialized by the heap.
    unsafe {
        use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact};
        HeapCompact(GetProcessHeap(), 0);
    }
}

#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
mod tests {
    use super::*;

    #[test]
    fn a_trim_is_due_once_enough_was_freed_since_the_least() {
        assert!(!trim_due(0, 0));
        assert!(!trim_due(FREED_KEPT, 0));
        assert!(trim_due(FREED_KEPT + 1, 0));
    }

    #[test]
    fn what_a_trim_left_counted_as_free_isnt_freed_again() {
        let trimmed = 2 * FREED_KEPT;
        assert!(!trim_due(trimmed, trimmed));
        assert!(!trim_due(trimmed + FREED_KEPT / 2, trimmed));
        assert!(trim_due(trimmed + FREED_KEPT + 1, trimmed));
    }
}
