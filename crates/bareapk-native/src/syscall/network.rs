//! Sockets.

use bareapk_os::abi::*;
use bareapk_os::{Control, Errno, Result, SockAddr};

use super::files::{here, not_here};
use super::io::vectors;
use super::{Answer, Args, ok};
use crate::thread::Thread;
use crate::user;

fn address(at: u64, len: u64) -> Result<SockAddr> {
    if len as i32 > 128 || (len as i32) < 0 {
        return Err(Errno::EINVAL);
    }
    SockAddr::from_bytes(&user::read_bytes(at, len as usize)?)
}

/// Writes an address into the room of the caller, and its real length.
fn put_address(a: &SockAddr, at: u64, len_at: u64) -> Result<()> {
    if at == 0 || len_at == 0 {
        return Ok(());
    }
    let room: u32 = user::read(len_at)?;
    let b = a.to_bytes();
    user::write_bytes(at, &b[..b.len().min(room as usize)])?;
    user::write(len_at, b.len() as u32)
}

/// `struct msghdr`: name, parts, control data.
struct Header {
    name: u64,
    name_len: u32,
    parts: Vec<[u64; 2]>,
    control: u64,
    control_len: u64,
}

fn header(t: &Thread, at: u64) -> Result<Header> {
    let word = t.abi().word();
    let mut w = [0u64; 7];
    for (i, w) in w.iter_mut().enumerate() {
        *w = t.read_address(at + word * i as u64)?;
    }
    Ok(Header {
        name: w[0],
        name_len: w[1] as u32,
        parts: vectors(t, w[2], w[3])?,
        control: w[4],
        control_len: w[5],
    })
}

const SCM_RIGHTS: i32 = 1;
const SCM_CREDENTIALS: i32 = 2;

fn send_message(t: &Thread, fd: i32, at: u64, flags: i32) -> Result<usize> {
    let h = header(t, at)?;
    let mut bytes = vec![];
    for [at, len] in &h.parts {
        bytes.extend_from_slice(user::input(*at, *len)?);
    }
    let to = if h.name == 0 || h.name_len == 0 { None } else { Some(address(h.name, h.name_len as u64)?) };
    let mut control = vec![];
    // The length in front has the size of an address, and records begin at multiples of it.
    let word = t.abi().word() as usize;
    let head = word + 8;
    if h.control != 0 && h.control_len >= head as u64 {
        let b = user::read_bytes(h.control, h.control_len.min(65536) as usize)?;
        let mut rest = &b[..];
        while rest.len() >= head {
            let mut len = [0; 8];
            len[..word].copy_from_slice(&rest[..word]);
            let len = u64::from_le_bytes(len) as usize;
            let int = |at: usize| i32::from_le_bytes(rest[at..at + 4].try_into().unwrap_or([0; 4]));
            if len < head || len > rest.len() {
                return Err(Errno::EINVAL);
            }
            match (int(word), int(word + 4)) {
                (SOL_SOCKET, SCM_RIGHTS) => {
                    control.push(Control::Rights((head..len - 3).step_by(4).map(int).collect()))
                }
                (SOL_SOCKET, SCM_CREDENTIALS) if len >= head + 12 => {
                    control.push(Control::Credentials {
                        pid: int(head),
                        uid: int(head + 4) as u32,
                        gid: int(head + 8) as u32,
                    });
                }
                // Choices for the route of a packet. The host makes them.
                (IPPROTO_IP | IPPROTO_IPV6 | IPPROTO_UDP, _) => {}
                _ => return Err(Errno::EINVAL),
            }
            rest = rest.get(len.next_multiple_of(word)..).unwrap_or(&[]);
        }
    }
    t.os().sendmsg(fd, &bytes, flags, to.as_ref(), &control)
}

fn receive_message(t: &Thread, fd: i32, at: u64, flags: i32) -> Result<usize> {
    let h = header(t, at)?;
    let word = t.abi().word() as usize;
    let room: u64 = h.parts.iter().map(|p| p[1]).sum();
    let mut b = vec![0; room.min(1 << 24) as usize];
    let r = t.os().recvmsg(fd, &mut b, flags)?;
    let mut rest = &b[..r.len.min(b.len())];
    for [at, len] in &h.parts {
        let n = rest.len().min(*len as usize);
        user::write_bytes(*at, &rest[..n])?;
        rest = &rest[n..];
    }
    let name = r.from.as_ref().map_or(vec![], SockAddr::to_bytes);
    if h.name != 0 {
        user::write_bytes(h.name, &name[..name.len().min(h.name_len as usize)])?;
        user::write(at + word as u64, name.len() as u32)?;
    }
    let mut control: Vec<u8> = vec![];
    let mut out_flags = r.flags;
    for c in &r.control {
        let (kind, data): (i32, Vec<u8>) = match c {
            Control::Rights(fds) => (SCM_RIGHTS, fds.iter().flat_map(|f| f.to_le_bytes()).collect()),
            Control::Credentials { pid, uid, gid } => {
                (SCM_CREDENTIALS, [pid.to_le_bytes(), uid.to_le_bytes(), gid.to_le_bytes()].concat())
            }
        };
        let len = word + 8 + data.len();
        if control.len() + len > h.control_len as usize {
            out_flags |= MSG_CTRUNC;
            if let Control::Rights(fds) = c {
                fds.iter().for_each(|f| {
                    let _ = t.os().close(*f);
                });
            }
            continue;
        }
        control.extend(&(len as u64).to_le_bytes()[..word]);
        control.extend(SOL_SOCKET.to_le_bytes());
        control.extend(kind.to_le_bytes());
        control.extend(data);
        control.resize(control.len().next_multiple_of(word), 0);
    }
    control.truncate(h.control_len as usize);
    if h.control != 0 {
        user::write_bytes(h.control, &control)?;
    }
    t.write_address(at + 5 * word as u64, control.len() as u64)?;
    user::write(at + 6 * word as u64, out_flags)?;
    Ok(r.len)
}

