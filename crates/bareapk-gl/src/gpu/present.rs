//! Shows pictures in a window of the host, without a copy to the memory of the processor.

use std::sync::Arc;

use super::Gpu;
use super::compose::Composer;
use super::exit::{self, Held};
use super::texture::CardTexture;
use crate::device::{Attachment, Target, Texture, next_target_number};
use crate::pixels::format::Base;
use crate::show::{Place, Scene};

/// The inside of a window.
pub struct Presenter {
    gpu: Arc<Gpu>,
    surface: Held<wgpu::Surface<'static>>,
    config: wgpu::SurfaceConfiguration,
    ready: bool,
    composer: Composer,
}

impl Presenter {
    /// Takes a window. On macOS this has to happen on its main thread. The error is a text for the log.
    pub fn new(gpu: &Arc<Gpu>, window: impl Into<wgpu::SurfaceTarget<'static>>) -> Result<Self, String> {
        let _open = exit::enter();
        let surface = gpu.card.instance.create_surface(window).map_err(|e| e.to_string())?;
        let can = surface.get_capabilities(&gpu.card.adapter);
        let wanted = [wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureFormat::Bgra8Unorm];
        let format = wanted.into_iter().find(|f| can.formats.contains(f));
        let format = format.ok_or("the graphics card cannot show pictures in this window")?;
        // The app waits for the screen by itself, so nothing else has to.
        let modes = [wgpu::PresentMode::Mailbox, wgpu::PresentMode::Immediate];
        let mode = modes.into_iter().find(|m| can.present_modes.contains(m));
        // Windows shows each picture that waits in the line of a window, also with these modes. A line that has become longer once
        // stays so, because the app draws one picture for each refresh, and then all of them come late.
        let is_windows = gpu.card.adapter.get_info().backend == wgpu::Backend::Dx12;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: 1,
            height: 1,
            present_mode: mode.unwrap_or(wgpu::PresentMode::Fifo),
            desired_maximum_frame_latency: if is_windows { 1 } else { 2 },
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: Vec::new(),
        };
        Ok(Self {
            gpu: gpu.clone(),
            surface: Held::new(surface),
            config,
            ready: false,
            composer: Composer::new(gpu),
        })
    }

    /// Whether it can show pictures of this card.
    pub fn is_on(&self, gpu: &Arc<Gpu>) -> bool {
        Arc::ptr_eq(&self.gpu, gpu)
    }

    /// The next picture of the window. None when it cannot be seen.
    fn next(&mut self, (width, height): (u32, u32)) -> Result<Option<wgpu::SurfaceTexture>, String> {
        let most = self.gpu.card.device.limits().max_texture_dimension_2d;
        let size = (width.min(most), height.min(most));
        for _ in 0..3 {
            if !self.ready || (self.config.width, self.config.height) != size {
                (self.config.width, self.config.height) = size;
                self.surface.configure(&self.gpu.card.device, &self.config);
                self.ready = true;
            }
            match self.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(t) => return Ok(Some(t)),
                wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                    // This one is still good. The next one gets the new settings.
                    self.ready = false;
                    return Ok(Some(t));
                }
                wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                    return Ok(None);
                }
                wgpu::CurrentSurfaceTexture::Outdated => self.ready = false,
                wgpu::CurrentSurfaceTexture::Lost => return Err("the window has lost its picture".into()),
                wgpu::CurrentSurfaceTexture::Validation => return Err("the window refuses a picture".into()),
            }
        }
        Ok(None)
    }

    /// Shows a scene at a place of a window with this size. The rest of the window is black.
    pub fn show(&mut self, scene: &Scene, place: Place, window: (u32, u32)) -> Result<(), String> {
        let _open = exit::enter();
        if window.0 == 0 || window.1 == 0 || scene.width == 0 || scene.height == 0 {
            return Ok(());
        }
        let Some(next) = self.next(window)? else { return Ok(()) };
        let texture: Arc<dyn Texture> = CardTexture::of_window(&self.gpu, next.texture.clone());
        let target = Target {
            colors: vec![Some(Attachment { texture, level: 0, layer: 0, layers: 1, base: Base::Rgb })],
            width: next.texture.width(),
            height: next.texture.height(),
            samples: 1,
            number: next_target_number(),
            ..Target::default()
        };
        self.composer.draw(scene, &target, place);
        self.gpu.send();
        self.gpu.card.queue.present(next);
        Ok(())
    }
}
