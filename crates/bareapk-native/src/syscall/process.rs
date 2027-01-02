//! The process, its user, its limits, and questions about the system.

use bareapk_os::abi::*;
use bareapk_os::{Errno, GOES_ON, NANOS, Result, STOPPED};

use super::files::{here, not_here};
use super::{Answer, Args, ok, x86_64};
use crate::thread::Thread;
use crate::user;

const PR_SET_PDEATHSIG: i32 = 1;
const PR_GET_DUMPABLE: i32 = 3;
const PR_SET_DUMPABLE: i32 = 4;
const PR_SET_NAME: i32 = 15;
const PR_GET_NAME: i32 = 16;
const PR_GET_SECCOMP: i32 = 21;
const PR_CAPBSET_READ: i32 = 23;
const PR_SET_TIMERSLACK: i32 = 29;
const PR_GET_TIMERSLACK: i32 = 30;
const PR_SET_MM: i32 = 35;
const PR_SET_NO_NEW_PRIVS: i32 = 38;
const PR_GET_NO_NEW_PRIVS: i32 = 39;
const PR_SET_THP_DISABLE: i32 = 41;
const PR_SVE_SET_VL: i32 = 50;
const PR_SVE_GET_VL: i32 = 51;
const PR_SET_TAGGED_ADDR_CTRL: i32 = 55;
const PR_GET_TAGGED_ADDR_CTRL: i32 = 56;
const PR_PAC_RESET_KEYS: i32 = 54;
const PR_SET_PTRACER: i32 = 0x5961_6d61;

fn prctl(t: &mut Thread, a: Args) -> Result<Answer> {
    let option = a[0] as i32;
    match option {
        PR_SET_NAME => {
            let mut b = [0; 16];
            // The text may end just before a page that is not there.
            let name = user::text(a[1])?;
            let n = name.len().min(15);
            b[..n].copy_from_slice(&name[..n]);
            t.task().set_name(&String::from_utf8_lossy(&b[..n]));
            Ok(0u64.into())
        }
        PR_GET_NAME => {
            let mut b = [0u8; 16];
            let name = t.task().name();
            b[..name.len().min(15)].copy_from_slice(&name.as_bytes()[..name.len().min(15)]);
            ok(user::write(a[1], b))
        }
        PR_SET_VMA => {
            if a[1] != 0 {
                return Err(Errno::EINVAL);
            }
            let name = if a[4] == 0 { vec![] } else { user::text(a[4])? };
            let name = if name.is_empty() {
                String::new()
            } else {
                format!("[anon:{}]", String::from_utf8_lossy(&name))
            };
            t.process().os().memory().set_name(t.host(a[2]) as usize, a[3] as usize, &name);
            Ok(0u64.into())
        }
        PR_GET_DUMPABLE | PR_GET_NO_NEW_PRIVS => Ok(0u64.into()),
        PR_SET_DUMPABLE | PR_SET_PDEATHSIG | PR_SET_TIMERSLACK | PR_SET_NO_NEW_PRIVS | PR_SET_THP_DISABLE => {
            Ok(0u64.into())
        }
        PR_GET_TIMERSLACK => Ok(50_000u64.into()),
        PR_GET_SECCOMP => Ok(2u64.into()),
        PR_CAPBSET_READ => Ok(0u64.into()),
        // Off. An error here would look like "tags are checked" to the allocator of the C library.
        PR_GET_TAGGED_ADDR_CTRL => Ok(0u64.into()),
        // No tags in addresses for system calls and no signed pointers: the C library then does without them.
        PR_SET_TAGGED_ADDR_CTRL | PR_PAC_RESET_KEYS => Err(Errno::EINVAL),
        // The processor of the guest has no vectors without a fixed size.
        PR_SVE_SET_VL | PR_SVE_GET_VL => Err(Errno::EINVAL),
        // Only the administrator may move the parts of a process.
        PR_SET_MM => Err(Errno::EPERM),
        // Only a kernel with the Yama module knows it, and phones have none.
        PR_SET_PTRACER => Err(Errno::EINVAL),
        _ => {
            t.process().note_missing(format!("prctl {option}"));
            Err(Errno::EINVAL)
        }
    }
}

/// The thread registers of x86. `gs` is not in use on Android.
fn arch_prctl(t: &mut Thread, a: Args) -> Result<Answer> {
    const SET_FS: u64 = 0x1002;
    const GET_FS: u64 = 0x1003;
    match a[0] {
        // Addresses of the kernel are refused.
        SET_FS if a[1] >> 47 != 0 => Err(Errno::EPERM),
        SET_FS => {
            t.cpu.tpidr = a[1];
            Ok(0u64.into())
        }
        GET_FS => ok(user::write(a[1], t.cpu.tpidr)),
        other => {
            t.process().note_missing(format!("arch_prctl {other:#x}"));
            Err(Errno::EINVAL)
        }
    }
}

