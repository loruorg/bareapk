//! The back end for graphics cards, over `wgpu`: Metal, Direct3D 12 and Vulkan.

mod bind;
mod blocks;
mod buffers;
mod compose;
mod copy;
mod counter;
mod draw;
mod formats;
mod present;
mod program;
mod start;
mod stream;
mod tally;
mod texture;
mod turns;
mod vertices;
mod view;
mod work;

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use parking_lot::Mutex;

pub use self::compose::Composer;
pub use self::present::Presenter;
use self::start::Card;
pub use self::tally::used;
use self::texture::{CardTexture, next_number};
use self::work::{Deep, Start, Work};
use crate::alive::Alive;
use crate::auto::of_device;
use crate::device::tools::Tools;
use crate::device::{
    Blit, Buffer, Clear, Counter, Description, Device, Dispatch, Draw, Fence, Kind, OutOfMemory, Program,
    SamplerState, Target, Texture,
};
use crate::glsl::link::Linked;
use crate::glsl::types::{Dim, Sampler, Scalar};
use crate::pixels::format::{Class, Compressed, Format};
use bareapk_mem::exit::{self, Held};

/// A sampler, with the one thing that the shader decides.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SamplerKey {
    state: SamplerState,
    shadow: bool,
}

pub struct Gpu {
    me: Weak<Gpu>,
    card: Held<Card>,
    work: Held<Mutex<Work>>,
    tools: Mutex<Arc<Tools>>,
    samplers: Held<Mutex<HashMap<SamplerKey, (u64, wgpu::Sampler)>>>,
    /// Black pictures for textures that are not complete.
    blacks: Mutex<HashMap<Sampler, Option<Arc<CardTexture>>>>,
    usages: Mutex<HashMap<wgpu::TextureFormat, wgpu::TextureUsages>>,
    /// Memory for pictures on their way to the processor.
    viewer: Mutex<Option<view::Viewer>>,
    /// Those with a copy in the memory of the card.
    buffers: Mutex<Alive<Buffer>>,
}

/// The graphics card that has a picture in its memory. None for a picture of another back end.
pub fn card_of(texture: &Arc<dyn Texture>) -> Option<Arc<Gpu>> {
    texture::own(&of_device(texture)).map(|t| t.gpu.clone())
}

/// Opens the graphics card. None when there is none. `wish` names a system: `vulkan`, `dx12` or `metal`.
pub fn open(wish: Option<&str>) -> Option<Arc<Gpu>> {
    let _open = exit::enter();
    Some(with(start::open(wish)?))
}

fn with(card: Card) -> Arc<Gpu> {
    Arc::new_cyclic(|me| Gpu {
        me: me.clone(),
        card: Held::new(card),
        work: Held::new(Mutex::new(Work::new())),
        tools: Mutex::default(),
        samplers: Held::default(),
        blacks: Mutex::default(),
        usages: Mutex::default(),
        viewer: Mutex::default(),
        buffers: Mutex::default(),
    })
}

impl Gpu {
    fn tools(&self) -> Arc<Tools> {
        self.tools.lock().clone()
    }

    /// Whether the card can use a format in this way.
    fn allows(&self, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> bool {
        let known = |f: &wgpu::TextureFormat| {
            if self.card.features.contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES) {
                self.card.adapter.get_texture_format_features(*f).allowed_usages
            } else {
                f.guaranteed_format_features(self.card.features).allowed_usages
            }
        };
        self.usages.lock().entry(format).or_insert_with_key(known).contains(usage)
    }

