//! Copies of the buffers of an app in the memory of the card.

use std::sync::Arc;

use parking_lot::Mutex;

use super::Gpu;
use super::exit::Held;
use super::texture::next_number;
use super::work::{Place, Work};
use crate::device::Buffer;

/// Buffers up to this size go into the stream when they change within a batch.
const SMALL: usize = 256 << 10;

#[derive(Default)]
pub struct Side(Held<Mutex<Copies>>);

#[derive(Default)]
struct Copies {
    /// A buffer of the card for this buffer alone.
    own: Option<Own>,
    /// The bytes in the stream: the batch, their version, and the place.
    stream: Option<(u64, u64, Place)>,
    /// The card has the buffer in its list.
    known: bool,
}

struct Own {
    buffer: wgpu::Buffer,
    number: u64,
    size: u64,
    /// The version of the bytes that it has.
    version: u64,
    /// The last batch that reads or writes it.
    used: u64,
}

impl Gpu {
    /// Brings the bytes of a buffer to the card if they are not there. `keep` is for buffers that shaders write.
    pub fn place(&self, work: &mut Work, buffer: &Arc<Buffer>, keep: bool) -> Option<Place> {
        let side = buffer.side(Side::default)?;
        let mut copies = side.0.lock();
        if !std::mem::replace(&mut copies.known, true) {
            self.buffers.lock().add(buffer);
        }
        let version = buffer.read().version;
        let batch = work.batch;
        if let Some((b, v, place)) = &copies.stream
            && (*b, *v) == (batch, version)
            && !keep
        {
            return Some(place.clone());
        }
        let size = (buffer.read().len() as u64).next_multiple_of(4).max(16);
        if let Some(own) = copies.own.as_mut().filter(|o| o.size == size) {
            if own.version == version {
                own.used = batch;
                return Some(Place { buffer: own.buffer.clone(), number: own.number, offset: 0 });
            }
            if own.used < batch {
                // The batch does not read it yet, so the new bytes can come before the batch.
                let mut contents = buffer.write();
                let dirty = contents.take_dirty();
                let bytes = contents.bytes();
                let start = dirty.start & !3;
                let end = dirty.end.next_multiple_of(4).min(bytes.len());
                self.write_own(own, start, &bytes[start.min(end)..end]);
                (own.version, own.used) = (contents.version, batch);
                return Some(Place { buffer: own.buffer.clone(), number: own.number, offset: 0 });
            }
        }
        let fits = copies.own.as_ref().is_some_and(|o| o.size == size);
        if !keep && buffer.read().len() <= SMALL && (fits || copies.stream.is_some()) {
            // It changes often. The stream has room for each of its states.
            let contents = buffer.read();
            let place = work.stream.put(self, contents.bytes(), 256);
            copies.stream = Some((batch, contents.version, place.clone()));
            return Some(place);
        }
        if let Some(own) = copies.own.as_mut().filter(|_| fits) {
            // The change takes its place in the order of the batch.
            let mut contents = buffer.write();
            let dirty = contents.take_dirty();
            let bytes = contents.bytes();
            let start = dirty.start & !3;
            let end = dirty.end.next_multiple_of(4).min(bytes.len());
            let mut part = bytes[start.min(end)..end].to_vec();
            part.resize(part.len().next_multiple_of(4), 0);
            if !part.is_empty() {
                let from = work.stream.put(self, &part, 4);
                let encoder = work.encoder(self);
                encoder.copy_buffer_to_buffer(
                    &from.buffer,
                    from.offset,
                    &own.buffer,
                    start as u64,
                    part.len() as u64,
                );
            }
            (own.version, own.used) = (contents.version, batch);
            return Some(Place { buffer: own.buffer.clone(), number: own.number, offset: 0 });
        }
        let made = self.card.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::INDEX
                | wgpu::BufferUsages::UNIFORM
                | wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let mut contents = buffer.write();
        contents.take_dirty();
        let own = Own { buffer: made, number: next_number(), size, version: contents.version, used: batch };
        self.write_own(&own, 0, contents.bytes());
        let place = Place { buffer: own.buffer.clone(), number: own.number, offset: 0 };
        copies.own = Some(own);
        copies.stream = None;
        Some(place)
    }

    fn write_own(&self, own: &Own, start: usize, bytes: &[u8]) {
        let whole = bytes.len() & !3;
        if whole > 0 {
            self.card.queue.write_buffer(&own.buffer, start as u64, &bytes[..whole]);
        }
        if whole < bytes.len() {
            let mut last = [0; 4];
            last[..bytes.len() - whole].copy_from_slice(&bytes[whole..]);
            self.card.queue.write_buffer(&own.buffer, (start + whole) as u64, &last);
        }
    }

    /// Brings what a shader has written back.
    pub fn fetch_buffer(&self, buffer: &Arc<Buffer>) {
        let Some(side) = buffer.side(Side::default) else { return };
        let Some((from, size)) = side.0.lock().own.as_ref().map(|o| (o.buffer.clone(), o.size)) else {
            return;
        };
        let to = self.card.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut work = self.work.lock();
        work.encoder(self).copy_buffer_to_buffer(&from, 0, &to, 0, size);
        work.send(self);
        drop(work);
        let mut contents = buffer.write();
        match self.read_mapped(&to, size) {
            Some(bytes) => contents.refresh(&bytes),
            None => contents.stale = false,
        }
        // The card has these bytes already.
        if let Some(own) = side.0.lock().own.as_mut() {
            own.version = contents.version;
        }
    }

    /// Forgets the copies of all buffers. What a shader has written comes back before that.
    pub fn leave_buffers(&self) {
        let all = self.buffers.lock().take();
        for buffer in all {
            let is_stale = buffer.read().stale;
            if is_stale {
                self.fetch_buffer(&buffer);
            }
            if let Some(side) = buffer.side(Side::default) {
                *side.0.lock() = Copies::default();
            }
        }
    }

    /// Waits for a buffer and copies its bytes.
    pub fn read_mapped(&self, buffer: &wgpu::Buffer, size: u64) -> Option<Vec<u8>> {
        let mut out = None;
        self.with_mapped(buffer, size, &mut |bytes| out = Some(bytes.to_vec()));
        out
    }

    /// Waits until the card has told something. None when it has failed.
    pub fn wait_until(&self, is_done: impl Fn() -> bool) -> Option<()> {
        self.card.device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        // Another thread that waits too may have taken the message of the card, and passes it on a little later.
        while !is_done() {
            std::thread::yield_now();
            self.card.device.poll(wgpu::PollType::Poll).ok()?;
        }
        Some(())
    }

    /// Waits for a buffer and shows its bytes. The function is not called when the card has failed.
    pub fn with_mapped(&self, buffer: &wgpu::Buffer, size: u64, see: &mut dyn FnMut(&[u8])) {
        let done = Arc::new(Mutex::new(None));
        let own = done.clone();
        buffer.map_async(wgpu::MapMode::Read, 0..size, move |r| *own.lock() = Some(r.is_ok()));
        if self.wait_until(|| done.lock().is_some()) != Some(()) || *done.lock() != Some(true) {
            return;
        }
        if let Ok(bytes) = buffer.get_mapped_range(0..size) {
            see(&bytes);
        }
        buffer.unmap();
    }
}