/// A limit that a `long` of the guest can have. All bits set stand for "no limit".
fn limit_for(t: &Thread, v: u64) -> i64 {
    if t.abi().is_wide() { v as i64 } else { u32::try_from(v).map_or(-1, |v| v as i32 as i64) }
}

fn affinity(t: &Thread, a: Args) -> Result<Answer> {
    let cpus = t.os().cpu_count();
    if a[1] < cpus.div_ceil(8) as u64 || !a[1].is_multiple_of(t.abi().word()) {
        return Err(Errno::EINVAL);
    }
    let mut mask = [0u8; 128];
    (0..cpus.min(1024)).for_each(|i| mask[i / 8] |= 1 << (i % 8));
    let n = (a[1] as usize).min(128);
    user::write_bytes(a[2], &mask[..n])?;
    Ok(n.into())
}

fn execute(t: &mut Thread, path: u64, arguments: u64, environment: u64) -> Result<Answer> {
    let path = String::from_utf8_lossy(&user::text(path)?).into_owned();
    execute_path(t, path, arguments, environment)
}

fn execute_path(t: &mut Thread, path: String, arguments: u64, environment: u64) -> Result<Answer> {
    Ok(crate::fork::execute(t, path, arguments, environment)?.map_or(Answer::Done, Answer::Exit))
}

/// `wait4`. What the child has used is not known.
fn wait(t: &Thread, a: Args) -> Result<Answer> {
    let Some((pid, status)) = t.os().wait_child(a[0] as i32, a[2] as i32)? else { return Ok(0u64.into()) };
    if a[1] != 0 {
        user::write(a[1], status)?;
    }
    if a[3] != 0 {
        t.put_longs(a[3], [0i64; 18])?;
    }
    Ok(pid.into())
}

/// `waitid`.
fn wait_with_details(t: &Thread, a: Args) -> Result<Answer> {
    const P_ALL: u64 = 0;
    const P_PID: u64 = 1;
    const CLD_EXITED: i32 = 1;
    const CLD_KILLED: i32 = 2;
    const CLD_STOPPED: i32 = 5;
    const CLD_CONTINUED: i32 = 6;
    let which = match a[0] {
        P_ALL => -1,
        P_PID => a[1] as i32,
        _ => return Err(Errno::EINVAL),
    };
    let ended = t.os().wait_child(which, a[3] as i32)?;
    if a[2] != 0 {
        let mut b = [0i32; 32];
        if let Some((pid, status)) = ended {
            let (code, value) = match status {
                GOES_ON => (CLD_CONTINUED, crate::signal::SIGCONT),
                _ if status & 0xff == STOPPED => (CLD_STOPPED, status >> 8),
                _ if status & 0x7f == 0 => (CLD_EXITED, status >> 8),
                _ => (CLD_KILLED, status & 0x7f),
            };
            (b[0], b[2]) = (crate::signal::SIGCHLD, code);
            // With 64 bits, the part behind the first three numbers begins at the next multiple of 8.
            let at = if t.abi().is_wide() { 4 } else { 3 };
            (b[at], b[at + 1], b[at + 2]) = (pid, t.os().getuid() as i32, value);
        }
        user::write(a[2], b)?;
    }
    Ok(0u64.into())
}

