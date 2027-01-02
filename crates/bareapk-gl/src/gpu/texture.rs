//! Pictures in the memory of the card.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use parking_lot::Mutex;

use super::Gpu;
use super::exit::{self, Held};
use super::formats;
use super::tally::Counted;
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

/// What a picture without memory has to get when it is made.
enum Later {
    /// The depth and the stencil of the last clear.
    Waits(f32, u32),
    Made,
}

/// Memory of the card.
struct Made {
    texture: wgpu::Texture,
    _size: Counted,
}

impl From<wgpu::Texture> for Made {
    fn from(texture: wgpu::Texture) -> Self {
        let _size = Counted::picture(&texture);
        Self { texture, _size }
    }
}

pub struct CardTexture {
    me: Weak<CardTexture>,
    pub gpu: Arc<Gpu>,
    pub description: Description,
    /// A target has no memory until somebody uses it. Most apps with an interface only clear their depth, and some games make targets
    /// for effects that they have turned off.
    texture: Held<OnceLock<Made>>,
    later: Mutex<Later>,
    views: Held<Mutex<HashMap<Look, View>>>,
    /// The batch of commands that has used it last.
    pub used: AtomicU64,
}

/// Memory of the card for a picture.
fn make(gpu: &Gpu, d: &Description) -> wgpu::Texture {
    let format = formats::texture(d.format, gpu.card.features);
    let mut usage = wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC;
    usage |= wgpu::TextureUsages::TEXTURE_BINDING;
    let blocks = d.format.compressed().is_some();
    let can = |u| gpu.allows(format, u);
    if (d.target || d.format.has_depth() || !blocks) && can(wgpu::TextureUsages::RENDER_ATTACHMENT) {
        // Levels are made and pictures are copied by drawing.
        usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
    }
    if d.storage && can(wgpu::TextureUsages::STORAGE_BINDING) {
        usage |= wgpu::TextureUsages::STORAGE_BINDING;
    }
    // The same bytes, with the curve of sRGB or without it.
    let other = [match d.format {
        Format::Rgba8 => wgpu::TextureFormat::Rgba8UnormSrgb,
        format => formats::texture(format.linear(), gpu.card.features),
    }];
    let views = d.format == Format::Rgba8 || d.format.is_srgb();
    let views = views && !d.storage;
    let is_3d = d.kind == Kind::D3;
    gpu.card.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: d.width, height: d.height, depth_or_array_layers: d.depth },
        mip_level_count: d.levels,
        sample_count: d.samples,
        dimension: if is_3d { wgpu::TextureDimension::D3 } else { wgpu::TextureDimension::D2 },
        format,
        usage,
        view_formats: if views { &other } else { &[] },
        texture_binding_view_dimension: None,
    })
}

/// A size of the card's memory layout: rows start at multiples of this.
pub const ROW: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;

/// The largest target that gets its memory late. An app has to know at once when there is not enough for a larger one.
const LATE: u64 = 96 << 20;

impl CardTexture {
    pub fn new(gpu: &Arc<Gpu>, d: Description) -> Result<Arc<Self>, OutOfMemory> {
        let texels = u64::from(d.width) * u64::from(d.height) * u64::from(d.samples);
        let is_flat = (d.kind, d.depth, d.levels) == (Kind::D2, 1, 1);
        let waits = is_flat && d.target && !d.storage && texels * d.format.bytes() as u64 <= LATE;
        let texture = OnceLock::new();
        if !waits {
            let scope = gpu.card.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let _ = texture.set(make(gpu, &d).into());
            if super::start::wait_for(scope.pop()).is_some() {
                return Err(OutOfMemory);
            }
        }
        let later = if waits { Later::Waits(0.0, 0) } else { Later::Made };
        Ok(Self::with(gpu, d, texture, later))
    }

