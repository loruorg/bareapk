//! Buffer objects.

use std::ops::Range;
use std::sync::Arc;

use parking_lot::Mutex;

use super::{Context, fail};
use crate::api::{Args, Gl, Lent, Memory, Stop};
use crate::device::{self, Buffer};
use crate::gl;
use crate::limits;

pub struct BufferObject {
    pub data: Arc<device::Buffer>,
    pub info: Mutex<Info>,
}

pub struct Info {
    pub usage: u32,
    pub mapped: Option<Mapped>,
}

/// Bytes that the app reads and writes by itself.
#[derive(Clone)]
pub struct Mapped {
    pub offset: u64,
    pub length: u64,
    pub access: u32,
    /// The copy that the app works on, when it cannot see the buffer itself.
    copy: Option<Arc<dyn Lent>>,
}

impl Mapped {
    /// The address of the first byte for the app.
    fn address(&self, data: &Buffer) -> u64 {
        match &self.copy {
            Some(copy) => copy.address(),
            None => data.read().bytes().as_ptr() as u64 + self.offset,
        }
    }

    /// Takes over what the app has changed in a part of the mapped bytes.
    fn take(&self, data: &Buffer, part: Range<usize>) {
        let mut contents = data.write();
        let to = self.offset as usize + part.start..self.offset as usize + part.end;
        let bytes = contents.change(to.clone());
        if let Some(new) = self.copy.as_ref().and_then(|c| c.read()).filter(|new| new.len() >= part.end) {
            bytes[to].copy_from_slice(&new[part]);
        }
    }
}

impl Default for BufferObject {
    fn default() -> Self {
        Self { data: Arc::default(), info: Mutex::new(Info { usage: gl::STATIC_DRAW, mapped: None }) }
    }
}

/// An object with the number that the program has for it.
pub struct Bound<T> {
    pub name: u32,
    pub object: Option<Arc<T>>,
}

impl<T> Default for Bound<T> {
    fn default() -> Self {
        Self { name: 0, object: None }
    }
}

impl<T> Clone for Bound<T> {
    fn clone(&self) -> Self {
        Self { name: self.name, object: self.object.clone() }
    }
}

impl<T> Bound<T> {
    /// Forgets an object that is deleted.
    pub fn drop_name(&mut self, name: u32) {
        if self.name == name && name != 0 {
            *self = Self::default();
        }
    }
}

/// A part of a buffer at a place with a number.
#[derive(Clone, Default)]
pub struct Indexed {
    pub buffer: Bound<BufferObject>,
    pub offset: u64,
    /// None for all bytes, also when their number changes.
    pub size: Option<u64>,
}

impl Indexed {
    /// The part as the back ends take it.
    pub fn range(&self) -> device::Range {
        let Some(object) = &self.buffer.object else {
            return device::Range { buffer: None, offset: 0, size: 0 };
        };
        let len = object.data.read().len() as u64;
        let room = len.saturating_sub(self.offset);
        device::Range {
            buffer: Some(object.data.clone()),
            offset: self.offset.min(len),
            size: self.size.unwrap_or(room).min(room),
        }
    }
}

#[derive(Default)]
pub struct Bindings {
    pub array: Bound<BufferObject>,
    pub copy_read: Bound<BufferObject>,
    pub copy_write: Bound<BufferObject>,
    pub pack: Bound<BufferObject>,
    pub unpack: Bound<BufferObject>,
    pub uniform: Bound<BufferObject>,
    pub storage: Bound<BufferObject>,
    pub counter: Bound<BufferObject>,
    pub feedback: Bound<BufferObject>,
    pub draw: Bound<BufferObject>,
    pub dispatch: Bound<BufferObject>,
    pub texture: Bound<BufferObject>,
    pub uniforms: Vec<Indexed>,
    pub storages: Vec<Indexed>,
    pub counters: Vec<Indexed>,
}

impl Bindings {
    fn all(&mut self) -> [&mut Bound<BufferObject>; 12] {
        [
            &mut self.array,
            &mut self.copy_read,
            &mut self.copy_write,
            &mut self.pack,
            &mut self.unpack,
            &mut self.uniform,
            &mut self.storage,
            &mut self.counter,
            &mut self.feedback,
            &mut self.draw,
            &mut self.dispatch,
            &mut self.texture,
        ]
    }
}

/// The part of a list at a place. Places that nobody has set are empty.
pub fn indexed(list: &[Indexed], at: usize) -> Indexed {
    list.get(at).cloned().unwrap_or_default()
}

