//! The processes of a browser: the one that has the pipe, and those that it starts. They write into the profile of the app, so
//! none of them may outlive it.

use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use parking_lot::Mutex;

/// How long killed processes may take. One that waits for a disk ends only after the answer.
const LAST: Duration = Duration::from_secs(2);
/// A browser whose session was killed has lost its pipe and ends by itself. It never takes so long.
const ALONE: Duration = Duration::from_secs(60);
/// How long a new session waits for that.
const TURN: Duration = Duration::from_secs(5);

/// The processes of one browser.
pub(super) struct Process {
    child: Mutex<Child>,
    group: Group,
    /// Says whom to end when the app was killed.
    note: PathBuf,
    still: Mutex<Option<Still>>,
    /// Somebody has asked the browser to close, so it may write its files.
    is_asked: AtomicBool,
    is_gone: AtomicBool,
}

impl Process {
    /// `folder` is that of the browser. The note about it lies beside it.
    pub fn new(child: Child, folder: &Path) -> Self {
        let note = note_of(folder);
        // Without the note, the browser of an app that was killed still ends, but nobody waits for that.
        let _ = std::fs::write(&note, format!("{} {}", child.id(), std::process::id()));
        Self {
            group: Group::of(&child, folder),
            child: Mutex::new(child),
            note,
            still: Mutex::default(),
            is_asked: AtomicBool::new(false),
            is_gone: AtomicBool::new(false),
        }
    }

    pub fn asks(&self) {
        self.is_asked.store(true, Ordering::Release);
        self.go_on();
    }

    /// No process of the browser does anything until [`go_on`](Self::go_on).
    pub fn stand_still(&self) {
        let mut still = self.still.lock();
        if still.is_none() && !self.is_gone.load(Ordering::Acquire) {
            *still = self.group.stop();
        }
    }

    pub fn go_on(&self) {
        self.still.lock().take();
    }

    /// Waits until this time for the end of all processes, and kills those that are left. One that nobody has asked is about to
    /// start and has nothing to write, so it is killed at once.
    pub fn end(&self, until: Instant) {
        // Another program can have the number by now.
        if self.is_gone.load(Ordering::Acquire) {
            return;
        }
        self.go_on();
        // The system keeps the number of the first one until somebody has asked how it ended.
        let is_alive = || is_running(&mut self.child.lock()) || self.group.is_alive();
        let until = if self.is_asked.load(Ordering::Acquire) { until } else { Instant::now() };
        if !ends_by(until, is_alive) {
            self.group.kill();
            // It has ended a moment ago, or it was killed with its group.
            let _ = self.child.lock().kill();
            ends_by(Instant::now() + LAST, is_alive);
        }
        if !self.is_gone.swap(true, Ordering::AcqRel) {
            // The folder can be gone already.
            let _ = std::fs::remove_file(&self.note);
        }
    }
}

/// Ends the browser in this folder if a session was killed and left it behind. `session` is the number of the process of the
/// session, and `since` is when it started: a note from before that is about processes whose numbers belong to others now.
pub fn end_leftover(folder: &Path, session: u32, since: SystemTime) {
    let Some((browser, _)) = read_note(folder, since).filter(|(_, owner)| *owner == session) else { return };
    if let Some(group) = Group::find(browser, folder) {
        group.kill();
        ends_by(Instant::now() + LAST, || group.is_alive());
    }
    // A new session can have started its own browser meanwhile.
    if read_note(folder, since).is_some_and(|(_, owner)| owner == session) {
        let _ = std::fs::remove_file(note_of(folder));
    }
}

/// Waits until the browser of an earlier session has let go of the folder, or until nobody wants it any more. Two of them cannot share it.
pub(super) fn wait_for_leftover(folder: &Path, is_over: impl Fn() -> bool) {
    let recent = SystemTime::now() - ALONE;
    let other = read_note(folder, recent).filter(|(_, owner)| *owner != std::process::id());
    if let Some(group) = other.and_then(|(browser, _)| Group::find(browser, folder)) {
        ends_by(Instant::now() + TURN, || group.is_alive() && !is_over());
    }
}

