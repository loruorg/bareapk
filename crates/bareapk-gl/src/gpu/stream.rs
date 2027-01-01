//! Data that lives as long as a batch: vertices, indices, uniforms and texels on their way.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::Gpu;
use super::tally::Counted;
use super::texture::next_number;

/// Bytes of a buffer of the stream. Larger data gets one of its own.
pub const CHUNK: usize = 1 << 20;

/// Bytes behind the data in each buffer. With Metal, a vertex is only read when its whole stride lies in the buffer. The last
/// vertex of an app often ends before that. No stride is longer than this.
pub const TAIL: usize = if cfg!(target_vendor = "apple") { crate::limits::VERTEX_ATTRIB_STRIDE } else { 0 };

/// Buffers that stay for the next batches.
const KEPT: usize = 8;

/// Everything that the data of a batch can be used for.
pub const USAGES: wgpu::BufferUsages = wgpu::BufferUsages::COPY_DST
    .union(wgpu::BufferUsages::COPY_SRC)
    .union(wgpu::BufferUsages::VERTEX)
    .union(wgpu::BufferUsages::INDEX)
    .union(wgpu::BufferUsages::UNIFORM)
    .union(wgpu::BufferUsages::STORAGE);

struct Chunk {
    buffer: wgpu::Buffer,
    size: Counted,
    number: u64,
    data: Vec<u8>,
    used: usize,
}

/// A buffer that the processor can write when the card has read it.
struct Away {
    buffer: wgpu::Buffer,
    size: Counted,
    number: u64,
    is_back: Arc<AtomicBool>,
}

/// A place in a buffer of the card.
#[derive(Clone)]
pub struct Place {
    pub buffer: wgpu::Buffer,
    /// The number of the buffer.
    pub number: u64,
    pub offset: u64,
}

/// Memory for the data. A card that shares its memory reads what the processor has written. Another one gets a copy.
#[derive(Default)]
pub struct Stream {
    chunks: Vec<Chunk>,
    /// Buffers in shared memory, the oldest first.
    away: Vec<Away>,
    /// Memory of chunks that the card has, for the next ones.
    spare: Vec<Vec<u8>>,
    /// Other buffers that the processor wants back after this batch.
    retired: Vec<(wgpu::Buffer, Arc<AtomicBool>)>,
}

impl Stream {
    /// Room for some bytes. `align` is a power of two, and at least 4.
    pub fn room(&mut self, gpu: &Gpu, len: usize, align: usize) -> (&mut [u8], Place) {
        let fits = |c: &Chunk| c.used.next_multiple_of(align) + len + TAIL <= c.data.len();
        let at = self.chunks.iter().position(fits).unwrap_or_else(|| {
            let chunk = self.chunk(gpu, CHUNK.max(len.next_multiple_of(4) + TAIL));
            self.chunks.push(chunk);
            self.chunks.len() - 1
        });
        let chunk = &mut self.chunks[at];
        let start = chunk.used.next_multiple_of(align);
        chunk.used = (start + len).next_multiple_of(4);
        let place = Place { buffer: chunk.buffer.clone(), number: chunk.number, offset: start as u64 };
        (&mut chunk.data[start..start + len], place)
    }

    fn chunk(&mut self, gpu: &Gpu, size: usize) -> Chunk {
        let data = if size == CHUNK { self.spare.pop() } else { None };
        let data = data.unwrap_or_else(|| vec![0; size]);
        let back = self.away.iter().position(|a| size == CHUNK && a.is_back.load(Ordering::Acquire));
        if let Some(Away { buffer, size, number, .. }) = back.map(|i| self.away.remove(i)) {
            return Chunk { buffer, size, number, data, used: 0 };
        }
        let mut usage = USAGES;
        usage.set(wgpu::BufferUsages::MAP_WRITE, gpu.card.shares);
        let buffer = gpu.card.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: size as u64,
            usage,
            mapped_at_creation: gpu.card.shares,
        });
        Chunk { size: Counted::buffer(&buffer), buffer, number: next_number(), data, used: 0 }
    }

    pub fn put(&mut self, gpu: &Gpu, bytes: &[u8], align: usize) -> Place {
        let (to, place) = self.room(gpu, bytes.len(), align);
        to.copy_from_slice(bytes);
        place
    }

    /// Gives all data to the card, before the batch starts.
    pub fn send(&mut self, gpu: &Gpu) {
        if !gpu.card.shares {
            for c in self.chunks.iter_mut().filter(|c| c.used > 0) {
                gpu.card.queue.write_buffer(&c.buffer, 0, &c.data[..c.used.min(c.data.len())]);
                c.used = 0;
            }
            // Buffers for one large thing are rarely needed again.
            self.chunks.retain(|c| c.data.len() == CHUNK);
            self.chunks.truncate(KEPT);
            return;
        }
        for c in self.chunks.drain(..) {
            fill(gpu, &c.buffer, 0, &c.data[..c.used.min(c.data.len())]);
            if c.data.len() == CHUNK {
                let is_back = Arc::default();
                self.away.push(Away { buffer: c.buffer, size: c.size, number: c.number, is_back });
                self.spare.push(c.data);
            }
        }
        self.spare.truncate(2);
        let old = self.away.len().saturating_sub(KEPT);
        self.away.drain(..old);
    }

    /// Asks for the buffers of the batch that has started.
    pub fn sent(&mut self) {
        // The list has the only other hold on the mark of a buffer that nobody has asked for.
        for a in self.away.iter().filter(|a| Arc::strong_count(&a.is_back) == 1) {
            if a.is_back.load(Ordering::Acquire) {
                continue;
            }
            ask_back(&a.buffer, a.is_back.clone());
        }
        self.retired.drain(..).for_each(|(buffer, is_back)| ask_back(&buffer, is_back));
    }

    /// Asks for a buffer that the batch of now can still read. The mark says when the processor can write into it.
    pub fn retire(&mut self, buffer: wgpu::Buffer) -> Arc<AtomicBool> {
        let is_back = Arc::<AtomicBool>::default();
        self.retired.push((buffer, is_back.clone()));
        is_back
    }
}

fn ask_back(buffer: &wgpu::Buffer, is_back: Arc<AtomicBool>) {
    buffer.map_async(wgpu::MapMode::Write, .., move |r| is_back.store(r.is_ok(), Ordering::Release));
}

/// Writes into a buffer that belongs to the processor now, and gives it to the card. `at` is a multiple of 8.
pub fn fill(gpu: &Gpu, buffer: &wgpu::Buffer, at: usize, bytes: &[u8]) {
    // A part of the memory begins at a multiple of 8 and ends at one of 4.
    let (whole, rest) = bytes.split_at(bytes.len() & !7);
    let mut last = [0; 8];
    last[..rest.len()].copy_from_slice(rest);
    for (start, part) in [(at, whole), (at + whole.len(), &last[..rest.len().next_multiple_of(4)])] {
        if part.is_empty() {
            continue;
        }
        match buffer.get_mapped_range_mut(start as u64..(start + part.len()) as u64) {
            Ok(mut to) => to.copy_from_slice(part),
            Err(e) => gpu.note(format!("a buffer has lost {} bytes: {e}", part.len())),
        }
    }
    buffer.unmap();
}