impl Context {
    pub(crate) fn buffer_binding(&mut self, target: u32) -> Gl<&mut Bound<BufferObject>> {
        let version = self.version;
        let b = &mut self.buffers;
        Ok(match target {
            gl::ARRAY_BUFFER => &mut b.array,
            gl::ELEMENT_ARRAY_BUFFER => &mut self.vertices.current().elements,
            gl::COPY_READ_BUFFER if version >= 30 => &mut b.copy_read,
            gl::COPY_WRITE_BUFFER if version >= 30 => &mut b.copy_write,
            gl::PIXEL_PACK_BUFFER if version >= 30 => &mut b.pack,
            gl::PIXEL_UNPACK_BUFFER if version >= 30 => &mut b.unpack,
            gl::UNIFORM_BUFFER if version >= 30 => &mut b.uniform,
            gl::TRANSFORM_FEEDBACK_BUFFER if version >= 30 => &mut b.feedback,
            gl::ATOMIC_COUNTER_BUFFER if version >= 31 => &mut b.counter,
            gl::SHADER_STORAGE_BUFFER if version >= 31 => &mut b.storage,
            gl::DRAW_INDIRECT_BUFFER if version >= 31 => &mut b.draw,
            gl::DISPATCH_INDIRECT_BUFFER if version >= 31 => &mut b.dispatch,
            gl::TEXTURE_BUFFER if version >= 31 => &mut b.texture,
            _ => return fail(gl::INVALID_ENUM),
        })
    }

    /// The buffer at a target, for functions that need one.
    fn bound_buffer(&mut self, target: u32) -> Gl<Arc<BufferObject>> {
        self.buffer_binding(target)?.object.clone().ok_or(Stop::Error(gl::INVALID_OPERATION))
    }

    pub(crate) fn find_buffer(&self, name: u32) -> Bound<BufferObject> {
        let object = (name != 0).then(|| self.shared.buffers.lock().get_or_make(name, BufferObject::default));
        Bound { name, object }
    }

    pub(crate) fn bind_buffer(&mut self, target: u32, name: u32) -> Gl<()> {
        self.buffer_binding(target)?;
        let bound = self.find_buffer(name);
        *self.buffer_binding(target)? = bound;
        Ok(())
    }

    /// `glBindBufferRange`, and `glBindBufferBase` without a part.
    pub(crate) fn bind_indexed(
        &mut self,
        target: u32,
        at: u32,
        name: u32,
        part: Option<(i64, i64)>,
    ) -> Gl<()> {
        let (count, alignment) = match target {
            gl::UNIFORM_BUFFER => {
                let count = self.names.limit_of(gl::MAX_UNIFORM_BUFFER_BINDINGS) as usize;
                (count, self.names.limit_of(gl::UNIFORM_BUFFER_OFFSET_ALIGNMENT))
            }
            gl::TRANSFORM_FEEDBACK_BUFFER => (limits::FEEDBACK_BUFFERS, 4),
            gl::SHADER_STORAGE_BUFFER if self.version >= 31 => {
                let alignment = self.names.limit_of(gl::SHADER_STORAGE_BUFFER_OFFSET_ALIGNMENT);
                (limits::STORAGE_BUFFER_BINDINGS, alignment)
            }
            gl::ATOMIC_COUNTER_BUFFER if self.version >= 31 => (limits::ATOMIC_BUFFER_BINDINGS, 4),
            _ => return fail(gl::INVALID_ENUM),
        };
        if at as usize >= count {
            return fail(gl::INVALID_VALUE);
        }
        let mut place = Indexed::default();
        if let Some((offset, size)) = part.filter(|_| name != 0) {
            let feedback = target == gl::TRANSFORM_FEEDBACK_BUFFER;
            if offset < 0 || size <= 0 || offset % alignment.max(1) != 0 || (feedback && size % 4 != 0) {
                return fail(gl::INVALID_VALUE);
            }
            (place.offset, place.size) = (offset as u64, Some(size as u64));
        }
        if target == gl::TRANSFORM_FEEDBACK_BUFFER && self.feedback.is_active() {
            return fail(gl::INVALID_OPERATION);
        }
        place.buffer = self.find_buffer(name);
        *self.buffer_binding(target)? = place.buffer.clone();
        let b = &mut self.buffers;
        let list = match target {
            gl::UNIFORM_BUFFER => &mut b.uniforms,
            gl::SHADER_STORAGE_BUFFER => &mut b.storages,
            gl::ATOMIC_COUNTER_BUFFER => &mut b.counters,
            _ => &mut self.feedback.current().buffers,
        };
        if list.len() <= at as usize {
            list.resize_with(at as usize + 1, Indexed::default);
        }
        list[at as usize] = place;
        Ok(())
    }

