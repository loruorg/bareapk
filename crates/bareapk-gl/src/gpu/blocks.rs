//! Blocks of uniforms and of storage for a draw. An app can put one at a place in its buffer that the card does not take.

use super::Gpu;
use super::stream::USAGES;
use super::texture::next_number;
use super::work::{Place, Work};
use crate::device::Range;

/// A block that is in a buffer of its own for a draw.
pub(super) struct Away {
    from: wgpu::Buffer,
    to: Place,
    size: u64,
}

impl Gpu {
    /// Bytes of a block for shaders. A block without enough bytes gets zeros behind them. One at a place that the card does not
    /// take is copied.
    pub(super) fn block(&self, work: &mut Work, range: &Range, size: u32) -> Option<Place> {
        if let Some(buffer) = &range.buffer
            && range.size >= u64::from(size)
            && range.offset.is_multiple_of(self.card.alignments[0])
        {
            let mut place = self.place(work, buffer, false)?;
            place.offset += range.offset;
            return Some(place);
        }
        let mut bytes = vec![0u8; size as usize];
        if let Some(buffer) = &range.buffer {
            let own = buffer.read();
            let start = (range.offset as usize).min(own.len());
            let part = &own.bytes()[start..(start + range.size as usize).min(own.len())];
            bytes[..part.len()].copy_from_slice(part);
        }
        Some(work.stream.put(self, &bytes, 256))
    }

    /// Bytes that shaders read and write. Those at a place that the card does not take are in a buffer of their own during the draw.
    pub(super) fn store(
        &self,
        work: &mut Work,
        range: &Range,
        write: bool,
    ) -> Option<(Place, u64, Option<Away>)> {
        let Some(buffer) = &range.buffer else {
            let place = work.stream.put(self, &[0; 256], 256);
            return Some((place, 256, None));
        };
        let mut place = self.place(work, buffer, true)?;
        place.offset += range.offset;
        if write {
            buffer.write().stale = true;
        }
        let size = range.size.next_multiple_of(4).max(4);
        if place.offset.is_multiple_of(self.card.alignments[1]) {
            return Some((place, size, None));
        }
        let size = size.min(place.buffer.size() - place.offset);
        let made = self.card.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: USAGES,
            mapped_at_creation: false,
        });
        work.encoder(self).copy_buffer_to_buffer(&place.buffer, place.offset, &made, 0, size);
        let own = Place { buffer: made.clone(), number: next_number(), offset: 0 };
        Some((own, size, write.then_some(Away { from: made, to: place, size })))
    }

    /// Brings what shaders have written back to the buffers of the app.
    pub(super) fn bring_home(&self, work: &mut Work, away: &mut Vec<Away>) {
        for Away { from, to, size } in away.drain(..) {
            work.encoder(self).copy_buffer_to_buffer(&from, 0, &to.buffer, to.offset, size);
        }
    }
}
