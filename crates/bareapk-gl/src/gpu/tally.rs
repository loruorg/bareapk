//! Counts the memory that cards have for this program.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static PICTURES: AtomicU64 = AtomicU64::new(0);
static BUFFERS: AtomicU64 = AtomicU64::new(0);

/// A piece of this memory. It counts until this is dropped.
pub struct Counted {
    kind: &'static AtomicU64,
    bytes: u64,
}

impl Counted {
    fn new(kind: &'static AtomicU64, bytes: u64) -> Self {
        kind.fetch_add(bytes, Relaxed);
        Self { kind, bytes }
    }

    pub fn picture(texture: &wgpu::Texture) -> Self {
        Self::new(&PICTURES, bytes_of(texture))
    }

    pub fn buffer(buffer: &wgpu::Buffer) -> Self {
        Self::new(&BUFFERS, buffer.size())
    }

    /// For a picture that belongs to the system.
    pub fn nothing() -> Self {
        Self::new(&PICTURES, 0)
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.kind.fetch_sub(self.bytes, Relaxed);
    }
}

/// The bytes of all levels, without what a driver adds.
fn bytes_of(texture: &wgpu::Texture) -> u64 {
    let (format, size) = (texture.format(), texture.size());
    let (wide, high) = format.block_dimensions();
    // Depth and stencil together have no size of their own.
    let block = u64::from(format.block_copy_size(None).unwrap_or(8));
    let level = |level: u32| {
        let size = size.mip_level_size(level, texture.dimension());
        let blocks = u64::from(size.width.div_ceil(wide)) * u64::from(size.height.div_ceil(high));
        blocks * block * u64::from(size.depth_or_array_layers)
    };
    (0..texture.mip_level_count()).map(level).sum::<u64>() * u64::from(texture.sample_count())
}

/// Bytes in pictures and in buffers.
pub fn used() -> (u64, u64) {
    (PICTURES.load(Relaxed), BUFFERS.load(Relaxed))
}