    pub(crate) fn delete_buffers(&mut self, names: &[u32]) {
        for name in names {
            let Some(object) = self.shared.buffers.lock().remove(*name) else { continue };
            object.info.lock().mapped = None;
            self.buffers.all().into_iter().for_each(|b| b.drop_name(*name));
            let feedback = self.feedback.current().buffers.iter_mut();
            let b = &mut self.buffers;
            for place in b.uniforms.iter_mut().chain(&mut b.storages).chain(&mut b.counters).chain(feedback) {
                if place.buffer.name == *name {
                    *place = Indexed::default();
                }
            }
            self.vertices.drop_buffer(*name);
        }
    }

    pub(crate) fn buffer_data(&mut self, a: &Args<'_>) -> Gl<()> {
        let (target, size, usage) = (a.u(0), a.l(1), a.u(3));
        let object = self.bound_buffer(target)?;
        let known = match usage {
            gl::STATIC_DRAW | gl::DYNAMIC_DRAW => true,
            gl::STREAM_DRAW => self.version >= 20,
            gl::STREAM_READ
            | gl::STREAM_COPY
            | gl::STATIC_READ
            | gl::STATIC_COPY
            | gl::DYNAMIC_READ
            | gl::DYNAMIC_COPY => self.version >= 30,
            _ => false,
        };
        if !known {
            return fail(gl::INVALID_ENUM);
        }
        let Ok(size) = usize::try_from(size) else { return fail(gl::INVALID_VALUE) };
        let data = if a.is_null(2) { None } else { Some(a.bytes(2, size)?) };
        if !object.data.allocate(size) {
            return fail(gl::OUT_OF_MEMORY);
        }
        if let Some(data) = data {
            object.data.write().change(0..size).copy_from_slice(data);
        }
        *object.info.lock() = Info { usage, mapped: None };
        Ok(())
    }

    pub(crate) fn buffer_sub_data(&mut self, a: &Args<'_>) -> Gl<()> {
        let (target, offset, size) = (a.u(0), a.l(1), a.l(2));
        let object = self.bound_buffer(target)?;
        let (Ok(offset), Ok(size)) = (usize::try_from(offset), usize::try_from(size)) else {
            return fail(gl::INVALID_VALUE);
        };
        let end = offset.checked_add(size).filter(|end| *end <= object.data.read().len());
        let Some(end) = end else { return fail(gl::INVALID_VALUE) };
        if object.info.lock().mapped.is_some() {
            return fail(gl::INVALID_OPERATION);
        }
        let data = a.bytes(3, size)?;
        self.bring_back(&object.data);
        object.data.write().change(offset..end)[offset..end].copy_from_slice(data);
        Ok(())
    }

    /// Brings what a shader has written to the bytes of the processor.
    pub(crate) fn bring_back(&self, buffer: &Arc<device::Buffer>) {
        if buffer.read().stale {
            self.device.fetch(buffer);
        }
    }

    pub(crate) fn copy_buffer(&mut self, from: u32, to: u32, part: [i64; 3]) -> Gl<()> {
        let (from, to) = (self.bound_buffer(from)?, self.bound_buffer(to)?);
        let [read, write, size] = part.map(|v| usize::try_from(v).ok());
        let (Some(read), Some(write), Some(size)) = (read, write, size) else {
            return fail(gl::INVALID_VALUE);
        };
        let fits =
            |b: &BufferObject, at: usize| at.checked_add(size).is_some_and(|e| e <= b.data.read().len());
        if !fits(&from, read) || !fits(&to, write) {
            return fail(gl::INVALID_VALUE);
        }
        let same = Arc::ptr_eq(&from, &to);
        if same && read < write + size && write < read + size {
            return fail(gl::INVALID_VALUE);
        }
        if from.info.lock().mapped.is_some() || to.info.lock().mapped.is_some() {
            return fail(gl::INVALID_OPERATION);
        }
        self.bring_back(&from.data);
        self.bring_back(&to.data);
        let bytes = from.data.read().bytes()[read..read + size].to_vec();
        to.data.write().change(write..write + size)[write..write + size].copy_from_slice(&bytes);
        Ok(())
    }

