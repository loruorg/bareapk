//! Copies of memory between processes. A program uses them on itself where it does not know if an address has memory: it gets
//! an error there in place of a signal.

use bareapk_os::{Errno, Result};

use super::io::vectors;
use super::{Answer, Args};
use crate::thread::Thread;
use crate::user;

/// A copy ends at the first page without memory. What came before counts.
const PAGE: u64 = 4096;

pub fn call(t: &mut Thread, number: u32, a: Args) -> Option<Result<Answer>> {
    Some(match number {
        270 => copy(t, a, |own, other, len| user::write_bytes(own, &user::read_bytes(other, len)?)),
        271 => copy(t, a, |own, other, len| user::write_bytes(other, &user::read_bytes(own, len)?)),
        _ => return None,
    })
}

/// Goes through both lists of parts and calls `step` with two addresses and a length that stays in one page of each.
fn copy(t: &Thread, a: Args, step: impl Fn(u64, u64, usize) -> Result<()>) -> Result<Answer> {
    let pid = a[0] as i32;
    if a[5] != 0 {
        return Err(Errno::EINVAL);
    }
    let (own, other) = (vectors(t, a[1], a[2])?, vectors(t, a[3], a[4])?);
    let mut own = own.into_iter().filter(|[_, len]| *len > 0);
    let mut other = other.into_iter().filter(|[_, len]| *len > 0);
    // No app may look into another one.
    if pid != t.os().getpid() && !t.process().threads.lock().contains_key(&pid) {
        return Err(Errno::EPERM);
    }
    let (mut here, mut there, mut done) = (own.next(), other.next(), 0);
    while let (Some([to, room]), Some([from, left])) = (&mut here, &mut there) {
        let n = (*room).min(*left).min(PAGE - *to % PAGE).min(PAGE - *from % PAGE);
        match step(*to, *from, n as usize) {
            Err(e) if done == 0 => return Err(e),
            Err(_) => break,
            Ok(()) => done += n,
        }
        (*to, *room, *from, *left) = (to.wrapping_add(n), *room - n, from.wrapping_add(n), *left - n);
        let (is_full, is_empty) = (*room == 0, *left == 0);
        if is_full {
            here = own.next();
        }
        if is_empty {
            there = other.next();
        }
    }
    Ok(done.into())
}