/// The numbers of the browser and of its session, if the note is not older than this.
fn read_note(folder: &Path, since: SystemTime) -> Option<(u32, u32)> {
    /// Some disks know the time of a file only so well.
    const COARSE: Duration = Duration::from_secs(2);
    let note = note_of(folder);
    let written = std::fs::metadata(&note).ok()?.modified().ok()?;
    let text = std::fs::read_to_string(&note).ok().filter(|_| written + COARSE >= since)?;
    let (browser, session) = text.trim().split_once(' ')?;
    Some((browser.parse().ok()?, session.parse().ok()?))
}

/// Whether the first process still does something.
fn is_running(child: &mut Child) -> bool {
    matches!(child.try_wait(), Ok(None)) && can_write(child)
}

#[cfg(windows)]
fn can_write(child: &Child) -> bool {
    use std::os::windows::io::AsHandle;

    has_handles(child.as_handle())
}

#[cfg(not(windows))]
fn can_write(_: &Child) -> bool {
    true
}

/// Whether a process still has anything open. Windows can need many seconds to end a process that was killed. It has no file any
/// more in that time.
#[cfg(windows)]
fn has_handles(process: std::os::windows::io::BorrowedHandle<'_>) -> bool {
    use std::os::windows::io::AsRawHandle;

    let mut count = 0;
    // SAFETY: the handle is open, and the pointer is that of a number.
    let is_told = unsafe {
        windows_sys::Win32::System::Threading::GetProcessHandleCount(process.as_raw_handle(), &raw mut count)
    };
    is_told != 0 && count > 0
}

fn note_of(folder: &Path) -> PathBuf {
    folder.with_extension("pid")
}

/// Waits until this time. False if there is still something alive.
fn ends_by(until: Instant, is_alive: impl Fn() -> bool) -> bool {
    let mut step = Duration::from_millis(2);
    while is_alive() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        std::thread::sleep(step.min(left));
        step = (step * 2).min(Duration::from_millis(40));
    }
    true
}

/// The processes that have one number together: that of the first of them.
#[cfg(unix)]
struct Group {
    id: i32,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    folder: String,
}

#[cfg(unix)]
impl Group {
    fn of(child: &Child, folder: &Path) -> Self {
        Self::new(child.id(), folder).unwrap_or_else(|| unreachable!("a process has a positive number"))
    }

    fn find(id: u32, folder: &Path) -> Option<Self> {
        Self::new(id, folder)
    }

    #[cfg_attr(not(any(target_os = "linux", target_os = "macos")), expect(unused_variables))]
    fn new(id: u32, folder: &Path) -> Option<Self> {
        // The numbers 0 and 1 stand for more than one group.
        let id = i32::try_from(id).ok().filter(|id| *id > 1)?;
        Some(Self {
            id,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            folder: folder.display().to_string(),
        })
    }

    fn stop(&self) -> Option<Still> {
        self.signal(libc::SIGSTOP).then_some(Still { id: self.id })
    }

