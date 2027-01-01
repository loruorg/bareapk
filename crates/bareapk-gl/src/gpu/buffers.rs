//! Copies of the buffers of an app in the memory of the card.

use std::sync::Arc;

use parking_lot::Mutex;

use super::Gpu;
use super::exit::Held;
use super::stream::{TAIL, USAGES};
use super::turns::{MOST, Piece, Turns};
use super::work::{Place, Work};
use crate::device::{Buffer, Contents};

/// Buffers up to this size go into the stream when they change within a batch.
const SMALL: usize = 256 << 10;

/// No buffer of the card is smaller.
pub const LEAST: u64 = 16;

/// Batches without a change until a buffer in shared memory leaves the stream, or has one copy again.
const CALM: u64 = 30;

#[derive(Default)]
pub struct Side(Held<Mutex<Copies>>);

#[derive(Default)]
struct Copies {
    /// A buffer of the card for this buffer alone.
    own: Option<Own>,
    /// Older ones, of a large buffer that changes often.
    turns: Turns,
    /// The bytes in the stream: the batch, their version, and the place.
    stream: Option<(u64, u64, Place)>,
    /// The version that was seen last, and the batch that has seen it first.
    seen: (u64, u64),
    /// The card has the buffer in its list.
    known: bool,
}

impl Copies {
    /// Notes the version that a batch sees. True if the one before came a short time ago.
    fn see(&mut self, version: u64, batch: u64) -> bool {
        let is_short = self.seen.1 + CALM > batch;
        if self.seen.0 != version {
            self.seen = (version, batch);
        }
        is_short
    }
}

/// The size of the copy that the card has of some bytes.
fn size_of(contents: &Contents) -> u64 {
    (contents.len() as u64).next_multiple_of(4).max(LEAST) + TAIL as u64
}

struct Own {
    piece: Piece,
    size: u64,
    /// The version of the bytes that it has.
    version: u64,
    /// The last batch that reads or writes it.
    used: u64,
}

impl Own {
    fn place(&self) -> Place {
        Place { buffer: self.piece.buffer.clone(), number: self.piece.number, offset: 0 }
    }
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
        let changes_often = copies.see(version, batch);
        let size = size_of(&buffer.read());
        // A command is better than a new copy of much that has not changed.
        let is_part = size > SMALL as u64
            && copies.own.as_ref().is_some_and(|o| {
                let is_read = o.used == batch;
                o.size == size && o.version != version && (is_read || size > MOST)
            })
            && buffer.read().count_dirty() as u64 * 4 < size;
        if self.card.shares && !keep && !is_part {
            return self.place_shared(work, buffer, &mut copies, size, changes_often);
        }
        let copies = &mut *copies;
        if keep {
            // Nobody knows which bytes a shader changes.
            copies.turns.clear();
        }
        if let Some(own) = copies.own.as_mut().filter(|o| o.size == size) {
            if own.version == version {
                own.used = batch;
                return Some(own.place());
            }
            if own.used < batch {
                // The batch does not read it yet, so the new bytes can come before the batch.
                let mut contents = buffer.write();
                let dirty = contents.take_dirty();
                copies.turns.change(&dirty);
                let bytes = contents.bytes();
                let start = dirty.start & !3;
                let end = dirty.end.next_multiple_of(4).min(bytes.len());
                self.write_own(own, start, &bytes[start.min(end)..end]);
                (own.version, own.used) = (contents.version, batch);
                return Some(own.place());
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
            copies.turns.change(&dirty);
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
                    &own.piece.buffer,
                    start as u64,
                    part.len() as u64,
                );
            }
            (own.version, own.used) = (contents.version, batch);
            return Some(own.place());
        }
        let made = self.card.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: USAGES,
            mapped_at_creation: false,
        });
        let mut contents = buffer.write();
        contents.take_dirty();
        let own = Own { piece: Piece::new(made), size, version: contents.version, used: batch };
        self.write_own(&own, 0, contents.bytes());
        let place = own.place();
        (copies.own, copies.stream) = (Some(own), None);
        copies.turns.clear();
        Some(place)
    }

    /// The same for a card that shares its memory, without a command for it.
    fn place_shared(
        &self,
        work: &mut Work,
        buffer: &Arc<Buffer>,
        copies: &mut Copies,
        size: u64,
        changes_often: bool,
    ) -> Option<Place> {
        let batch = work.batch;
        let version = buffer.read().version;
        let is_new = copies.own.is_none() && copies.stream.is_none();
        let is_calm = copies.seen.1 + CALM <= batch;
        if let Some(own) = copies.own.as_mut().filter(|o| (o.size, o.version) == (size, version)) {
            own.used = batch;
            if is_calm {
                copies.turns.clear();
            }
            return Some(own.place());
        }
        if !is_new && buffer.read().len() <= SMALL && !is_calm {
            // It changes often. The stream has room for each of its states.
            let place = work.stream.put(self, buffer.read().bytes(), 256);
            copies.stream = Some((batch, version, place.clone()));
            return Some(place);
        }
        let mut contents = buffer.write();
        let dirty = contents.take_dirty();
        copies.turns.change(&dirty);
        let old = copies.own.take().filter(|o| o.size == size && size <= MOST && changes_often);
        if old.is_none() {
            copies.turns.clear();
        }
        // Draws that the card has not done yet keep the old one.
        let next = copies.turns.next(self, contents.bytes());
        let piece = next.unwrap_or_else(|| Piece::filled(self, size, contents.bytes()));
        if let Some(old) = old {
            copies.turns.add(old.piece, dirty, &mut work.stream);
        }
        let own = Own { piece, size, version: contents.version, used: batch };
        let place = own.place();
        (copies.own, copies.stream) = (Some(own), None);
        Some(place)
    }

    /// Lets a buffer of the card stand for one without bytes, for a shader that writes it.
    pub fn lend(&self, to: &Buffer, buffer: wgpu::Buffer) {
        let Some(side) = to.side(Side::default) else { return };
        let (size, version) = (size_of(&to.read()), to.read().version);
        let own = Own { piece: Piece::new(buffer), size, version, used: 0 };
        // Nobody asks for its bytes, so it is not in the list of those that come back.
        *side.0.lock() = Copies { own: Some(own), known: true, ..Copies::default() };
    }

    fn write_own(&self, own: &Own, start: usize, bytes: &[u8]) {
        let whole = bytes.len() & !3;
        if whole > 0 {
            self.card.queue.write_buffer(&own.piece.buffer, start as u64, &bytes[..whole]);
        }
        if whole < bytes.len() {
            let mut last = [0; 4];
            last[..bytes.len() - whole].copy_from_slice(&bytes[whole..]);
            self.card.queue.write_buffer(&own.piece.buffer, (start + whole) as u64, &last);
        }
    }

    /// Brings what a shader has written back.
    pub fn fetch_buffer(&self, buffer: &Arc<Buffer>) {
        let Some(side) = buffer.side(Side::default) else { return };
        let Some((from, size)) = side.0.lock().own.as_ref().map(|o| (o.piece.buffer.clone(), o.size)) else {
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
        let mut copies = side.0.lock();
        copies.turns.clear();
        if let Some(own) = copies.own.as_mut() {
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
            if self.is_lost() {
                return None;
            }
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
