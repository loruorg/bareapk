//! What the guest learns about its computer and its process.

use std::sync::OnceLock;

use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};

/// The answer of `uname`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uname {
    pub sysname: String,
    pub nodename: String,
    pub release: String,
    pub version: String,
    pub machine: String,
    pub domainname: String,
}

/// The answer of `sysinfo`, in bytes.
#[derive(Clone, Copy, Debug, Default)]
pub struct SysInfo {
    pub uptime: i64,
    pub loads: [f64; 3],
    pub total_ram: u64,
    pub free_ram: u64,
    /// With what the host can take back from its caches.
    pub available_ram: u64,
    pub total_swap: u64,
    pub free_swap: u64,
    pub procs: u16,
}

/// The size of a page that guests see.
const PAGE: u64 = 4096;

impl SysInfo {
    /// Puts the phone in the place of the computer.
    fn describe(&mut self, phone: &dyn crate::Hardware) {
        if let Some(total) = phone.total_ram() {
            // A kernel counts in pages, so all ways to ask give the same number.
            let pages = total / PAGE;
            self.total_ram = pages * PAGE;
            // At rest, half of the memory is there for apps. Packed memory can be half as large as the real one.
            self.available_ram = pages / 2 * PAGE;
            (self.total_swap, self.free_swap) = (pages / 2 * PAGE, pages / 8 * 3 * PAGE);
        }
        self.available_ram = phone.available_ram().unwrap_or(self.available_ram).min(self.total_ram);
        // Most of what is available has old files in it.
        self.free_ram = self.available_ram / 8;
    }
}

/// Memory of the host process, in bytes.
#[derive(Clone, Copy, Debug, Default)]
pub struct MemoryUse {
    pub virtual_size: u64,
    pub resident: u64,
    pub peak: u64,
}

impl Os {
    pub fn getpid(&self) -> i32 {
        self.identity.pid
    }

    pub fn getppid(&self) -> i32 {
        self.identity.ppid
    }

    pub fn getuid(&self) -> u32 {
        self.identity.uid
    }

    pub fn gettid(&self) -> i32 {
        self.task().tid()
    }