    fn with(gpu: &Arc<Gpu>, d: Description, texture: OnceLock<Made>, later: Later) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            gpu: gpu.clone(),
            description: d,
            texture: Held::new(texture),
            later: Mutex::new(later),
            views: Held::default(),
            used: AtomicU64::new(0),
        })
    }

    /// The picture of the card, which gets its memory now if it has none.
    pub fn texture(&self) -> &wgpu::Texture {
        let made = self.texture.get_or_init(|| {
            let mut later = self.later.lock();
            let made = make(&self.gpu, &self.description);
            if let Later::Waits(depth, stencil) = std::mem::replace(&mut *later, Later::Made)
                && (depth, stencil) != (0.0, 0)
            {
                self.start_with(&made, depth, stencil);
            }
            made.into()
        });
        &made.texture
    }

    /// Whether the picture has memory. It never gives it up again.
    pub fn is_made(&self) -> bool {
        matches!(*self.later.lock(), Later::Made)
    }

    /// Notes a clear of a picture without memory. False when it has some, and the card has to clear it.
    pub fn clear_later(&self, depth: Option<f32>, stencil: Option<u32>) -> bool {
        let mut later = self.later.lock();
        let Later::Waits(old_depth, old_stencil) = &mut *later else { return false };
        *old_depth = depth.unwrap_or(*old_depth);
        *old_stencil = stencil.unwrap_or(*old_stencil);
        true
    }

    /// Clears a new picture. No batch knows it yet, so this comes before the one that is collected now.
    fn start_with(&self, made: &wgpu::Texture, depth: f32, stencil: u32) {
        let format = self.description.format;
        let view = made.create_view(&wgpu::TextureViewDescriptor::default());
        let descriptor = wgpu::CommandEncoderDescriptor { label: None };
        let mut encoder = self.gpu.card.device.create_command_encoder(&descriptor);
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &view,
                depth_ops: format.has_depth().then_some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(depth),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: format.has_stencil().then_some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(stencil),
                    store: wgpu::StoreOp::Store,
                }),
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        }));
        self.gpu.card.queue.submit([encoder.finish()]);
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
        let made = Made { texture, _size: Counted::nothing() };
        Self::with(gpu, description, OnceLock::from(made), Later::Made)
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
            View { number: next_number(), view: self.texture().create_view(&descriptor) }
        };
        views.entry(look).or_insert_with(make).clone()
    }

    /// One layer of one level, to draw into it, with the curve of sRGB or without it.
    pub fn target(&self, level: u32, layer: u32, skip_srgb: bool) -> View {
        let is_3d = self.description.kind == Kind::D3;
        self.view(Look {
            dimension: if is_3d { wgpu::TextureViewDimension::D3 } else { wgpu::TextureViewDimension::D2 },
            first_level: level,
            levels: 1,
            first_layer: if is_3d { 0 } else { layer },
            layers: Some(1),
            order: Channel::PLAIN,
            aspect: Aspect::All,
            format: (skip_srgb && self.description.format.is_srgb())
                .then(|| formats::texture(self.description.format.linear(), self.gpu.card.features)),
        })
    }

    /// Bytes from one row of a region to the next, without gaps, and the number of rows. Compressed formats have rows of
    /// blocks.
    pub fn rows(&self, size: [u32; 3]) -> (u32, u32) {
        match self.description.format.compressed() {
            Some(c) => {
                let (w, h, bytes) = c.block();
                (size[0].div_ceil(w as u32) * bytes as u32, size[1].div_ceil(h as u32))
            }
            None => (size[0] * self.description.format.bytes() as u32, size[1]),
        }
    }

    /// The place of a region for a copy.
    pub fn place(&self, r: Region, aspect: wgpu::TextureAspect) -> wgpu::TexelCopyTextureInfo<'_> {
        wgpu::TexelCopyTextureInfo {
            texture: self.texture(),
            mip_level: r.level,
            origin: wgpu::Origin3d { x: r.at[0], y: r.at[1], z: r.at[2] },
            aspect,
        }
    }

    /// The size of a region for a copy. Blocks are always whole.
    pub fn extent(&self, r: Region) -> wgpu::Extent3d {
        let [mut width, mut height, depth_or_array_layers] = r.size;
        if let Some(c) = self.description.format.compressed() {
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
    let any: &dyn std::any::Any = &**texture;
    any.downcast_ref()
}
