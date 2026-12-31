//! Pictures of windows for the processor. The card turns them, so their pixels are read where the card has put them.

use std::sync::Arc;

use super::Gpu;
use super::exit::Held;
use super::texture::{ROW, own};
use crate::device::tools::Shown;
use crate::device::{
    Attachment, Clear, Description, Device, Kind, Rect, Region, Target, Texture, next_target_number,
};
use crate::pixels::format::{Base, Format};

/// A picture with the highest row first, and a buffer that the processor can read.
pub struct Viewer {
    size: (u32, u32),
    turned: Arc<dyn Texture>,
    buffer: Held<wgpu::Buffer>,
}

impl Viewer {
    pub fn new(gpu: &Arc<Gpu>, (width, height): (u32, u32)) -> Option<Self> {
        let (depth, levels, samples) = (1, 1, 1);
        let (target, storage) = (true, false);
        let (kind, format) = (Kind::D2, Format::Rgba8);
        let d = Description { kind, format, width, height, depth, levels, samples, target, storage };
        let buffer = gpu.card.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from((width * 4).next_multiple_of(ROW)) * u64::from(height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Some(Self { size: (width, height), turned: gpu.texture(d).ok()?, buffer: Held::new(buffer) })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The picture as something to draw into.
    pub fn target(&self, transparent: bool) -> Target {
        let base = if transparent { Base::Rgba } else { Base::Rgb };
        Target {
            colors: vec![Some(Attachment {
                texture: self.turned.clone(),
                level: 0,
                layer: 0,
                layers: 1,
                base,
            })],
            width: self.size.0,
            height: self.size.1,
            samples: 1,
            number: next_target_number(),
            ..Target::default()
        }
    }

    /// Waits for the picture and shows its pixels, with the bytes from one row to the next.
    pub fn read(&self, gpu: &Gpu, see: &mut dyn FnMut(&[u8], usize)) {
        let Some(turned) = own(&self.turned) else { return };
        let (width, height) = self.size;
        let stride = (width * 4).next_multiple_of(ROW);
        let layout = wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride),
            rows_per_image: Some(height),
        };
        let region = Region { level: 0, at: [0; 3], size: [width, height, 1] };
        {
            let mut work = gpu.work.lock();
            let to = wgpu::TexelCopyBufferInfo { buffer: &self.buffer, layout };
            let from = turned.place(region, wgpu::TextureAspect::All);
            work.encoder(gpu).copy_texture_to_buffer(from, to, turned.extent(region));
            work.send(gpu);
        }
        let size = u64::from(stride) * u64::from(height);
        gpu.with_mapped(&self.buffer, size, &mut |bytes| see(bytes, stride as usize));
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
