//! Pictures in the memory of the card.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use parking_lot::Mutex;

use super::Gpu;
use super::exit::{self, Held};
use super::formats;
use crate::device::{Channel, Description, Kind, OutOfMemory, Region, Texture};
use crate::pixels::format::{Class, Format};

static NUMBERS: AtomicU64 = AtomicU64::new(1);

/// A number that no other object of the card has.
pub fn next_number() -> u64 {
    NUMBERS.fetch_add(1, Ordering::Relaxed)
}

/// What a part of a picture is used for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Look {
    pub dimension: wgpu::TextureViewDimension,
    pub first_level: u32,
    pub levels: u32,
    pub first_layer: u32,
    /// None for all that follow.
    pub layers: Option<u32>,
    pub order: [Channel; 4],
    pub aspect: Aspect,
    /// Another format for the same bytes.
    pub format: Option<wgpu::TextureFormat>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Aspect {
    All,
    Depth,
    Stencil,
}

/// A look at a picture, with its number.
#[derive(Clone)]
pub struct View {
    pub number: u64,
    pub view: wgpu::TextureView,
}

pub struct CardTexture {
    me: Weak<CardTexture>,
    pub gpu: Arc<Gpu>,
    pub description: Description,
    pub texture: Held<wgpu::Texture>,
    views: Held<Mutex<HashMap<Look, View>>>,
    /// The batch of commands that has used it last.
    pub used: AtomicU64,
}

/// A size of the card's memory layout: rows start at multiples of this.
pub const ROW: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;

