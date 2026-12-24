//! VAYNEX: work in the background that leaves the window a core to draw on.

use std::sync::{Condvar, Mutex, OnceLock, PoisonError};

/// How many cores the program may use.
pub fn cores() -> usize {
    static CORES: OnceLock<usize> = OnceLock::new();
    *CORES.get_or_init(|| {
        let all = std::thread::available_parallelism().map_or(1, |n| n.get());
        allowed().map_or(all, |allowed| allowed.min(all))
    })
}

/// The cores Windows lets this process run on (`start /affinity`), which
/// `available_parallelism` does not tell.
#[cfg(windows)]
fn allowed() -> Option<usize> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessAffinityMask(process: isize, ours: *mut usize, system: *mut usize) -> i32;
    }
    let (mut ours, mut system) = (0_usize, 0_usize);
    // SAFETY: the pseudo handle of this process is always valid, and both places outlive the call
    let told = unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut ours, &mut system) };
    // (with several processor groups the masks are 0, or tell of one group only)
    (told != 0 && ours != 0 && ours != system).then(|| ours.count_ones() as usize)
}

#[cfg(not(windows))]
fn allowed() -> Option<usize> {
    None
}

static RUNNING: Mutex<usize> = Mutex::new(0);
static FREE: Condvar = Condvar::new();

/// Runs `work` when it is its turn: a chart asks for two weeks of stored trades at once, and on
/// a PC with few cores reading all days together held up the frames. (Threads of a lower
/// priority are worse: the window then waits for a lock one of them holds.) `work` must not
/// call this again.
pub fn in_turn<T>(work: impl FnOnce() -> T) -> T {
    let at_once = (cores() / 2).clamp(1, 8);
    let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
    while *running >= at_once {
        running = FREE.wait(running).unwrap_or_else(PoisonError::into_inner);
    }
    *running += 1;
    drop(running);
    let _turn = Turn;
    work()
}

struct Turn;

impl Drop for Turn {
    fn drop(&mut self) {
        *RUNNING.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        FREE.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn work_in_turn_all_runs_and_never_too_much_at_once() {
        let (now, most, done) = (
            AtomicUsize::new(0),
            AtomicUsize::new(0),
            AtomicUsize::new(0),
        );
        std::thread::scope(|scope| {
            for n in 0..40 {
                let (now, most, done) = (&now, &most, &done);
                scope.spawn(move || {
                    let _ = std::panic::catch_unwind(|| {
                        in_turn(|| {
                            most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                            std::thread::sleep(std::time::Duration::from_millis(1));
                            now.fetch_sub(1, Ordering::SeqCst);
                            done.fetch_add(1, Ordering::SeqCst);
                            // a turn is given back whatever happens
                            assert!(n % 10 != 0, "work that fails");
                        });
                    });
                });
            }
        });
        assert_eq!(done.into_inner(), 40);
        assert!(most.into_inner() <= (cores() / 2).clamp(1, 8));
    }
}