    /// The nice value of a thread, from -20 to 19. Zero as the ID means the caller.
    pub fn getpriority(&self, tid: i32) -> Result<i32> {
        Ok(self.task_or_self(tid)?.nice.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Lets the threads that make sound run before others of the computer. It is for a session that somebody hears.
    pub fn put_sound_first(&self) {
        self.is_heard.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// For a work that all threads wait for: when somebody hears the app, it runs before others of the computer.
    pub fn hurry(&self) -> Option<crate::priority::Hurry> {
        let is_heard = self.is_heard.load(std::sync::atomic::Ordering::Relaxed);
        is_heard.then(crate::priority::hurry).flatten()
    }

    /// Notes the nice value of a thread. The host hears of it when a thread says of itself that it makes sound, in a session that
    /// somebody hears.
    pub fn setpriority(&self, tid: i32, nice: i32) -> Result<()> {
        self.task_or_self(tid)?.nice.store(nice.clamp(-20, 19), std::sync::atomic::Ordering::Relaxed);
        let is_heard = self.is_heard.load(std::sync::atomic::Ordering::Relaxed);
        if is_heard && (tid == 0 || tid == self.gettid()) {
            crate::priority::make_urgent(nice <= crate::priority::SOUND);
        }
        Ok(())
    }

    fn task_or_self(&self, tid: i32) -> Result<std::sync::Arc<crate::Task>> {
        if tid == 0 { Ok(self.task()) } else { self.tasks.find(tid).ok_or(Errno::ESRCH) }
    }

    pub fn uname(&self) -> Uname {
        self.uname.clone()
    }

    /// The cores that the guest sees.
    pub fn cpu_count(&self) -> usize {
        self.hardware().and_then(|phone| phone.core_count()).unwrap_or_else(Self::host_cpu_count)
    }

    /// The cores of the computer.
    pub fn host_cpu_count() -> usize {
        // Linux answers from several files, and some engines ask for every file of every processor.
        static COUNT: OnceLock<usize> = OnceLock::new();
        *COUNT.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
    }

    /// The processor that runs the caller, for `getcpu`.
    pub fn current_cpu(&self) -> usize {
        host::current_cpu() % self.cpu_count()
    }

    pub fn sysinfo(&self) -> SysInfo {
        let mut s = host::sysinfo();
        s.uptime = self.clock_gettime(CLOCK_BOOTTIME).unwrap_or(0) / crate::clock::NANOS;
        s.procs = self.tasks.list().len().min(u16::MAX as usize) as u16;
        if let Some(phone) = self.hardware() {
            s.describe(phone);
            s.loads = [self.own_load(); 3];
        }
        s.available_ram = s.available_ram.clamp(s.free_ram, s.total_ram);
        s
    }

    /// How many cores all processes of the app have kept busy since the first one began, on average. A phone in a session does nothing
    /// else.
    fn own_load(&self) -> f64 {
        let age = self.began.elapsed().as_secs_f64();
        let busy =
            self.clock_gettime(CLOCK_PROCESS_CPUTIME_ID).unwrap_or(0) as f64 / crate::clock::NANOS as f64;
        busy / age.max(1.0)
    }

    /// The memory of all processes of the app together.
    pub fn memory_use(&self) -> MemoryUse {
        host::memory_use()
    }

    /// Bytes that only this process uses and that the system cannot read again from a file. Slower than
    /// [`memory_use`](Self::memory_use).
    pub fn private_memory(&self) -> u64 {
        host::private_memory()
    }

    /// The text of `/proc/cpuinfo` if nobody has replaced that file.
    pub(crate) fn cpuinfo(&self) -> String {
        let given = self.hardware().and_then(|phone| phone.features()).map(|all| all.join(" "));
        self.arm_cpuinfo("", given.as_deref().unwrap_or("fp asimd aes pmull sha1 sha2 crc32 atomics"))
    }

    /// `(soft, hard)` for one of the `RLIMIT_*` numbers. `u64::MAX` is "unlimited".
    pub fn getrlimit(&self, what: i32) -> Result<(u64, u64)> {
        let limits = self.limits.lock();
        usize::try_from(what).ok().and_then(|i| limits.get(i).copied()).ok_or(Errno::EINVAL)
    }

    pub fn setrlimit(&self, what: i32, soft: u64, hard: u64) -> Result<()> {
        let mut limits = self.limits.lock();
        let slot = usize::try_from(what).ok().and_then(|i| limits.get_mut(i)).ok_or(Errno::EINVAL)?;
        if soft > hard {
            return Err(Errno::EINVAL);
        }
        if hard > slot.1 {
            return Err(Errno::EPERM);
        }
        *slot = (soft, hard);
        Ok(())
    }

    /// Fills `buf` with random bytes of the host.
    pub fn getrandom(&self, buf: &mut [u8]) {
        let _use = crate::mem::Use::of(buf);
        host::random(buf);
    }

    pub fn random_uuid(&self) -> String {
        let mut b = [0u8; 16];
        self.getrandom(&mut b);
        format_uuid(b)
    }

    pub fn boot_id(&self) -> String {
        format_uuid(self.boot_id)
    }
}

pub(crate) fn fill_random(buf: &mut [u8]) {
    host::random(buf);
}

fn format_uuid(mut b: [u8; 16]) -> String {
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

pub(crate) fn default_limits() -> [(u64, u64); 16] {
    const MAX: u64 = u64::MAX;
    let mut l = [(MAX, MAX); 16];
    l[RLIMIT_STACK as usize] = (8 << 20, MAX);
    l[RLIMIT_CORE as usize] = (0, MAX);
    l[RLIMIT_NPROC as usize] = (22_000, 22_000);
    l[RLIMIT_NOFILE as usize] = (32_768, 32_768);
    l[RLIMIT_MEMLOCK as usize] = (64 << 20, 64 << 20);
    l[RLIMIT_SIGPENDING as usize] = (22_000, 22_000);
    l[RLIMIT_MSGQUEUE as usize] = (819_200, 819_200);
    l[RLIMIT_NICE as usize] = (40, 40);
    l[RLIMIT_RTPRIO as usize] = (0, 0);
    l
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod host {
    use super::{MemoryUse, SysInfo};

    pub fn current_cpu() -> usize {
        // SAFETY: the call has no arguments.
        unsafe { libc::sched_getcpu() }.max(0) as usize
    }

    fn kilobytes(text: &str, name: &str) -> u64 {
        let line = text.lines().find_map(|l| l.strip_prefix(name));
        line.and_then(|l| l.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0) * 1024
    }

    pub fn sysinfo() -> SysInfo {
        let m = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let l = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
        let mut loads = l.split(' ').map(|n| n.parse().unwrap_or(0.0));
        let mut load = || loads.next().unwrap_or(0.0);
        SysInfo {
            loads: [load(), load(), load()],
            total_ram: kilobytes(&m, "MemTotal:"),
            free_ram: kilobytes(&m, "MemFree:"),
            available_ram: kilobytes(&m, "MemAvailable:"),
            total_swap: kilobytes(&m, "SwapTotal:"),
            free_swap: kilobytes(&m, "SwapFree:"),
            ..SysInfo::default()
        }
    }

    pub fn memory_use() -> MemoryUse {
        let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        MemoryUse {
            virtual_size: kilobytes(&s, "VmSize:"),
            resident: kilobytes(&s, "VmRSS:"),
            peak: kilobytes(&s, "VmHWM:"),
        }
    }

    pub fn private_memory() -> u64 {
        let s = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
        kilobytes(&s, "Private_Dirty:") + kilobytes(&s, "Swap:")
    }

    pub fn random(buf: &mut [u8]) {
        for part in buf.chunks_mut(256) {
            // SAFETY: the pointer and the length are those of `part`. Up to 256 bytes always arrive at once.
            let n = unsafe { libc::getrandom(part.as_mut_ptr().cast(), part.len(), 0) };
            assert!(
                n == part.len() as isize,
                "the host gives no random bytes: {}",
                std::io::Error::last_os_error()
            );
        }
    }
}

#[cfg(target_vendor = "apple")]
mod host {
    use super::{MemoryUse, SysInfo};

    pub fn current_cpu() -> usize {
        let mut cpu = 0usize;
        // SAFETY: `cpu` is a valid place for the result.
        unsafe { libc::pthread_cpu_number_np(&mut cpu) };
        cpu
    }

    fn sysctl<T: Default>(name: &std::ffi::CStr) -> T {
        let mut value = T::default();
        let mut len = size_of::<T>();
        // SAFETY: `name` is a C string, and `value` has `len` bytes. All uses have plain data for `T`.
        unsafe {
            libc::sysctlbyname(name.as_ptr(), (&raw mut value).cast(), &mut len, std::ptr::null_mut(), 0)
        };
        value
    }

    /// Total, free and used bytes, as `vm.swapusage` gives them.
    #[repr(C)]
    #[derive(Default)]
    struct SwapUse {
        total: u64,
        free: u64,
        used: u64,
        page: u32,
        encrypted: i32,
    }

    pub fn sysinfo() -> SysInfo {
        let page = sysctl::<u64>(c"hw.pagesize");
        let pages = |name| sysctl::<u32>(name) as u64 * page;
        let free = pages(c"vm.page_free_count");
        let swap: SwapUse = sysctl(c"vm.swapusage");
        let mut loads = [0.0; 3];
        // SAFETY: the array has the three places that the call fills.
        unsafe { libc::getloadavg(loads.as_mut_ptr(), 3) };
        SysInfo {
            loads,
            total_ram: sysctl::<u64>(c"hw.memsize"),
            free_ram: free,
            available_ram: free
                + pages(c"vm.page_pageable_external_count")
                + pages(c"vm.page_purgeable_count"),
            total_swap: swap.total,
            free_swap: swap.free,
            ..SysInfo::default()
        }
    }

    pub fn memory_use() -> MemoryUse {
        // SAFETY: the structure is plain data, for which zeros are valid.
        let mut i: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_taskinfo>() as i32;
        // SAFETY: `i` has `size` bytes.
        unsafe { libc::proc_pidinfo(libc::getpid(), libc::PROC_PIDTASKINFO, 0, (&raw mut i).cast(), size) };
        MemoryUse {
            virtual_size: i.pti_virtual_size,
            resident: i.pti_resident_size,
            peak: i.pti_resident_size,
        }
    }

    pub fn private_memory() -> u64 {
        // SAFETY: the structure is plain data, for which zeros are valid.
        let mut usage: libc::rusage_info_v0 = unsafe { std::mem::zeroed() };
        // SAFETY: `usage` has the form that the number of the version names.
        unsafe { libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V0, (&raw mut usage).cast()) };
        usage.ri_phys_footprint
    }

    pub fn random(buf: &mut [u8]) {
        for part in buf.chunks_mut(256) {
            // SAFETY: the pointer and the length are those of `part`, which has the 256 bytes that are allowed at most.
            let r = unsafe { libc::getentropy(part.as_mut_ptr().cast(), part.len()) };
            assert!(r == 0, "the host gives no random bytes: {}", std::io::Error::last_os_error());
        }
    }
}

/// The memory of a program in a browser only grows, and nobody else has a part of it.
#[cfg(target_os = "wasi")]
mod host {
    use super::{MemoryUse, SysInfo};

    /// The most that the program can have, see `.cargo/config.toml`.
    const MOST: u64 = 1 << 30;

    fn used() -> u64 {
        bareapk_mem::memory_end() as u64
    }

    pub fn current_cpu() -> usize {
        0
    }

    pub fn sysinfo() -> SysInfo {
        let free = MOST.saturating_sub(used());
        SysInfo { total_ram: MOST, free_ram: free, available_ram: free, ..SysInfo::default() }
    }

    pub fn memory_use() -> MemoryUse {
        MemoryUse { virtual_size: used(), resident: used(), peak: used() }
    }

    pub fn private_memory() -> u64 {
        used()
    }

    pub fn random(buf: &mut [u8]) {
        for part in buf.chunks_mut(256) {
            // SAFETY: the pointer and the length are those of `part`, which has the 256 bytes that are allowed at most.
            let r = unsafe { libc::getentropy(part.as_mut_ptr().cast(), part.len()) };
            assert!(r == 0, "the host gives no random bytes: {}", std::io::Error::last_os_error());
        }
    }
}

#[cfg(windows)]
mod host {
    use super::{MemoryUse, SysInfo};
    use windows_sys::Win32::Security::Cryptography::ProcessPrng;
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessorNumber};

    pub fn current_cpu() -> usize {
        // SAFETY: the call has no arguments.
        unsafe { GetCurrentProcessorNumber() as usize }
    }

    pub fn sysinfo() -> SysInfo {
        // SAFETY: the structure is plain data, for which zeros are valid.
        let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: `m` has its size in the first field, as the call wants it.
        unsafe { GlobalMemoryStatusEx(&mut m) };
        SysInfo {
            total_ram: m.ullTotalPhys,
            free_ram: m.ullAvailPhys,
            available_ram: m.ullAvailPhys,
            total_swap: m.ullTotalPageFile.saturating_sub(m.ullTotalPhys),
            free_swap: m.ullAvailPageFile.saturating_sub(m.ullAvailPhys),
            ..SysInfo::default()
        }
    }

    pub fn memory_use() -> MemoryUse {
        // SAFETY: the structure is plain data, for which zeros are valid.
        let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        c.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // SAFETY: the pseudo handle is always valid, and `c` has `cb` bytes.
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
        MemoryUse {
            virtual_size: c.PagefileUsage as u64,
            resident: c.WorkingSetSize as u64,
            peak: c.PeakWorkingSetSize as u64,
        }
    }

    pub fn private_memory() -> u64 {
        memory_use().virtual_size
    }

    pub fn random(buf: &mut [u8]) {
        // SAFETY: the pointer and the length are those of `buf`. The call cannot fail.
        unsafe { ProcessPrng(buf.as_mut_ptr(), buf.len()) };
    }
}
