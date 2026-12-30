//! The time that a thread has worked.

use std::time::Duration;

/// The time of the processor that this thread has used until now. The difference of two answers in one thread counts.
#[cfg(unix)]
pub fn own() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the address is that of a place for the answer. Every Unix has this clock, and without it the time stays 0.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &raw mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// Other systems count the work of a thread in steps that are longer than a draw. The time on the wall is close enough.
#[cfg(not(unix))]
pub fn own() -> Duration {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_takes_time() {
        let start = own();
        let mut v = 1u64;
        while own() - start < Duration::from_millis(2) {
            v = std::hint::black_box(v.wrapping_mul(3));
        }
        assert!(own() > start);
    }
}
