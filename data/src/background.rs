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

/// Reads `len` bytes of a stored day of trades, at most two such files at once. Fifty at once
/// (every tab loads its weeks) made a hard disk answer in a second or more, and everything
/// else that needed it waited as long, the program's own code included.
pub fn read_stored(file: std::fs::File, len: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    static READING: Turns = Turns::new();
    let _turn = READING.take(2);
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(len).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Reads the whole program file into memory. Windows reads each part of it from the disk only
/// when it first runs: opening a Bookmap while tabs loaded then waited for a busy disk.
#[cfg(windows)]
pub fn read_program_in() {
    #[repr(C)]
    struct Range {
        start: *const u8,
        len: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetModuleHandleW(name: *const u16) -> *const u8;
        fn PrefetchVirtualMemory(process: isize, count: usize, ranges: *const Range, flags: u32)
        -> i32;
    }
    // SAFETY: without a name this is the program's own image, mapped as long as it runs. Its
    // size is read from its PE header; all of the image is readable, and only read here.
    unsafe {
        let start = GetModuleHandleW(std::ptr::null());
        if start.is_null() {
            return;
        }
        let header = start.add(start.add(0x3c).cast::<u32>().read_unaligned() as usize);
        let len = header.add(0x50).cast::<u32>().read_unaligned() as usize;
        let range = Range { start, len };
        // it only asks for the pages; touching them waits until they are there
        PrefetchVirtualMemory(GetCurrentProcess(), 1, &range, 0);
        for page in (0..len).step_by(4096) {
            start.add(page).read_volatile();
        }
    }
}

#[cfg(not(windows))]
pub fn read_program_in() {}

static WORKING: Turns = Turns::new();

/// How many threads are at it, and the wait for one to finish.
struct Turns {
    running: Mutex<usize>,
    free: Condvar,
}

impl Turns {
    const fn new() -> Self {
        Self {
            running: Mutex::new(0),
            free: Condvar::new(),
        }
    }

    fn take(&'static self, at_once: usize) -> Turn {
        let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        while *running >= at_once {
            running = self
                .free
                .wait(running)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *running += 1;
        Turn(self)
    }
}

/// Runs `work` when it is its turn: a chart asks for two weeks of stored trades at once, and on
/// a PC with few cores reading all days together held up the frames. (Threads of a lower
/// priority are worse: the window then waits for a lock one of them holds.) `work` must not
/// call this again.
pub fn in_turn<T>(work: impl FnOnce() -> T) -> T {
    let _turn = WORKING.take((cores() / 2).clamp(1, 8));
    work()
}

struct Turn(&'static Turns);

impl Drop for Turn {
    fn drop(&mut self) {
        *self.0.running.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        self.0.free.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn the_program_file_reads_in_and_a_stored_file_keeps_its_length() {
        read_program_in();
        let path = std::env::temp_dir().join(format!("vaynex-read-{}", std::process::id()));
        std::fs::write(&path, [7_u8; 5000]).unwrap();
        let open = || std::fs::File::open(&path).unwrap();
        assert_eq!(read_stored(open(), 4000).unwrap(), [7_u8; 4000]);
        assert_eq!(read_stored(open(), 9000).unwrap().len(), 5000);
        std::fs::remove_file(path).unwrap();
    }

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