    fn sampler(&self, key: SamplerKey) -> (u64, wgpu::Sampler) {
        let make = |key: &SamplerKey| {
            let s = &key.state;
            let border = self.card.features.contains(wgpu::Features::ADDRESS_MODE_CLAMP_TO_BORDER);
            let [u, v, w] = s.wrap.map(|w| formats::wrap(w, border));
            let mut lod = s.lod.map(|b| f32::from_bits(b).clamp(0.0, 32.0));
            if s.levels.is_none() {
                // The first level only, but a number above 0 still means that the picture becomes smaller.
                lod = lod.map(|v| if v > 0.0 { 0.25 } else { 0.0 });
            }
            let color = s.border.map(f32::from_bits);
            let opaque = color[3] > 0.5;
            let white = color[0] > 0.5;
            // OpenGL allows a ratio with each filter. A card has it only when everything is smooth.
            let smooth = formats::filter(s.magnify) == wgpu::FilterMode::Linear
                && formats::filter(s.minify) == wgpu::FilterMode::Linear
                && s.levels == Some(crate::device::Filter::Linear);
            let sampler = self.card.device.create_sampler(&wgpu::SamplerDescriptor {
                label: None,
                address_mode_u: u,
                address_mode_v: v,
                address_mode_w: w,
                mag_filter: formats::filter(s.magnify),
                min_filter: formats::filter(s.minify),
                mipmap_filter: match s.levels {
                    Some(crate::device::Filter::Linear) => wgpu::MipmapFilterMode::Linear,
                    _ => wgpu::MipmapFilterMode::Nearest,
                },
                lod_min_clamp: lod[0],
                lod_max_clamp: lod[1].max(lod[0]),
                compare: key
                    .shadow
                    .then(|| formats::compare(s.compare.unwrap_or(crate::device::Compare::LessEqual))),
                anisotropy_clamp: if smooth { s.anisotropy.max(1).into() } else { 1 },
                border_color: border.then_some(match (opaque, white) {
                    (false, _) => wgpu::SamplerBorderColor::TransparentBlack,
                    (true, false) => wgpu::SamplerBorderColor::OpaqueBlack,
                    (true, true) => wgpu::SamplerBorderColor::OpaqueWhite,
                }),
            });
            (next_number(), sampler)
        };
        self.samplers.lock().entry(key).or_insert_with_key(make).clone()
    }

    /// A picture with one black texel, whose alpha is 1.
    fn black(self: &Arc<Self>, s: &Sampler) -> Option<Arc<CardTexture>> {
        if let Some(known) = self.blacks.lock().get(s) {
            return known.clone();
        }
        let format = match s.scalar {
            Scalar::Int => Format::Rgba8Sint,
            Scalar::Uint => Format::Rgba8Uint,
            _ if s.shadow => Format::Depth16,
            _ => Format::Rgba8,
        };
        let (kind, depth) = match (s.dim, s.array) {
            (Dim::D3, _) => (Kind::D3, 1),
            (Dim::Cube, false) => (Kind::Cube, 6),
            (Dim::Cube, true) => (Kind::CubeArray, 6),
            (Dim::D2, true) => (Kind::D2Array, 1),
            _ => (Kind::D2, 1),
        };
        let samples = if s.multisample { crate::limits::SAMPLES as u32 } else { 1 };
        let target = s.multisample;
        let (levels, storage) = (1, false);
        let d = Description { kind, format, width: 1, height: 1, depth, levels, samples, target, storage };
        let made = CardTexture::new(self, d).ok();
        if let Some(t) = made.as_ref().filter(|_| samples == 1) {
            let texel: &[u8] = match format.class() {
                Class::Depth => &[0, 0],
                Class::Float => &[0, 0, 0, 255],
                _ => &[0, 0, 0, 1],
            };
            let region = crate::device::Region { level: 0, at: [0; 3], size: [1, 1, depth] };
            self.fill_new(t, region, &texel.repeat(depth as usize));
        }
        self.blacks.lock().insert(*s, made.clone());
        made
    }

    /// Keeps a text about a fault for the log.
    fn note(&self, text: String) {
        let mut errors = self.card.errors.lock();
        if errors.len() < start::ERRORS && !self.is_lost() {
            errors.push(text);
        }
    }

    pub fn is_lost(&self) -> bool {
        self.card.lost.load(Ordering::Acquire)
    }

    /// Takes the card away, as a driver does that starts again. For tests.
    #[doc(hidden)]
    pub fn lose(&self) {
        let _open = exit::enter();
        self.card.device.destroy();
        let _ = self.card.device.poll(wgpu::PollType::Poll);
    }

    /// Starts all commands that wait.
    pub fn send(&self) -> u64 {
        self.work.lock().send(self)
    }
}

/// A batch that the card may still work on.
struct CardFence {
    gpu: Arc<Gpu>,
    batch: u64,
}

impl Fence for CardFence {
    fn wait(&self, nanos: u64) -> bool {
        let _open = exit::enter();
        let work = self.gpu.work.lock();
        if work.batch <= self.batch {
            // The batch has not started.
            drop(work);
            if nanos == 0 {
                return false;
            }
            self.gpu.send();
            return self.wait(nanos);
        }
        work.wait(&self.gpu, self.batch, Some(Duration::from_nanos(nanos.min(1 << 60))))
    }
}

impl Device for Arc<Gpu> {
    fn name(&self) -> String {
        let system = match self.card.info.backend {
            wgpu::Backend::Metal => "Metal",
            wgpu::Backend::Dx12 => "Direct3D 12",
            wgpu::Backend::Vulkan => "Vulkan",
            _ => "wgpu",
        };
        format!("BareAPK ({}, {system})", self.card.info.name)
    }

    fn keeps(&self, format: Compressed, kind: Kind) -> bool {
        kind != Kind::D3 && formats::feature(format).is_some_and(|f| self.card.features.contains(f))
    }

