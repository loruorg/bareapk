//! Pictures of windows for the processor. The card turns them, so their pixels are read where the card has put them.

use std::sync::Arc;

use super::Gpu;
use super::buffers::LEAST;
use super::exit::Held;
use super::tally::Counted;
use super::texture::{ROW, own};
use crate::device::tools::Shown;
use crate::device::{
    Attachment, Buffer, Clear, Description, Device, Kind, Range, Rect, Region, Target, Texture,
    next_target_number,
};
use crate::pixels::format::{Base, Format};

/// A picture with the highest row first, and a buffer that the processor can read.
pub struct Viewer {
    size: (u32, u32),
    turned: Arc<dyn Texture>,
    buffer: Held<wgpu::Buffer>,
    _size: Counted,
    /// For a card that shares its memory. Another one copies the picture.
    writer: Option<Writer>,
}

/// Writes the picture into the buffer with a draw.
struct Writer {
    /// What the shader knows of the buffer.
    bytes: Range,
    /// The draw needs a target, which gets nothing.
    target: Target,
}

pub(super) fn picture(
    gpu: &Arc<Gpu>,
    format: Format,
    (width, height): (u32, u32),
) -> Option<Arc<dyn Texture>> {
    let (kind, depth, levels, samples) = (Kind::D2, 1, 1, 1);
    let (target, storage) = (true, false);
    gpu.texture(Description { kind, format, width, height, depth, levels, samples, target, storage }).ok()
}

pub(super) fn target_of(texture: Arc<dyn Texture>, base: Base) -> Target {
    let (width, height) = (texture.description().width, texture.description().height);
    let color = Attachment { texture, level: 0, layer: 0, layers: 1, base };
    let number = next_target_number();
    Target { colors: vec![Some(color)], width, height, samples: 1, number, ..Target::default() }
}

impl Viewer {
    pub fn new(gpu: &Arc<Gpu>, (width, height): (u32, u32)) -> Option<Self> {
        let turned = picture(gpu, Format::Rgba8, (width, height))?;
        let mut usage = wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST;
        let row = if gpu.card.shares { width * 4 } else { (width * 4).next_multiple_of(ROW) };
        usage.set(wgpu::BufferUsages::STORAGE, gpu.card.shares);
        let size = (u64::from(row) * u64::from(height)).max(LEAST);
        let descriptor = wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false };
        let buffer = gpu.card.device.create_buffer(&descriptor);
        let writer = if gpu.card.shares { Some(Writer::new(gpu, (width, height), &buffer)?) } else { None };
        let _size = Counted::buffer(&buffer);
        Some(Self { size: (width, height), turned, buffer: Held::new(buffer), _size, writer })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The picture as something to draw into.
    pub fn target(&self, transparent: bool) -> Target {
        target_of(self.turned.clone(), if transparent { Base::Rgba } else { Base::Rgb })
    }

    /// Waits for the picture and shows its pixels, with the bytes from one row to the next.
    pub fn read(&self, gpu: &Arc<Gpu>, see: &mut dyn FnMut(&[u8], usize)) {
        let Some(turned) = own(&self.turned) else { return };
        let (width, height) = self.size;
        let stride = match &self.writer {
            Some(w) => {
                gpu.tools().pack(gpu, &w.target, &self.turned, &w.bytes);
                gpu.send();
                width * 4
            }
            None => {
                let stride = (width * 4).next_multiple_of(ROW);
                let layout = wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: Some(height),
                };
                let region = Region { level: 0, at: [0; 3], size: [width, height, 1] };
                let mut work = gpu.work.lock();
                let to = wgpu::TexelCopyBufferInfo { buffer: &self.buffer, layout };
                let from = turned.place(region, wgpu::TextureAspect::All);
                work.encoder(gpu).copy_texture_to_buffer(from, to, turned.extent(region));
                work.send(gpu);
                stride
            }
        };
        let size = u64::from(stride) * u64::from(height);
        gpu.with_mapped(&self.buffer, size, &mut |bytes| see(bytes, stride as usize));
    }
}

impl Writer {
    fn new(gpu: &Arc<Gpu>, (width, height): (u32, u32), buffer: &wgpu::Buffer) -> Option<Self> {
        let bytes = Arc::new(Buffer::default());
        if !bytes.allocate(buffer.size() as usize) {
            return None;
        }
        gpu.lend(&bytes, buffer.clone());
        let bytes = Range { buffer: Some(bytes), offset: 0, size: buffer.size() };
        let small = picture(gpu, Format::R8, (width.div_ceil(4), height.div_ceil(4)))?;
        Some(Self { bytes, target: target_of(small, Base::Red) })
    }
}

impl Gpu {
    /// Shows the pixels of a picture whose first row is the lowest one.
    pub fn look(
        self: &Arc<Self>,
        picture: &Arc<dyn Texture>,
        opaque: bool,
        see: &mut dyn FnMut(&[u8], usize),
    ) {
        let (width, height) = (picture.description().width, picture.description().height);
        let mut viewer = self.viewer.lock();
        if viewer.as_ref().is_none_or(|v| v.size != (width, height)) {
            *viewer = Viewer::new(self, (width, height));
        }
        let Some(v) = &*viewer else { return };
        let target = v.target(!opaque);
        let all = Rect::new(0, 0, width as i32, height as i32);
        let mut clear = Clear { area: all, ..Clear::default() };
        clear.colors[0] = Some(([0; 4], 15));
        self.clear(&target, &clear);
        let shown = Shown { picture, from: [0.0, 1.0, 1.0, 0.0], alpha: 1.0, opaque, smooth: false };
        self.tools().show(self, &target, &shown, [-1.0, -1.0, 1.0, 1.0], all);
        v.read(self, see);
    }
}
