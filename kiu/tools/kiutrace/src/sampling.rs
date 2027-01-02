//! Samples where the game's thread spends its CPU time, in the recompiled library and in the port.
//! `scripts/cpu_profile.py` names what it writes. Linux on x86-64 only.
use std::path::Path;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod sampler {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};

    /// at the kernel's 1 ms at best, over four minutes of CPU time
    const MOST: usize = 1 << 18;
    static SAMPLES: [AtomicU64; MOST] = [const { AtomicU64::new(0) }; MOST];
    static TAKEN: AtomicUsize = AtomicUsize::new(0);
    /// how many samples there were when the frame running now began, in the mode that keeps only slow frames
    static KEPT: AtomicUsize = AtomicUsize::new(0);
    static SLOW_ONLY: AtomicBool = AtomicBool::new(false);

    /// Says a frame ended, on the thread that is sampled.
    pub fn frame_done(slow: bool) {
        if SLOW_ONLY.load(Relaxed) {
            if slow {
                KEPT.store(TAKEN.load(Relaxed), Relaxed);
            } else {
                TAKEN.store(KEPT.load(Relaxed), Relaxed);
            }
        }
    }

    extern "C" fn take(_: libc::c_int, _: *mut libc::siginfo_t, context: *mut libc::c_void) {
        // SAFETY: the kernel gives the handler the interrupted thread's context, and an atomic store is all it does
        let at = unsafe { (*context.cast::<libc::ucontext_t>()).uc_mcontext.gregs[libc::REG_RIP as usize] };
        if let Some(sample) = SAMPLES.get(TAKEN.fetch_add(1, Relaxed)) {
            sample.store(at as u64, Relaxed);
        }
    }

    pub struct Sampler(libc::timer_t);

    impl Sampler {
        /// Starts sampling the calling thread's CPU time, which waits don't count toward. `slow_only` drops the samples
        /// of frames that [`frame_done`] says were not slow.
        pub fn start(slow_only: bool) -> Result<Sampler, String> {
            TAKEN.store(0, Relaxed);
            KEPT.store(0, Relaxed);
            SLOW_ONLY.store(slow_only, Relaxed);
            // SAFETY: all-zero is valid for these C structs, the handler lives as long as the program and the timer
            // is this thread's own
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = take as extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void) as usize;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART | libc::SA_ONSTACK;
                if libc::sigaction(libc::SIGPROF, &action, std::ptr::null_mut()) != 0 {
                    return Err(format!("sigaction: {}", std::io::Error::last_os_error()));
                }
                let mut event: libc::sigevent = std::mem::zeroed();
                event.sigev_notify = libc::SIGEV_THREAD_ID;
                event.sigev_signo = libc::SIGPROF;
                event.sigev_notify_thread_id = libc::gettid();
                let mut timer = std::mem::zeroed();
                if libc::timer_create(libc::CLOCK_THREAD_CPUTIME_ID, &mut event, &mut timer) != 0 {
                    return Err(format!("timer_create: {}", std::io::Error::last_os_error()));
                }
                let every = libc::timespec { tv_sec: 0, tv_nsec: 1_000_000 };
                let times = libc::itimerspec { it_interval: every, it_value: every };
                if libc::timer_settime(timer, 0, &times, std::ptr::null_mut()) != 0 {
                    return Err(format!("timer_settime: {}", std::io::Error::last_os_error()));
                }
                Ok(Sampler(timer))
            }
        }

        /// Stops, and gives each file mapped as code with how often each place in it was running.
        pub fn stop(self) -> Vec<(String, u64, u32)> {
            // SAFETY: start made the timer
            unsafe { libc::timer_delete(self.0) };
            let taken = TAKEN.load(Relaxed).min(MOST);
            let mut counts: HashMap<u64, u32> = HashMap::new();
            for sample in &SAMPLES[..taken] {
                *counts.entry(sample.load(Relaxed)).or_default() += 1;
            }
            // start, end, what to add for an offset in the file, the file
            let maps: Vec<(u64, u64, u64, String)> = std::fs::read_to_string("/proc/self/maps")
                .unwrap_or_default()
                .lines()
                .filter_map(|line| {
                    let mut words = line.split_whitespace();
                    let (range, _, offset) = (words.next()?, words.next()?, words.next()?);
                    let (start, end) = range.split_once('-')?;
                    let number = |word| u64::from_str_radix(word, 16).ok();
                    Some((number(start)?, number(end)?, number(offset)?, words.nth(2).unwrap_or("[generated]").to_owned()))
                })
                .collect();
            counts
                .into_iter()
                .map(|(at, count)| match maps.iter().find(|(start, end, ..)| (*start..*end).contains(&at)) {
                    Some((start, _, offset, file)) => (file.clone(), at - start + offset, count),
                    None => ("[unknown]".into(), at, count),
                })
                .collect()
        }
    }
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
mod sampler {
    pub struct Sampler;

    pub fn frame_done(_slow: bool) {}

    impl Sampler {
        pub fn start(_slow_only: bool) -> Result<Sampler, String> {
            Err("sampling only works on Linux on x86-64".into())
        }

        pub fn stop(self) -> Vec<(String, u64, u32)> {
            Vec::new()
        }
    }
}

pub use sampler::{Sampler, frame_done};

/// The CPU time this thread has had, in seconds. Waits don't count, nor what other programs take. 0 where it isn't known.
pub fn thread_seconds() -> f64 {
    #[cfg(target_os = "linux")]
    {
        let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: the kernel writes the time into the struct given
        if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) } == 0 {
            return time.tv_sec as f64 + time.tv_nsec as f64 / 1e9;
        }
    }
    0.0
}

/// Writes the samples as lines of file, offset in it and count.
pub fn write(samples: &[(String, u64, u32)], path: &Path) -> std::io::Result<()> {
    let text: String = samples.iter().map(|(file, offset, count)| format!("{file}\t{offset:x}\t{count}\n")).collect();
    std::fs::write(path, text)
}