    fn texture(&self, d: Description) -> Result<Arc<dyn Texture>, OutOfMemory> {
        let _open = exit::enter();
        Ok(CardTexture::new(self, d)?)
    }

    fn program(&self, linked: Arc<Linked>) -> Result<Arc<dyn Program>, String> {
        let _open = exit::enter();
        Ok(Arc::new(program::CardProgram::new(self, linked)?))
    }

    fn clear(&self, target: &Target, clear: &Clear) {
        let _open = exit::enter();
        let whole = clear.area == crate::device::Rect::new(0, 0, target.width as i32, target.height as i32);
        let full = clear.colors.iter().enumerate().all(|(i, c)| {
            let base = target.colors.get(i).and_then(|a| a.as_ref()).map(|a| a.base);
            c.is_none_or(|(_, mask)| {
                mask == 15 || (mask & 7 == 7 && base == Some(crate::pixels::format::Base::Rgb))
            })
        }) && clear.stencil.is_none_or(|s| s.1 == 255);
        // The depth and the stencil of a picture are cleared together, or not at all, when one of them has no attachment.
        if !whole || !full {
            return self.tools().clear(self, target, clear);
        }
        let mut start =
            Start { depth: clear.depth, stencil: clear.stencil.map(|s| s.0.into()), ..Start::default() };
        for (i, color) in clear.colors.iter().enumerate() {
            let (Some((bits, _)), Some(a)) = (color, target.colors.get(i).and_then(|a| a.as_ref())) else {
                continue;
            };
            let class = a.texture.description().format.class();
            let mut v = bits.map(|b| match class {
                Class::Int => f64::from(b as i32),
                Class::Uint => f64::from(b),
                _ => f64::from(f32::from_bits(b)),
            });
            if a.base == crate::pixels::format::Base::Rgb {
                v[3] = 1.0;
            }
            start.colors[i] = Some(wgpu::Color { r: v[0], g: v[1], b: v[2], a: v[3] });
        }
        let deep = target.deep().and_then(|a| texture::own(&a.texture));
        if deep.is_some_and(|t| t.clear_later(start.depth, start.stencil)) {
            (start.depth, start.stencil) = (None, None);
            if start.colors.iter().all(Option::is_none) {
                return;
            }
        }
        let deep = if deep.is_some_and(CardTexture::is_made) { Deep::Change } else { Deep::Apart };
        self.work.lock().pass(self, target, Some(&start), None, deep);
    }

    fn draw(&self, draw: &Draw<'_>) -> Result<(), String> {
        let _open = exit::enter();
        self.run_draw(draw)
    }

    fn dispatch(&self, dispatch: &Dispatch<'_>) -> Result<(), String> {
        let _open = exit::enter();
        self.run_dispatch(dispatch)
    }

    fn blit(&self, blit: &Blit<'_>) {
        let _open = exit::enter();
        self.tools().blit(self, blit);
    }

    fn counter(&self) -> Arc<dyn Counter> {
        let _open = exit::enter();
        Arc::new(counter::CardCounter::new(self.clone()))
    }

    fn fetch(&self, buffer: &Arc<Buffer>) {
        let _open = exit::enter();
        self.fetch_buffer(buffer);
    }

    fn fence(&self) -> Arc<dyn Fence> {
        let _open = exit::enter();
        let work = self.work.lock();
        let batch = if work.encoder.is_some() || work.pass.is_some() { work.batch } else { work.batch - 1 };
        Arc::new(CardFence { gpu: self.clone(), batch })
    }

    fn flush(&self) {
        let _open = exit::enter();
        self.send();
    }

    fn rest(&self) {
        let _open = exit::enter();
        *self.viewer.lock() = None;
        let mut work = self.work.lock();
        if work.encoder.is_none() && work.pass.is_none() {
            work.stream = work::Stream::default();
        }
        // Buffers for data on its way to the card go when the card has it.
        let _ = self.card.device.poll(wgpu::PollType::Poll);
    }

    fn leave(&self) {
        let _open = exit::enter();
        self.finish();
        self.leave_buffers();
        // These have the card, and the card has them, so it would never go.
        self.blacks.lock().clear();
        *self.tools.lock() = Arc::default();
        self.rest();
    }

    fn take_errors(&self) -> Vec<String> {
        std::mem::take(&mut *self.card.errors.lock())
    }

    fn losses(&self) -> u32 {
        self.is_lost().into()
    }

    fn finish(&self) {
        let _open = exit::enter();
        let mut work = self.work.lock();
        let batch = work.send(self);
        work.wait(self, batch, None);
    }
}

#[cfg(test)]
mod tests;