    fn signal(&self, signal: i32) -> bool {
        // SAFETY: the call has no conditions. The number is above 1, so it names one group.
        unsafe { libc::kill(-self.id, signal) == 0 }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn is_alive(&self) -> bool {
        self.signal(0)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn kill(&self) {
        self.signal(libc::SIGKILL);
    }

    #[cfg(target_os = "macos")]
    fn is_alive(&self) -> bool {
        self.signal(0) || !self.helpers().is_empty()
    }

    #[cfg(target_os = "macos")]
    fn kill(&self) {
        self.signal(libc::SIGKILL);
        for id in self.helpers() {
            // SAFETY: the call has no conditions.
            unsafe { libc::kill(id, libc::SIGKILL) };
        }
    }

    /// The process that waits for crashes. It leaves the group, lives a moment longer and then makes its folder again.
    #[cfg(target_os = "macos")]
    fn helpers(&self) -> Vec<i32> {
        // SAFETY: without room, the call only tells how many processes there are.
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        // Some can start before the second call.
        let mut ids = vec![0_i32; usize::try_from(count).unwrap_or_default() + 64];
        // SAFETY: the list has as many bytes as the second number says.
        let count = unsafe {
            libc::proc_listallpids(ids.as_mut_ptr().cast(), size_of_val(ids.as_slice()) as libc::c_int)
        };
        ids.truncate(usize::try_from(count).unwrap_or_default());
        ids.retain(|id| *id > 1 && waits_for_crashes(*id, &self.folder));
        ids
    }

    /// Without a first process of the system that looks after orphans, as in a container, dead ones stay in the group.
    #[cfg(target_os = "linux")]
    fn is_alive(&self) -> bool {
        !self.members().is_empty()
    }

    #[cfg(target_os = "linux")]
    fn kill(&self) {
        self.signal(libc::SIGKILL);
        for id in self.members() {
            // SAFETY: the call has no conditions.
            unsafe { libc::kill(id, libc::SIGKILL) };
        }
    }

    /// The living processes of the group, and the one that waits for crashes, which leaves the group.
    #[cfg(target_os = "linux")]
    fn members(&self) -> Vec<i32> {
        let Ok(all) = std::fs::read_dir("/proc") else { return Vec::new() };
        let ids = all.filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<i32>().ok());
        let is_ours = |id: &i32| {
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{id}/stat")) else { return false };
            // The name is in brackets and can have any character.
            let Some((start, rest)) = stat.rsplit_once(')') else { return false };
            let mut rest = rest.split_ascii_whitespace();
            let (state, group) = (rest.next().unwrap_or_default(), rest.nth(1));
            let is_dead = matches!(state, "Z" | "X");
            let waits_for_crashes = || {
                start.contains("(chrome_crashpad")
                    && std::fs::read(format!("/proc/{id}/cmdline"))
                        .is_ok_and(|line| String::from_utf8_lossy(&line).contains(&self.folder))
            };
            !is_dead && (group.and_then(|g| g.parse().ok()) == Some(self.id) || waits_for_crashes())
        };
        ids.filter(is_ours).collect()
    }
}

/// Processes that stand still until this is dropped. When their session is killed, the system wakes and ends them.
#[cfg(unix)]
struct Still {
    id: i32,
}

#[cfg(unix)]
impl Drop for Still {
    fn drop(&mut self) {
        // SAFETY: the call has no conditions. The number is that of a group, and so above 1.
        unsafe { libc::kill(-self.id, libc::SIGCONT) };
    }
}

/// Whether a process is the one that waits for crashes of the browser with this folder.
#[cfg(target_os = "macos")]
fn waits_for_crashes(id: i32, folder: &str) -> bool {
    let mut path = [0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the memory has as many bytes as the last number says.
    let length = unsafe { libc::proc_pidpath(id, path.as_mut_ptr().cast(), path.len() as u32) };
    let length = usize::try_from(length).unwrap_or_default();
    if !path[..length].ends_with(b"/chrome_crashpad_handler") {
        return false;
    }
    // The command line of a process is never longer.
    let mut line = vec![0_u8; 1 << 20];
    let mut size = line.len();
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, id];
    // SAFETY: the name has three parts, and `size` is that of the memory. Nothing is written into the system.
    let error = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            name.len() as u32,
            line.as_mut_ptr().cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    error == 0 && String::from_utf8_lossy(&line[..size.min(line.len())]).contains(folder)
}

/// A job: all processes that a first one starts belong to it. The system ends them when this process ends, however that happens.
#[cfg(windows)]
struct Group {
    /// None if the system refused a job, or for processes of a session that is gone.
    job: Option<std::os::windows::io::OwnedHandle>,
    /// The first process of a session that is gone.
    first: Option<std::os::windows::io::OwnedHandle>,
}

/// Processes that stand still until this is dropped.
#[cfg(windows)]
#[derive(Default)]
struct Still {
    processes: Vec<std::os::windows::io::OwnedHandle>,
}

#[cfg(windows)]
impl Drop for Still {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;

        for process in &self.processes {
            // SAFETY: the handle is open and has the right for this.
            unsafe { NtResumeProcess(process.as_raw_handle()) };
        }
    }
}

#[cfg(windows)]
#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtSuspendProcess(process: windows_sys::Win32::Foundation::HANDLE) -> i32;
    fn NtResumeProcess(process: windows_sys::Win32::Foundation::HANDLE) -> i32;
}

#[cfg(windows)]
impl Group {
    fn of(child: &Child, _: &Path) -> Self {
        Self { job: Self::job_for(child), first: None }
    }

