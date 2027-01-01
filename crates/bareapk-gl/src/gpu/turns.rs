//! Copies of a large buffer that take turns. The processor writes into one while the card still reads the others, so a change needs no
//! command. They are for a card that shares its memory.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::Gpu;
use super::stream::{Stream, USAGES, fill};
use super::tally::Counted;
use super::texture::next_number;
use crate::device::hull;

/// A larger buffer has one copy only, because more of them would need more memory than the commands.
pub const MOST: u64 = 8 << 20;

/// Copies that wait for their turn. The card works on two frames at most while the app makes the next one.
const KEPT: usize = 3;

/// A buffer of the card for one buffer of the app.
pub struct Piece {
    pub buffer: wgpu::Buffer,
    _size: Counted,
    pub number: u64,
}

impl Piece {
    pub fn new(buffer: wgpu::Buffer) -> Self {
        Self { _size: Counted::buffer(&buffer), buffer, number: next_number() }
    }

    /// One in shared memory with these bytes at its start.
    pub fn filled(gpu: &Gpu, size: u64, bytes: &[u8]) -> Self {
        let buffer = gpu.card.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: USAGES | wgpu::BufferUsages::MAP_WRITE,
            mapped_at_creation: true,
        });
        fill(gpu, &buffer, 0, bytes);
        Self::new(buffer)
    }
}

struct Turn {
    piece: Piece,
    /// The bytes that have changed since it was the newest one.
    lacks: Range<usize>,
    is_back: Arc<AtomicBool>,
}

/// The copies besides the newest one, the oldest first.
#[derive(Default)]
pub struct Turns(Vec<Turn>);

impl Turns {
    /// Notes that these bytes are other ones now.
    pub fn change(&mut self, bytes: &Range<usize>) {
        self.0.iter_mut().for_each(|t| t.lacks = hull(&t.lacks, bytes));
    }

    /// A copy that the card has given back, with the bytes of now.
    pub fn next(&mut self, gpu: &Gpu, bytes: &[u8]) -> Option<Piece> {
        let i = self.0.iter().position(|t| t.is_back.load(Ordering::Acquire))?;
        let Turn { piece, lacks, .. } = self.0.remove(i);
        let start = lacks.start & !7;
        let end = lacks.end.next_multiple_of(4).min(bytes.len());
        fill(gpu, &piece.buffer, start, &bytes[start.min(end)..end]);
        Some(piece)
    }

    /// Takes the copy that was the newest one. The card gives it back when it has done the batch that is collected now.
    pub fn add(&mut self, piece: Piece, lacks: Range<usize>, stream: &mut Stream) {
        let is_back = stream.retire(piece.buffer.clone());
        self.0.push(Turn { piece, lacks, is_back });
        if self.0.len() > KEPT {
            self.0.remove(0);
        }
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}