pub fn call(t: &mut Thread, number: u32, a: Args) -> Option<Result<Answer>> {
    let os = t.os().clone();
    let (fd, i1, i2, i3) = (a[0] as i32, a[1] as i32, a[2] as i32, a[3] as i32);
    let run = || -> Result<Answer> {
        match number {
            198 => ok(os.socket(fd, i1, i2)).inspect_err(|e| {
                if *e == Errno::EAFNOSUPPORT {
                    t.process().note_missing(format!("socket family {fd}"));
                }
            }),
            199 => {
                let (x, y) = os.socketpair(fd, i1, i2)?;
                ok(user::write(a[3], [x, y]))
            }
            200 => ok(os.bind(fd, &address(a[1], a[2])?)),
            201 => ok(os.listen(fd, i1)),
            202 | 242 => {
                let (new, from) = os.accept(fd, if number == 242 { i3 } else { 0 })?;
                put_address(&from, a[1], a[2])?;
                Ok(new.into())
            }
            203 => ok(os.connect(fd, &address(a[1], a[2])?)),
            204 => ok(put_address(&os.getsockname(fd)?, a[1], a[2])),
            205 => ok(put_address(&os.getpeername(fd)?, a[1], a[2])),
            206 => {
                let to = if a[4] == 0 { None } else { Some(address(a[4], a[5])?) };
                ok(os.sendto(fd, user::input(a[1], a[2])?, i3, to.as_ref()))
            }
            207 => {
                let (n, from) = os.recvfrom(fd, user::buffer(a[1], a[2])?, i3)?;
                if let Some(f) = from {
                    put_address(&f, a[4], a[5])?;
                }
                Ok(n.into())
            }
            208 => {
                let len =
                    i32::try_from(a[4]).ok().filter(|l| (0..=65536).contains(l)).ok_or(Errno::EINVAL)?;
                // Time limits are two `long`.
                if !t.abi().is_wide() && i1 == SOL_SOCKET && matches!(i2, SO_RCVTIMEO | SO_SNDTIMEO) {
                    let v: Vec<u8> = t.longs::<2>(a[3])?.iter().flat_map(|n| n.to_le_bytes()).collect();
                    return ok(os.setsockopt(fd, i1, i2, &v));
                }
                ok(os.setsockopt(fd, i1, i2, &user::read_bytes(a[3], len as usize)?))
            }
            209 => {
                let mut v = os.getsockopt(fd, i1, i2)?;
                if !t.abi().is_wide() && i1 == SOL_SOCKET && matches!(i2, SO_RCVTIMEO | SO_SNDTIMEO) {
                    v = v.chunks(8).flat_map(|n| n.iter().take(4).copied()).collect();
                }
                let room: i32 = user::read(a[4])?;
                let n = v.len().min(usize::try_from(room).map_err(|_| Errno::EINVAL)?);
                user::write_bytes(a[3], &v[..n])?;
                ok(user::write(a[4], n as i32))
            }
            210 => ok(os.shutdown(fd, i1)),
            211 => ok(send_message(t, fd, a[1], i2)),
            212 => ok(receive_message(t, fd, a[1], i2)),
            269 | 243 => {
                // Several messages, each followed by the length that was moved.
                let mut done = 0u64;
                while done < a[2].min(1024) {
                    let word = t.abi().word();
                    let at = a[1] + 8 * word * done;
                    let flags = if done > 0 { i3 | MSG_DONTWAIT } else { i3 };
                    let r = if number == 269 {
                        send_message(t, fd, at, flags)
                    } else {
                        receive_message(t, fd, at, flags)
                    };
                    match r {
                        Ok(n) => user::write(at + 7 * word, n as u32)?,
                        Err(e) if done == 0 => return Err(e),
                        Err(_) => break,
                    }
                    done += 1;
                }
                Ok(done.into())
            }
            _ => not_here(),
        }
    };
    here(run())
}