    fn job_for(child: &Child) -> Option<std::os::windows::io::OwnedHandle> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
        };

        // SAFETY: both pointers may be null.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return None;
        }
        // SAFETY: the handle is new, and nobody else has it.
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: both handles are open, and the pointer and the size are those of the structure that this kind has.
        let is_done = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            ) != 0
                && AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) != 0
        };
        is_done.then_some(job)
    }

    /// The system has killed them with their session. They only need a moment.
    fn find(id: u32, _: &Path) -> Option<Self> {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};

        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        };

        // SAFETY: the call has no conditions.
        let first = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, id) };
        if first.is_null() {
            return None;
        }
        // SAFETY: the handle is new, and nobody else has it.
        Some(Self { job: None, first: Some(unsafe { OwnedHandle::from_raw_handle(first) }) })
    }

    /// The numbers of the processes in the job. More than these are never there for one app.
    fn members(job: &std::os::windows::io::OwnedHandle) -> Vec<u32> {
        use std::os::windows::io::AsRawHandle;

        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicProcessIdList, QueryInformationJobObject,
        };

        /// The structure begins with two numbers of 32 bits: how many there are, and how many are in the list.
        const HEAD: usize = 8 / size_of::<usize>();
        let mut list = [0_usize; HEAD + 256];
        // SAFETY: the handle is open, and the memory has the alignment of the structure and the size that is told.
        let is_told = unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectBasicProcessIdList,
                list.as_mut_ptr().cast(),
                size_of_val(&list) as u32,
                std::ptr::null_mut(),
            )
        };
        let ids = list[HEAD..].iter().filter(|id| **id != 0);
        if is_told == 0 { Vec::new() } else { ids.filter_map(|id| u32::try_from(*id).ok()).collect() }
    }

    /// A process can start another one until it stands still itself, so this looks until there is no new one.
    fn stop(&self) -> Option<Still> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME};

        let job = self.job.as_ref()?;
        let (mut known, mut still) = (std::collections::HashSet::new(), Still::default());
        loop {
            let new: Vec<u32> = Self::members(job).into_iter().filter(|id| known.insert(*id)).collect();
            if new.is_empty() {
                return Some(still);
            }
            for id in new {
                // SAFETY: the call has no conditions.
                let process = unsafe { OpenProcess(PROCESS_SUSPEND_RESUME, 0, id) };
                if process.is_null() {
                    // It has ended meanwhile.
                    continue;
                }
                // SAFETY: the handle is new, and nobody else has it.
                let process = unsafe { OwnedHandle::from_raw_handle(process) };
                // SAFETY: the handle is open and has the right for this.
                if unsafe { NtSuspendProcess(process.as_raw_handle()) } >= 0 {
                    still.processes.push(process);
                }
            }
        }
    }

    fn is_alive(&self) -> bool {
        use std::os::windows::io::{AsHandle, AsRawHandle};

        use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
        use windows_sys::Win32::System::JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
            QueryInformationJobObject,
        };
        use windows_sys::Win32::System::Threading::WaitForSingleObject;

        if let Some(first) = &self.first {
            // SAFETY: the handle is open.
            let is_there = unsafe { WaitForSingleObject(first.as_raw_handle(), 0) } == WAIT_TIMEOUT;
            return is_there && has_handles(first.as_handle());
        }
        let Some(job) = &self.job else { return false };
        let mut count = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: the handle is open, and the pointer and the size are those of the structure that this kind has.
        let is_told = unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut count).cast(),
                size_of_val(&count) as u32,
                std::ptr::null_mut(),
            )
        };
        is_told != 0
            && count.ActiveProcesses > 0
            && Self::members(job).into_iter().any(|id| {
                Self::find(id, Path::new(""))
                    .and_then(|own| own.first)
                    .is_some_and(|p| has_handles(p.as_handle()))
            })
    }

    fn kill(&self) {
        use std::os::windows::io::AsRawHandle;

        use windows_sys::Win32::System::JobObjects::TerminateJobObject;

        if let Some(job) = &self.job {
            // SAFETY: the handle is open.
            unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
        }
    }
}

/// No browser starts on other systems.
#[cfg(not(any(unix, windows)))]
struct Group;

#[cfg(not(any(unix, windows)))]
impl Group {
    fn of(_: &Child, _: &Path) -> Self {
        Self
    }

