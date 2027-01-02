//! What the shaders of a draw can reach: buffers and pictures, with the locks that keep them.

use std::collections::BTreeMap;
use std::sync::Arc;

use parking_lot::{RwLockReadGuard, RwLockWriteGuard};

use super::raster::pixel::Surface;
use super::sample::{Pictures, Sight, View, answerer};
use super::shader::code::{BUFFERS, FIRST_STORAGE, Lanes};
use super::shader::frame::{Answer, Frame, Part};
use super::shader::{Compile, Shader};
use super::texture::{SoftTexture, own};
use crate::device::driver::{border, numbers};
use crate::device::store::Store;
use crate::device::{
    Attachment, Buffer, Channel, Contents, Draw, Pages, Range, Resources, SamplerState, Texture,
};
use crate::glsl::lower::{COUNTERS, DEFAULT_BLOCK, DRIVER_BLOCK, FIRST_BLOCK};
use crate::glsl::types::Scalar;
use crate::pixels::format::Class;

/// A lock on a buffer or on a picture.
#[allow(dead_code)] // The locks are kept for their end.
enum Lock<'a> {
    Read(RwLockReadGuard<'a, Contents>),
    Write(RwLockWriteGuard<'a, Contents>),
    ReadPicture(RwLockReadGuard<'a, Store>),
    WritePicture(RwLockWriteGuard<'a, Store>),
}

/// Everything that a draw uses, each thing locked once.
#[derive(Default)]
pub struct Locks<'a> {
    /// The memory of each thing by its address, and its bytes.
    memory: BTreeMap<usize, (*mut u8, usize)>,
    held: Vec<Lock<'a>>,
}

impl<'a> Locks<'a> {
    fn buffer(&mut self, buffer: &'a Buffer, write: bool) -> (*mut u8, usize) {
        let key = std::ptr::from_ref(buffer) as usize;
        if let Some(known) = self.memory.get(&key) {
            return *known;
        }
        let place = if write {
            let mut lock = buffer.write();
            let len = lock.len();
            let place = (lock.change(0..len).as_mut_ptr(), len);
            self.held.push(Lock::Write(lock));
            place
        } else {
            let lock = buffer.read();
            let place = (lock.bytes().as_ptr().cast_mut(), lock.len());
            self.held.push(Lock::Read(lock));
            place
        };
        self.memory.insert(key, place);
        place
    }

    fn picture(&mut self, texture: &'a SoftTexture, write: bool) -> (*mut u8, usize) {
        let key = std::ptr::from_ref(texture) as usize;
        if let Some(known) = self.memory.get(&key) {
            return *known;
        }
        let place = if write {
            let mut lock = texture.write_pages();
            let bytes = lock.bytes_mut();
            let place = (bytes.as_mut_ptr(), bytes.len());
            self.held.push(Lock::WritePicture(lock));
            place
        } else {
            let lock = texture.read_pages();
            let place = (lock.bytes().as_ptr().cast_mut(), lock.bytes().len());
            self.held.push(Lock::ReadPicture(lock));
            place
        };
        self.memory.insert(key, place);
        place
    }

    fn has(&self, texture: &SoftTexture) -> bool {
        self.memory.contains_key(&(std::ptr::from_ref(texture) as usize))
    }

    /// A layer that is drawn into.
    pub fn surface(&mut self, a: &'a Attachment) -> Option<Surface> {
        let texture = own(&a.texture)?;
        let (at, _) = self.picture(texture, true);
        let surface = texture.surface(at, a.level, a.layer, a.base)?;
        Some(Surface {
            format: if a.skip_srgb { surface.format.linear() } else { surface.format },
            ..surface
        })
    }

    /// A layer that is only read.
    pub fn source(&mut self, a: &'a Attachment) -> Option<Surface> {
        let texture = own(&a.texture)?;
        let (at, _) = self.picture(texture, false);
        texture.surface(at, a.level, a.layer, a.base)
    }

    /// Bytes of an attribute.
    pub fn attribute(&mut self, buffer: &'a Arc<Buffer>) -> &'a [u8] {
        let (at, len) = self.buffer(buffer, false);
        // SAFETY: the lock lives as long as the draw. When a shader writes the same buffer, the app gets either value.
        unsafe { std::slice::from_raw_parts(at, len) }
    }
}

/// The buffers and pictures of a program.
pub struct Bound<'a> {
    pub parts: Box<[Part; BUFFERS]>,
    pub pictures: Pictures<'a>,
    /// The function that reads the pictures.
    answer: Answer,
    /// Memory of our own, for blocks that need more bytes than their buffer has, and copies of pictures.
    _copies: Vec<Vec<u32>>,
    _pictures: Vec<Pages>,
}

// SAFETY: shaders use the parts through atomic numbers, or only read them.
unsafe impl Sync for Bound<'_> {}

fn words(bytes: &[u8], least: usize) -> Vec<u32> {
    let mut out: Vec<u32> = bytes
        .chunks(4)
        .map(|b| {
            let mut word = [0; 4];
            word[..b.len()].copy_from_slice(b);
            u32::from_le_bytes(word)
        })
        .collect();
    out.resize(out.len().max(least.div_ceil(4)).max(4), 0);
    out
}

impl<'a> Bound<'a> {
    /// Locks what the shaders need. Pictures that are drawn into have their locks already.
    pub fn new(
        locks: &mut Locks<'a>,
        r: &Resources<'a>,
        shaders: &[&Shader],
        draw: Option<&Draw<'_>>,
    ) -> Self {
        let linked = r.program.linked();
        let mut parts = Box::new([Part::EMPTY; BUFFERS]);
        let mut copies: Vec<Vec<u32>> = Vec::new();
        // Bytes that a shader reads from a block without a test.
        let needed = |binding: u32| {
            shaders
                .iter()
                .filter_map(|s| s.code.uniforms.get(binding as usize))
                .max()
                .map_or(0, |n| *n as usize)
        };
        let mut own_part = |binding: u32, bytes: &[u8]| {
            let mut copy = words(bytes, needed(binding));
            let part = Part { at: copy.as_mut_ptr().cast(), len: copy.len() as u64 * 4 };
            copies.push(copy);
            part
        };
        parts[DEFAULT_BLOCK as usize] = own_part(DEFAULT_BLOCK, r.uniforms);
        parts[DRIVER_BLOCK as usize] = own_part(DRIVER_BLOCK, &numbers(r, draw));
        // A buffer that somebody writes must be locked for that at once.
        for write in [true, false] {
            let storage = linked.storage.iter().zip(r.storage).enumerate();
            for (i, (block, range)) in storage.filter(|(_, (b, _))| b.readonly != write) {
                let binding = FIRST_STORAGE as usize + i;
                debug_assert!(binding < BUFFERS && !block.name.is_empty());
                parts[binding] = part(locks, range, write);
            }
            if let (true, Some(first), Some(range)) = (write, linked.counters.first(), r.counters.first()) {
                let binding = FIRST_STORAGE + COUNTERS + first.binding;
                if let Some(to) = parts.get_mut(binding as usize) {
                    *to = part(locks, range, true);
                }
            }
        }
        for (i, range) in r.blocks.iter().enumerate() {
            let binding = FIRST_BLOCK + i as u32;
            let given = part(locks, range, false);
            parts[binding as usize] = if given.len >= needed(binding) as u64 {
                given
            } else if given.at.is_null() {
                own_part(binding, &[])
            } else {
                // SAFETY: the part has as many bytes, and its lock lives as long as the draw.
                own_part(binding, unsafe { std::slice::from_raw_parts(given.at, given.len as usize) })
            };
        }
        let (mut pictures, mut extra) = (Pictures::default(), Vec::new());
        // Pictures that the shaders write come first, for the same reason.
        for (slot, image) in linked.images.iter().zip(r.images) {
            let view = image.texture.as_ref().and_then(own).map(|t| {
                let (at, _) = locks.picture(t, !slot.readonly);
                // SAFETY: the memory is that of the picture, and its lock lives as long as the draw.
                (unsafe { View::new(t, at) }, image.level, image.layer)
            });
            pictures.images.push(view);
        }
        let targets: Vec<usize> = draw.map_or_else(Vec::new, |d| {
            let t = d.target;
            let all = t.colors.iter().flatten().chain(&t.depth).chain(&t.stencil);
            all.filter_map(|a| own(&a.texture)).map(|t| std::ptr::from_ref(t) as usize).collect()
        });
        // The extension of version 1.00 for depth gives it as a gray.
        let gray = linked.shaders.iter().any(|s| s.version < 300);
        for (s, slot) in r.samplers.iter().zip(&linked.samplers) {
            let whole = slot.ty.scalar != Scalar::Float;
            let sight = s.texture.as_ref().and_then(own).map(|t| {
                let is_target = targets.contains(&(std::ptr::from_ref(t) as usize)) && locks.has(t);
                let (mut at, len) = locks.picture(t, false);
                if is_target && let Some(mut copy) = Pages::new(len) {
                    // The shader reads what was there before the draw.
                    // SAFETY: the lock on the picture lives as long as the draw, and nothing is drawn yet.
                    copy.bytes_mut().copy_from_slice(unsafe { std::slice::from_raw_parts(at, len) });
                    at = copy.bytes_mut().as_mut_ptr();
                    extra.push(copy);
                }
                // SAFETY: the memory is that of the picture or of a copy with the same bytes. Both live as long as the draw.
                let view = unsafe { View::new(t, at) };
                Sight {
                    view: if s.skip_srgb { view.plain() } else { view },
                    first_level: s.first_level,
                    levels: s.levels.max(1),
                    named_levels: s.named_levels.max(1),
                    order: if gray && t.description().format.class() == Class::Depth && !s.stencil {
                        [Channel::R, Channel::R, Channel::R, Channel::One]
                    } else {
                        s.order
                    },
                    stencil: s.stencil,
                    state: SamplerState { border: border(s, whole), ..s.state },
                }
            });
            pictures.samplers.push(sight);
        }
        // The back end without a compiler also goes without the special instructions, so tests see both ways.
        let answer = answerer(!shaders.iter().any(|s| s.compile == Compile::Never));
        Self { parts, pictures, answer, _copies: copies, _pictures: extra }
    }

    /// What a shader needs to run with these things.
    pub fn frame(
        &self,
        shader: &Shader,
        inputs: *const Lanes,
        outputs: *mut Lanes,
        memory: *mut Lanes,
    ) -> Frame {
        let calls = shader.code.calls.as_ptr();
        let mut frame = Frame::new(inputs, outputs, memory, self.parts.as_ptr(), calls);
        (frame.pictures, frame.answer) = (std::ptr::from_ref(&self.pictures).cast(), self.answer);
        frame
    }
}

fn part<'a>(locks: &mut Locks<'a>, range: &'a Range, write: bool) -> Part {
    let Some(buffer) = &range.buffer else { return Part::EMPTY };
    let (at, len) = locks.buffer(buffer, write);
    let start = (range.offset as usize).min(len);
    let size = (range.size as usize).min(len - start) & !3;
    // SAFETY: the start lies in the buffer or at its end.
    Part { at: unsafe { at.add(start) }, len: size as u64 }
}