pub fn call(t: &mut Thread, number: u32, a: Args) -> Option<Result<Answer>> {
    let os = t.os().clone();
    let id = os.identity().clone();
    let i = |n: usize| a[n] as i32;
    let own = |pid: i32| pid == 0 || pid == id.pid || os.thread(pid).is_some();
    let mut run = || -> Result<Answer> {
        match number {
            90 => {
                // No capabilities at all.
                let version: u32 = user::read(a[0])?;
                if version != 0x2008_0522 {
                    user::write(a[0], 0x2008_0522u32)?;
                    return if a[1] == 0 { Ok(0u64.into()) } else { Err(Errno::EINVAL) };
                }
                if a[1] == 0 { Ok(0u64.into()) } else { ok(user::write(a[1], [0u32; 6])) }
            }
            91 => Err(Errno::EPERM),
            92 => Ok(0u64.into()),
            95 => wait_with_details(t, a),
            260 => wait(t, a),
            118 | 119 => {
                if own(i(0)) {
                    Ok(0u64.into())
                } else {
                    Err(Errno::ESRCH)
                }
            }
            120 => {
                if own(i(0)) {
                    Ok(0u64.into())
                } else {
                    Err(Errno::ESRCH)
                }
            }
            121 => ok(user::write(a[1], 0i32)),
            122 => {
                if own(i(0)) {
                    Ok(0u64.into())
                } else {
                    Err(Errno::ESRCH)
                }
            }
            123 => affinity(t, a),
            125 => Ok(if matches!(i(0), 1 | 2) { 99u64 } else { 0 }.into()),
            126 => Ok(if matches!(i(0), 1 | 2) { 1u64 } else { 0 }.into()),
            127 => ok(t.put_longs(a[1], [0i64, 4_000_000])),
            140 => {
                if i(0) != 0 {
                    return Ok(0u64.into());
                }
                ok(os.setpriority(i(1), i(2)))
            }
            // The kernel answers 20 minus the value, so that it is never negative.
            141 => ok(os.getpriority(if i(0) == 0 { i(1) } else { 0 }).map(|n| 20 - n)),
            144 | 146 => {
                if a[0] as u32 == id.uid {
                    Ok(0u64.into())
                } else {
                    Err(Errno::EPERM)
                }
            }
            147 | 149 => {
                let same = a[..3].iter().all(|v| *v as u32 == u32::MAX || *v as u32 == id.uid);
                if same { Ok(0u64.into()) } else { Err(Errno::EPERM) }
            }
            148 | 150 => {
                let v = if number == 148 { id.uid } else { id.gid };
                (0..3).try_for_each(|k| user::write(a[k], v))?;
                Ok(0u64.into())
            }
            154 => ok(os.setpgid(i(0), i(1))),
            155 => os.getpgid(i(0)).map(Answer::from),
            156 => os.getsid(i(0)).map(Answer::from),
            157 => os.setsid().map(Answer::from),
            158 => {
                if a[0] != 0 {
                    if (i(0) as usize) < id.groups.len() {
                        return Err(Errno::EINVAL);
                    }
                    for (k, g) in id.groups.iter().enumerate() {
                        user::write(a[1] + 4 * k as u64, *g)?;
                    }
                }
                Ok(id.groups.len().into())
            }
            159 => Err(Errno::EPERM),
            160 => {
                let u = os.uname();
                let mut b = [0u8; 390];
                for (k, s) in
                    [u.sysname, u.nodename, u.release, u.version, u.machine, u.domainname].iter().enumerate()
                {
                    let n = s.len().min(64);
                    b[k * 65..k * 65 + n].copy_from_slice(&s.as_bytes()[..n]);
                }
                ok(user::write(a[0], b))
            }
            163 => {
                let (soft, hard) = os.getrlimit(i(0))?;
                ok(t.put_longs(a[1], [soft, hard].map(|v| limit_for(t, v))))
            }
            164 => {
                let [soft, hard] = t.longs::<2>(a[1])?;
                ok(os.setrlimit(i(0), soft as u64, hard as u64))
            }
            261 => {
                if !own(i(0)) {
                    return Err(Errno::ESRCH);
                }
                let (soft, hard) = os.getrlimit(i(1))?;
                if a[2] != 0 {
                    let [soft, hard]: [u64; 2] = user::read(a[2])?;
                    os.setrlimit(i(1), soft, hard)?;
                }
                if a[3] == 0 { Ok(0u64.into()) } else { ok(user::write(a[3], [soft, hard])) }
            }
            165 => {
                let cpu = os.clock_gettime(if i(0) == 1 { 3 } else { 2 })?;
                let mut v = [0i64; 18];
                (v[0], v[1]) = (cpu / NANOS, cpu % NANOS / 1000);
                v[4] = os.memory_use().peak as i64 / 1024;
                ok(t.put_longs(a[1], v))
            }
            167 => prctl(t, a),
            x86_64::ARCH_PRCTL => arch_prctl(t, a),
            168 => {
                if a[0] != 0 {
                    user::write(a[0], os.current_cpu() as u32)?;
                }
                if a[1] != 0 {
                    user::write(a[1], 0u32)?;
                }
                Ok(0u64.into())
            }
            172 => Ok(id.pid.into()),
            173 => Ok(id.ppid.into()),
            174 | 175 => Ok(id.uid.into()),
            176 | 177 => Ok(id.gid.into()),
            179 => {
                let s = os.sysinfo();
                let mut v = [0u64; 14];
                v[0] = s.uptime as u64;
                (0..3).for_each(|k| v[k + 1] = (s.loads[k] * 65536.0) as u64);
                (v[4], v[5], v[8], v[9]) = (s.total_ram, s.free_ram, s.total_swap, s.free_swap);
                v[10] = s.procs as u64;
                // The unit of the sizes is one byte.
                v[13] = 1;
                ok(user::write(a[0], v))
            }
            // The filter of Android stays, and nobody may add another.
            277 => Err(Errno::EINVAL),
            278 => {
                let b = user::buffer(a[0], a[1])?;
                os.getrandom(b);
                Ok(b.len().into())
            }
            283 => match i(0) {
                // The commands that exist: private expedited barriers and their registration.
                0 => Ok(0x18u64.into()),
                8 | 16 => {
                    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
                    Ok(0u64.into())
                }
                _ => Err(Errno::EINVAL),
            },
            117 => Err(Errno::EPERM),
            221 => execute(t, a[0], a[1], a[2]),
            281 => {
                let path = super::files::path_at(t, i(0), a[1], a[4] as i32)?;
                execute_path(t, path, a[2], a[3])
            }
            51 | 161 | 162 | 170 | 171 | 104..=106 => Err(Errno::EPERM),
            _ => not_here(),
        }
    };
    here(run())
}
