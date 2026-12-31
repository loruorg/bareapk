//! What this process has used so far. These numbers are there before a session exists.

use std::time::Duration;

/// Processor time and page faults of the process since its start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Time of all its threads, in the program and in the system.
    pub cpu: Duration,
    /// How often a page was not there when a thread touched it.
    pub faults: u64,
}

/// Asks the system. It takes about a microsecond.
pub fn usage() -> Usage {
    host::usage()
}

#[cfg(unix)]
mod host {
    use std::time::Duration;

    use super::Usage;

    pub fn usage() -> Usage {
        // SAFETY: all fields are numbers, for which zero is a value.
        let mut all: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: `all` is a valid place for the result.
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut all) } != 0 {
            return Usage::default();
        }
        let time = |t: libc::timeval| {
            Duration::new(t.tv_sec.max(0) as u64, t.tv_usec.clamp(0, 999_999) as u32 * 1000)
        };
        Usage {
            cpu: time(all.ru_utime) + time(all.ru_stime),
            faults: (all.ru_minflt.max(0) + all.ru_majflt.max(0)) as u64,
        }
    }
}

/// A browser counts neither.
#[cfg(target_os = "wasi")]
mod host {
    use std::time::Duration;

    use super::Usage;

    pub fn usage() -> Usage {
        Usage { cpu: Duration::from_nanos(crate::clock::process_time().max(0) as u64), faults: 0 }
    }
}

#[cfg(windows)]
mod host {
    use std::time::Duration;

    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    use super::Usage;

    pub fn usage() -> Usage {
        // SAFETY: all fields are numbers, for which zero is a value.
        let mut memory: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        memory.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // SAFETY: the pseudo handle is always valid, and the structure has the size that it names.
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut memory, memory.cb) };
        Usage {
            cpu: Duration::from_nanos(crate::clock::process_time().max(0) as u64),
            faults: memory.PageFaultCount.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_is_counted() {
        let before = usage();
        let mut pages = vec![0u8; 8 << 20];
        let mut sum = 0u64;
        while usage().cpu < before.cpu + Duration::from_millis(20) {
            pages.iter_mut().step_by(4096).for_each(|p| *p = p.wrapping_add(1));
            sum += pages.iter().step_by(4096).map(|p| u64::from(*p)).sum::<u64>();
        }
        assert!(sum > 0);
        assert!(usage().faults > before.faults);
    }
}
