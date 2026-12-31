//! Buffers in the memory of the app. A page cannot give its own memory, so the bytes travel at the end.

use super::context::{Context, between};
use super::functions::find;
use super::names;
use super::stream::LARGE;
use crate::api::{Gl, Stop};
use crate::gl;

/// A part of a buffer that the app writes or reads.
pub(super) struct Mapped {
    first: i64,
    access: u32,
    bytes: Box<[u8]>,
}

impl Context {
    pub(super) fn map(&mut self, target: u32, first: i64, length: i64, access: u32) -> Gl<u64> {
        let size = self.buffer_size(target);
        let fits = first >= 0 && length >= 0 && first.checked_add(length).is_some_and(|end| end <= size);
        if !fits {
            return Err(Stop::Error(gl::INVALID_VALUE));
        }
        let both = gl::MAP_READ_BIT | gl::MAP_WRITE_BIT;
        if length == 0 || access & both == 0 || self.mapped.contains_key(&target) {
            return Err(Stop::Error(gl::INVALID_OPERATION));
        }
        let mut bytes = vec![0u8; length as usize].into_boxed_slice();
        // The app may write only some of the bytes, so it gets those that are there.
        if access & (gl::MAP_INVALIDATE_RANGE_BIT | gl::MAP_INVALIDATE_BUFFER_BIT) == 0 {
            self.stream.begin(between(names::READ_BUFFER).number());
            [target, first as u32, length as u32].into_iter().for_each(|n| self.stream.put(n));
            self.stream.put_address(bytes.as_mut_ptr() as u64, bytes.len());
            self.stream.end_and_wait();
        }
        let address = bytes.as_mut_ptr() as u64;
        self.mapped.insert(target, Mapped { first, access, bytes });
        Ok(address)
    }

    pub(super) fn flush_mapped(&mut self, target: u32, first: i64, length: i64) -> Gl<u64> {
        let Some(m) = self.mapped.remove(&target) else { return Err(Stop::Error(gl::INVALID_OPERATION)) };
        let part = usize::try_from(first).ok().zip(usize::try_from(length).ok());
        let part = part.and_then(|(first, length)| m.bytes.get(first..first.checked_add(length)?));
        if let Some(part) = part {
            self.write_buffer(target, m.first + first, part);
        }
        let found = part.is_some();
        self.mapped.insert(target, m);
        if found { Ok(0) } else { Err(Stop::Error(gl::INVALID_VALUE)) }
    }

    pub(super) fn unmap(&mut self, target: u32) -> Gl<u64> {
        let Some(m) = self.mapped.remove(&target) else { return Err(Stop::Error(gl::INVALID_OPERATION)) };
        if m.access & gl::MAP_WRITE_BIT != 0 && m.access & gl::MAP_FLUSH_EXPLICIT_BIT == 0 {
            self.write_buffer(target, m.first, &m.bytes);
        }
        Ok(1)
    }

    fn write_buffer(&mut self, target: u32, first: i64, bytes: &[u8]) {
        let set = find("glBufferSubData").expect("the list has it");
        self.stream.begin(set.number());
        [target, first as u32, bytes.len() as u32].into_iter().for_each(|n| self.stream.put(n));
        if bytes.len() > LARGE {
            self.stream.put_address(bytes.as_ptr() as u64, bytes.len());
            self.stream.end_and_wait();
        } else {
            self.stream.put_bytes(bytes);
            self.stream.end();
        }
    }
}
