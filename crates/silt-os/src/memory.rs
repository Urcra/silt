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
/// a block is freed, so a daemon's largest temporary buffers would come
/// from the arenas and fragment them. Lower, at 1 MiB, mapping each buffer
/// afresh made a search a quarter slower.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const MAP_FROM: libc::c_int = 16 << 20;

/// How much more the process may hold resident than at its least since
/// the last trim before a trim is tried. Resident memory is what's watched,
/// not what the arenas hold free: `mallinfo2` walks every free chunk of
/// every arena under its lock, and once a second on a large daemon's heap
/// that was 3.5% of a core with nothing to do.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const GROWN_BY: usize = 64 << 20;

/// How little resident memory may change between two looks for the
/// process to be taken as done: a trim locks each arena as it walks it,
/// which would hold up a request still at work.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const SETTLED: usize = 4 << 20;

/// The least the process held resident since the last trim.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
static LEAST_RESIDENT: AtomicUsize = AtomicUsize::new(0);

/// What the process held resident at the last look.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
static LAST_RESIDENT: AtomicUsize = AtomicUsize::new(0);

/// Set while a trim runs, so ticks don't pile them up.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
static TRIMMING: AtomicBool = AtomicBool::new(false);

/// Whether to trim, the process holding `resident` now, `last` at the last
/// look and `least` at its least since the last trim. What a trim couldn't
/// hand back, being in use, is the least it's measured from next.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn trim_due(resident: usize, last: usize, least: usize) -> bool {
    resident.saturating_sub(least) > GROWN_BY && resident.abs_diff(last) <= SETTLED
}

/// The process's resident memory, from `/proc/self/statm`.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn resident() -> Option<usize> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: usize = statm.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages * rustix::param::page_size())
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

/// Hands memory freed since back to the system once the process grew by
/// more than a little since the last time and has stopped growing, on a
/// thread of its own: a trim walks every arena. Cheap enough for each tick
/// when there's nothing to hand back: one read of `/proc/self/statm`.
pub fn release_freed() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        let Some(resident) = resident() else {
            return;
        };
        let last = LAST_RESIDENT.swap(resident, Ordering::AcqRel);
        let least = LEAST_RESIDENT.fetch_min(resident, Ordering::AcqRel).min(resident);
        if !trim_due(resident, last, least) || TRIMMING.swap(true, Ordering::AcqRel) {
            return;
        }
        LEAST_RESIDENT.store(resident, Ordering::Release);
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
    fn a_trim_is_due_once_the_process_grew_since_its_least() {
        assert!(!trim_due(0, 0, 0));
        assert!(!trim_due(GROWN_BY, GROWN_BY, 0));
        assert!(trim_due(GROWN_BY + 1, GROWN_BY + 1, 0));
    }

    #[test]
    fn what_a_trim_left_in_use_isnt_trimmed_for_again() {
        let kept = 2 * GROWN_BY;
        assert!(!trim_due(kept, kept, kept));
        assert!(!trim_due(kept + GROWN_BY / 2, kept + GROWN_BY / 2, kept));
        assert!(trim_due(kept + GROWN_BY + 1, kept + GROWN_BY + 1, kept));
    }

    #[test]
    fn no_trim_while_the_process_is_still_growing_or_freeing() {
        let held = 2 * GROWN_BY;
        assert!(!trim_due(held, held - SETTLED - 1, 0));
        assert!(!trim_due(held, held + SETTLED + 1, 0));
        assert!(trim_due(held, held - SETTLED, 0));
    }

    #[test]
    fn resident_memory_is_read() {
        assert!(resident().is_some_and(|bytes| bytes > 0));
    }
}
