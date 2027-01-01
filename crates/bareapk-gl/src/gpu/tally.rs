//! Counts the memory that cards have for this program.

use std::collections::HashMap;

use parking_lot::Mutex;

/// What pieces of this memory have in common.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Picture { format: wgpu::TextureFormat, size: wgpu::Extent3d, levels: u32, samples: u32 },
    Buffer,
}

/// How many pieces there are of a kind, and their bytes.
static ALL: Mutex<Option<HashMap<Kind, (u64, u64)>>> = Mutex::new(None);

/// A piece of this memory. It counts until this is dropped.
pub struct Counted(Option<(Kind, u64)>);

impl Counted {
    fn new(kind: Kind, bytes: u64) -> Self {
        let mut all = ALL.lock();
        let (count, sum) = all.get_or_insert_default().entry(kind).or_default();
        (*count, *sum) = (*count + 1, *sum + bytes);
        Self(Some((kind, bytes)))
    }

    pub fn picture(texture: &wgpu::Texture) -> Self {
        let (format, size) = (texture.format(), texture.size());
        let (levels, samples) = (texture.mip_level_count(), texture.sample_count());
        Self::new(Kind::Picture { format, size, levels, samples }, bytes_of(texture))
    }

    pub fn buffer(buffer: &wgpu::Buffer) -> Self {
        Self::new(Kind::Buffer, buffer.size())
    }

    /// For a picture that belongs to the system.
    pub fn nothing() -> Self {
        Self(None)
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let Some((kind, bytes)) = self.0 else { return };
        let mut all = ALL.lock();
        let all = all.get_or_insert_default();
        let Some((count, sum)) = all.get_mut(&kind) else { return };
        (*count, *sum) = (*count - 1, *sum - bytes);
        if *count == 0 {
            all.remove(&kind);
        }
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

/// What the memory is used for and its bytes, the most first.
pub fn used() -> Vec<(String, u64)> {
    let name = |(kind, (count, bytes)): (&Kind, &(u64, u64))| {
        let name = match kind {
            Kind::Buffer => format!("{count} buffers"),
            Kind::Picture { format, size, levels, samples } => {
                let (width, height, layers) = (size.width, size.height, size.depth_or_array_layers);
                format!("{count} of {width}x{height}x{layers} {format:?}, {levels} levels, {samples} samples")
            }
        };
        (name, *bytes)
    };
    let mut all: Vec<_> = ALL.lock().iter().flatten().map(name).collect();
    all.sort_by_key(|(_, bytes)| std::cmp::Reverse(*bytes));
    all
}