impl CardTexture {
    pub fn new(gpu: &Arc<Gpu>, d: Description) -> Result<Arc<Self>, OutOfMemory> {
        let features = gpu.card.features;
        let format = formats::texture(d.format, features);
        let mut usage = wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC;
        usage |= wgpu::TextureUsages::TEXTURE_BINDING;
        let blocks = matches!(d.format, Format::Compressed(_));
        let can = |u| gpu.allows(format, u);
        if (d.target || d.format.has_depth() || !blocks) && can(wgpu::TextureUsages::RENDER_ATTACHMENT) {
            // Levels are made and pictures are copied by drawing.
            usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
        }
        if d.storage && can(wgpu::TextureUsages::STORAGE_BINDING) {
            usage |= wgpu::TextureUsages::STORAGE_BINDING;
        }
        let other = [match d.format {
            Format::Rgba8 => wgpu::TextureFormat::Rgba8UnormSrgb,
            _ => wgpu::TextureFormat::Rgba8Unorm,
        }];
        let views = matches!(d.format, Format::Rgba8 | Format::Srgba8) && !d.storage;
        let is_3d = d.kind == Kind::D3;
        let descriptor = wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: d.width, height: d.height, depth_or_array_layers: d.depth },
            mip_level_count: d.levels,
            sample_count: d.samples,
            dimension: if is_3d { wgpu::TextureDimension::D3 } else { wgpu::TextureDimension::D2 },
            format,
            usage,
            view_formats: if views { &other } else { &[] },
            texture_binding_view_dimension: None,
        };
        let scope = gpu.card.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let texture = gpu.card.device.create_texture(&descriptor);
        if super::start::wait_for(scope.pop()).is_some() {
            return Err(OutOfMemory);
        }
        let (views, used) = (Held::default(), AtomicU64::new(0));
        Ok(Arc::new_cyclic(|me| Self {
            me: me.clone(),
            gpu: gpu.clone(),
            description: d,
            texture: Held::new(texture),
            views,
            used,
        }))
    }

    /// The next picture of a window, which the system owns.
    pub fn of_window(gpu: &Arc<Gpu>, texture: wgpu::Texture) -> Arc<Self> {
        let description = Description {
            kind: Kind::D2,
            // The order of the colors in memory differs between systems, but no shader sees it.
            format: Format::Rgba8,
            width: texture.width(),
            height: texture.height(),
            depth: 1,
            levels: 1,
            samples: 1,
            target: true,
            storage: false,
        };
        let (views, used) = (Held::default(), AtomicU64::new(0));
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            gpu: gpu.clone(),
            description,
            texture: Held::new(texture),
            views,
            used,
        })
    }

    /// The picture as the interface has it.
    pub fn shared(&self) -> Option<Arc<dyn Texture>> {
        self.me.upgrade().map(|t| t as Arc<dyn Texture>)
    }

    /// The whole picture as shaders see it by default.
    pub fn look(&self) -> Look {
        let depth = self.description.format.class() == Class::Depth;
        Look {
            dimension: formats::view_dimension(self.description.kind),
            first_level: 0,
            levels: self.description.levels,
            first_layer: 0,
            layers: None,
            order: Channel::PLAIN,
            aspect: if depth { Aspect::Depth } else { Aspect::All },
            format: None,
        }
    }

    pub fn view(&self, look: Look) -> View {
        let mut views = self.views.lock();
        let make = || {
            let swizzle = if self.gpu.card.features.contains(wgpu::Features::TEXTURE_COMPONENT_SWIZZLE) {
                formats::swizzle(look.order)
            } else {
                wgpu::TextureComponentSwizzle::default()
            };
            let descriptor = wgpu::TextureViewDescriptor {
                label: None,
                format: look.format,
                dimension: Some(look.dimension),
                usage: None,
                aspect: match look.aspect {
                    Aspect::All => wgpu::TextureAspect::All,
                    Aspect::Depth => wgpu::TextureAspect::DepthOnly,
                    Aspect::Stencil => wgpu::TextureAspect::StencilOnly,
                },
                base_mip_level: look.first_level,
                mip_level_count: Some(look.levels),
                base_array_layer: look.first_layer,
                array_layer_count: look.layers,
                swizzle,
            };
            View { number: next_number(), view: self.texture.create_view(&descriptor) }
        };
        views.entry(look).or_insert_with(make).clone()
    }

    /// One layer of one level, to draw into it.
    pub fn target(&self, level: u32, layer: u32) -> View {
        let is_3d = self.description.kind == Kind::D3;
        self.view(Look {
            dimension: if is_3d { wgpu::TextureViewDimension::D3 } else { wgpu::TextureViewDimension::D2 },
            first_level: level,
            levels: 1,
            first_layer: if is_3d { 0 } else { layer },
            layers: Some(1),
            order: Channel::PLAIN,
            aspect: Aspect::All,
            format: None,
        })
    }

    /// Bytes from one row of a region to the next, without gaps, and the number of rows. Compressed formats have rows of
    /// blocks.
    pub fn rows(&self, size: [u32; 3]) -> (u32, u32) {
        match self.description.format {
            Format::Compressed(c) => {
                let (w, h, bytes) = c.block();
                (size[0].div_ceil(w as u32) * bytes as u32, size[1].div_ceil(h as u32))
            }
            f => (size[0] * f.bytes() as u32, size[1]),
        }
    }

    /// The place of a region for a copy.
    pub fn place(&self, r: Region, aspect: wgpu::TextureAspect) -> wgpu::TexelCopyTextureInfo<'_> {
        wgpu::TexelCopyTextureInfo {
            texture: &self.texture,
            mip_level: r.level,
            origin: wgpu::Origin3d { x: r.at[0], y: r.at[1], z: r.at[2] },
            aspect,
        }
    }

    /// The size of a region for a copy. Blocks are always whole.
    pub fn extent(&self, r: Region) -> wgpu::Extent3d {
        let [mut width, mut height, depth_or_array_layers] = r.size;
        if let Format::Compressed(c) = self.description.format {
            let (w, h, _) = c.block();
            (width, height) = (width.next_multiple_of(w as u32), height.next_multiple_of(h as u32));
        }
        wgpu::Extent3d { width, height, depth_or_array_layers }
    }

    /// Whether the region is a whole level with all layers.
    pub fn is_whole(&self, r: Region) -> bool {
        r.at == [0; 3] && r.size == self.description.size(r.level)
    }
}

impl Texture for CardTexture {
    fn description(&self) -> &Description {
        &self.description
    }

    fn write(&self, region: Region, data: &[u8]) {
        let _open = exit::enter();
        self.gpu.write_texture(self, region, data);
    }

    fn read(&self, region: Region) -> Vec<u8> {
        let _open = exit::enter();
        self.gpu.read_texture(self, region)
    }

    fn copy(&self, to: Region, from: &Arc<dyn Texture>, at: Region) {
        let _open = exit::enter();
        if let Some(from) = own(from) {
            self.gpu.copy_texture(self, to, from, at);
        }
    }

    fn look(&self, opaque: bool, see: &mut dyn FnMut(&[u8], usize)) {
        let _open = exit::enter();
        if let Some(own) = self.shared() {
            self.gpu.look(&own, opaque, see);
        }
    }

    fn make_levels(&self, first: u32, last: u32) {
        let _open = exit::enter();
        self.gpu.make_levels(self, first, last);
    }
}

/// The picture of this back end behind the interface.
pub fn own(texture: &Arc<dyn Texture>) -> Option<&CardTexture> {
    let any: &dyn std::any::Any = &**crate::soft::moved_texture(texture).unwrap_or(texture);
    any.downcast_ref()
}