    fn find(_: u32, _: &Path) -> Option<Self> {
        None
    }

    fn is_alive(&self) -> bool {
        false
    }

    fn kill(&self) {}
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    use super::*;

    /// Two processes that ignore a closed pipe, and the group that they have together.
    fn stubborn() -> Child {
        Command::new("sh").args(["-c", "sleep 60 & sleep 60; true"]).process_group(0).spawn().unwrap()
    }

    fn is_there(child: &Child) -> bool {
        Group::new(child.id(), Path::new("/nothing")).unwrap().is_alive()
    }

    #[test]
    fn kills_the_whole_group() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("browser");
        let process = Process::new(stubborn(), &folder);
        assert!(process.group.is_alive() && root.path().join("browser.pid").exists());
        process.end(Instant::now() + Duration::from_millis(50));
        assert!(!process.group.is_alive() && !root.path().join("browser.pid").exists());
        assert!(!matches!(process.child.lock().try_wait(), Ok(None)));
    }

    #[test]
    fn a_group_stands_still_and_goes_on() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("count");
        let script = format!("while true; do echo x >> '{}'; sleep 0.01; done", file.display());
        let child = Command::new("sh").args(["-c", &script]).process_group(0).spawn().unwrap();
        let process = Process::new(child, &root.path().join("browser"));
        let size = || std::fs::metadata(&file).map_or(0, |data| data.len());
        let grows = |size: &dyn Fn() -> u64| {
            let before = size();
            ends_by(Instant::now() + Duration::from_millis(500), || size() == before)
        };
        assert!(grows(&size));
        process.stand_still();
        process.stand_still();
        // The order arrives a moment later.
        std::thread::sleep(Duration::from_millis(100));
        assert!(!grows(&size));
        process.go_on();
        assert!(grows(&size));
        process.stand_still();
        process.end(Instant::now() + Duration::from_secs(1));
        assert!(!process.group.is_alive());
    }

    #[test]
    fn only_a_browser_that_was_asked_gets_time() {
        for is_asked in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let file = root.path().join("written");
            let script = format!("sleep 0.3; echo x > '{}'", file.display());
            let child = Command::new("sh").args(["-c", &script]).process_group(0).spawn().unwrap();
            let process = Process::new(child, &root.path().join("browser"));
            if is_asked {
                process.asks();
            }
            process.end(Instant::now() + Duration::from_secs(20));
            assert_eq!(file.exists(), is_asked);
        }
    }

    #[test]
    fn ends_only_a_leftover_of_this_session() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("browser");
        let start = SystemTime::now();
        let mut child = stubborn();
        std::fs::write(note_of(&folder), format!("{} 77", child.id())).unwrap();
        // The session has not started a browser, and the note is an old one.
        end_leftover(&folder, 77, start + Duration::from_secs(60));
        // Another session has started one.
        end_leftover(&folder, 78, start);
        assert!(is_there(&child) && note_of(&folder).exists());
        let waiter = std::thread::spawn(move || child.wait().map(|_| child).unwrap());
        end_leftover(&folder, 77, start);
        assert!(!is_there(&waiter.join().unwrap()) && !note_of(&folder).exists());
        // Nonsense names nobody.
        for text in ["", "0 77", "1 77", "-5 77", "x 77", "77"] {
            std::fs::write(note_of(&folder), text).unwrap();
            end_leftover(&folder, 77, start);
        }
    }

    #[test]
    fn a_new_session_waits_for_the_old_browser() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("browser");
        // Nobody was there before.
        wait_for_leftover(&folder, || false);
        let mut child = Command::new("sleep").arg("0.4").process_group(0).spawn().unwrap();
        let start = Instant::now();
        std::fs::write(note_of(&folder), format!("{} 1", child.id())).unwrap();
        let waiter = std::thread::spawn(move || child.wait().unwrap());
        // Nobody waits for a folder that nobody wants any more.
        wait_for_leftover(&folder, || true);
        assert!(start.elapsed() < Duration::from_millis(300));
        wait_for_leftover(&folder, || false);
        let waited = start.elapsed();
        waiter.join().unwrap();
        assert!(waited > Duration::from_millis(300) && waited < TURN, "{waited:?}");
    }
}
