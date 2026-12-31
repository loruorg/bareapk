//! Vertices in the memory of the app. A page has none, so each draw takes them with it.

use std::collections::HashMap;

use super::context::between;
use super::names;
use super::stream::{LARGE, Stream};
use crate::api::{Args, Gl, Memory, Stop};
use crate::gl;
use crate::limits::VERTEX_ATTRIBS;

/// An attribute whose numbers are in the memory of the app.
#[derive(Clone, Copy)]
struct Client {
    size: u32,
    ty: u32,
    normalized: bool,
    integer: bool,
    /// Bytes from one vertex to the next.
    step: u32,
    /// Bytes of one vertex.
    each: u32,
    address: u64,
    room: usize,
}

#[derive(Clone, Default)]
pub(super) struct Vertices {
    /// The buffer with the indices.
    pub elements: u32,
    enabled: u32,
    clients: [Option<Client>; VERTEX_ATTRIBS],
}

/// The vertex arrays of a context. The one with the name 0 is always there.
#[derive(Default)]
pub(super) struct Arrays {
    all: HashMap<u32, Vertices>,
    now: u32,
}

/// Bytes of a number, or None for a type that no vertex has.
fn type_bytes(ty: u32) -> Option<u32> {
    Some(match ty {
        gl::BYTE | gl::UNSIGNED_BYTE => 1,
        gl::SHORT | gl::UNSIGNED_SHORT | gl::HALF_FLOAT | gl::HALF_FLOAT_OES => 2,
        gl::INT | gl::UNSIGNED_INT | gl::FLOAT | gl::FIXED => 4,
        _ => return None,
    })
}

pub(super) fn index_bytes(ty: u32) -> Option<usize> {
    Some(match ty {
        gl::UNSIGNED_BYTE => 1,
        gl::UNSIGNED_SHORT => 2,
        gl::UNSIGNED_INT => 4,
        _ => return None,
    })
}

/// The largest index that is no sign for a new strip.
pub(super) fn largest_index(indices: &[u8], each: usize) -> u64 {
    let restart = u64::MAX >> (64 - 8 * each);
    let number = |c: &[u8]| c.iter().rev().fold(0, |all, b| all << 8 | u64::from(*b));
    indices.chunks_exact(each).map(number).filter(|i| *i != restart).max().unwrap_or(0)
}

impl Arrays {
    pub fn now(&mut self) -> &mut Vertices {
        self.all.entry(self.now).or_default()
    }

    pub fn bind(&mut self, name: u32) {
        self.now = name;
    }

    pub fn delete(&mut self, name: u32) {
        if name != 0 {
            self.all.remove(&name);
        }
        if self.now == name {
            self.now = 0;
        }
    }

    pub fn enable(&mut self, index: u32, on: bool) {
        if let Some(bit) = 1u32.checked_shl(index) {
            let enabled = &mut self.now().enabled;
            *enabled = if on { *enabled | bit } else { *enabled & !bit };
        }
    }

    /// Whether a draw reads vertices from the memory of the app.
    pub fn has_own(&mut self) -> bool {
        self.now().used().next().is_some()
    }

    /// Notes what `glVertexAttribPointer` or `glVertexAttribIPointer` say. True when the numbers are in a buffer, so the page
    /// can get the call.
    pub fn point(&mut self, a: &Args<'_>, integer: bool, is_place: bool) -> Gl<bool> {
        let index = a.u(0) as usize;
        if index >= VERTEX_ATTRIBS {
            return Err(Stop::Error(gl::INVALID_VALUE));
        }
        if is_place {
            self.now().clients[index] = None;
            return Ok(true);
        }
        let (size, ty) = (a.u(1), a.u(2));
        let (normalized, stride, last) = if integer { (false, a.i(3), 4) } else { (a.b(3), a.i(4), 5) };
        let packed = matches!(ty, gl::INT_2_10_10_10_REV | gl::UNSIGNED_INT_2_10_10_10_REV);
        let each = if packed { Some(4) } else { type_bytes(ty).map(|b| b * size) };
        let each = each.ok_or(Stop::Error(gl::INVALID_ENUM))?;
        let stride = u32::try_from(stride).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
        if !(1..=4).contains(&size) {
            return Err(Stop::Error(gl::INVALID_VALUE));
        }
        let step = if stride == 0 { each } else { stride };
        let (address, room) = (a.address(last), a.room(last));
        self.now().clients[index] =
            Some(Client { size, ty, normalized, integer, step, each, address, room });
        Ok(false)
    }

    /// Gives the page the vertices before the number `end`, or all that the app has when nobody knows the end.
    pub fn send(&mut self, stream: &mut Stream, end: Option<u64>, memory: &dyn Memory) -> Gl<()> {
        for (index, c) in self.now().used() {
            let needed = match end {
                Some(0) => continue,
                Some(end) => (end - 1).saturating_mul(c.step.into()).saturating_add(c.each.into()),
                None => c.room as u64,
            };
            let needed = usize::try_from(needed).unwrap_or(usize::MAX);
            let bytes = if needed <= c.room { memory.read(c.address, needed) } else { None };
            let bytes = bytes.ok_or(Stop::Fault { argument: 0, needed })?;
            stream.begin(between(names::VERTICES).number());
            let numbers = [index, c.size, c.ty, c.normalized.into(), c.step, c.integer.into()];
            numbers.into_iter().for_each(|n| stream.put(n));
            if bytes.len() > LARGE {
                stream.put_address(bytes.as_ptr() as u64, bytes.len());
                stream.end_and_wait();
            } else {
                stream.put_bytes(bytes);
                stream.end();
            }
        }
        Ok(())
    }
}

impl Vertices {
    /// The attributes that a draw reads from the memory of the app.
    fn used(&self) -> impl Iterator<Item = (u32, Client)> {
        let all = self.clients.iter().enumerate();
        all.filter(|(i, _)| self.enabled >> i & 1 != 0).filter_map(|(i, c)| Some((i as u32, (*c)?)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sign_for_a_new_strip_is_no_index() {
        assert_eq!(largest_index(&[1, 0, 0xff, 0xff, 7, 0], 2), 7);
        assert_eq!(largest_index(&[1, 255, 3], 1), 3);
        assert_eq!(largest_index(&[1, 0, 1, 0, 0xff, 0xff, 0xff, 0xff], 4), 0x1_0001);
        assert_eq!(largest_index(&[], 4), 0);
    }
}