    /// Gives the address of the bytes.
    pub(crate) fn map_buffer(
        &mut self,
        target: u32,
        offset: i64,
        length: i64,
        access: u32,
        memory: &dyn Memory,
    ) -> Gl<u64> {
        let object = self.bound_buffer(target)?;
        let (Ok(offset), Ok(length)) = (u64::try_from(offset), u64::try_from(length)) else {
            return fail(gl::INVALID_VALUE);
        };
        let fits = offset.checked_add(length).is_some_and(|end| end <= object.data.read().len() as u64);
        const ALL: u32 = 0x3f;
        if !fits || access & !ALL != 0 {
            return fail(gl::INVALID_VALUE);
        }
        let (read, write) = (access & gl::MAP_READ_BIT != 0, access & gl::MAP_WRITE_BIT != 0);
        let throws_away = access
            & (gl::MAP_INVALIDATE_RANGE_BIT | gl::MAP_INVALIDATE_BUFFER_BIT | gl::MAP_UNSYNCHRONIZED_BIT);
        let flushes = access & gl::MAP_FLUSH_EXPLICIT_BIT != 0;
        let mut info = object.info.lock();
        if length == 0
            || info.mapped.is_some()
            || !(read || write)
            || (read && throws_away != 0)
            || (flushes && !write)
        {
            return fail(gl::INVALID_OPERATION);
        }
        self.bring_back(&object.data);
        let lend = |bytes: &[u8]| memory.lend(&bytes[offset as usize..(offset + length) as usize]);
        let copy = lend(object.data.read().bytes())?.map(Arc::from);
        let mapped = info.mapped.insert(Mapped { offset, length, access, copy });
        Ok(mapped.address(&object.data))
    }

    pub(crate) fn flush_mapped(&mut self, target: u32, offset: i64, length: i64) -> Gl<()> {
        let object = self.bound_buffer(target)?;
        if offset < 0 || length < 0 {
            return fail(gl::INVALID_VALUE);
        }
        let mapped = object.info.lock().mapped.clone();
        let Some(m) = mapped.filter(|m| m.access & gl::MAP_FLUSH_EXPLICIT_BIT != 0) else {
            return fail(gl::INVALID_OPERATION);
        };
        let (offset, length) = (offset as u64, length as u64);
        if offset.checked_add(length).is_none_or(|end| end > m.length) {
            return fail(gl::INVALID_VALUE);
        }
        m.take(&object.data, offset as usize..(offset + length) as usize);
        Ok(())
    }

    pub(crate) fn unmap_buffer(&mut self, target: u32) -> Gl<u64> {
        let object = self.bound_buffer(target)?;
        let mapped = object.info.lock().mapped.take();
        let Some(m) = mapped else { return fail(gl::INVALID_OPERATION) };
        if m.access & gl::MAP_WRITE_BIT != 0 && m.access & gl::MAP_FLUSH_EXPLICIT_BIT == 0 {
            m.take(&object.data, 0..m.length as usize);
        }
        Ok(1)
    }

    pub(crate) fn buffer_parameter(&mut self, target: u32, what: u32) -> Gl<i64> {
        self.buffer_binding(target)?;
        let mapping = matches!(
            what,
            gl::BUFFER_MAPPED | gl::BUFFER_ACCESS_FLAGS | gl::BUFFER_MAP_LENGTH | gl::BUFFER_MAP_OFFSET
        );
        if !matches!(what, gl::BUFFER_SIZE | gl::BUFFER_USAGE) && !(mapping && self.version >= 30) {
            return fail(gl::INVALID_ENUM);
        }
        let object = self.bound_buffer(target)?;
        let info = object.info.lock();
        Ok(match what {
            gl::BUFFER_SIZE => object.data.read().len() as i64,
            gl::BUFFER_USAGE => info.usage.into(),
            gl::BUFFER_MAPPED => info.mapped.is_some().into(),
            gl::BUFFER_ACCESS_FLAGS => info.mapped.as_ref().map_or(0, |m| m.access.into()),
            gl::BUFFER_MAP_LENGTH => info.mapped.as_ref().map_or(0, |m| m.length as i64),
            _ => info.mapped.as_ref().map_or(0, |m| m.offset as i64),
        })
    }

    /// The address that `glMapBufferRange` gave, or 0.
    pub(crate) fn buffer_pointer(&mut self, target: u32) -> Gl<u64> {
        let object = self.bound_buffer(target)?;
        let info = object.info.lock();
        Ok(info.mapped.as_ref().map_or(0, |m| m.address(&object.data)))
    }
}
