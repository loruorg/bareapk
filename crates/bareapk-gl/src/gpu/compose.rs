//! Puts the pictures of a screen on top of each other on the card.

use std::sync::{Arc, Weak};

use super::view::Viewer;
use super::{Gpu, exit};
use crate::auto::of_device;
use crate::device::tools::Shown;
use crate::device::{Clear, Description, Device, Kind, Rect, Region, Target, Texture};
use crate::pixels::format::Format;
use crate::show::{Pixels, Place, Scene, Source};

/// A copy of a picture on the card.
struct Upload {
    /// The picture belongs to somebody else.
    picture: Weak<dyn Pixels>,
    version: u64,
    texture: Arc<dyn Texture>,
    /// The number of the scene that has shown it last.
    seen: u64,
}

/// Draws scenes. It keeps copies of the pictures that came from memory, because most of them stay for many scenes.
pub struct Composer {
    gpu: Arc<Gpu>,
    uploads: Vec<Upload>,
    scenes: u64,
    viewer: Option<Viewer>,
}

impl Composer {
    pub fn new(gpu: &Arc<Gpu>) -> Self {
        Self { gpu: gpu.clone(), uploads: Vec::new(), scenes: 0, viewer: None }
    }

    /// Whether frames of this card can be shown.
    pub fn is_on(&self, gpu: &Arc<Gpu>) -> bool {
        Arc::ptr_eq(&self.gpu, gpu)
    }

    fn upload(&mut self, picture: &Arc<dyn Pixels>) -> Option<Arc<dyn Texture>> {
        let (scene, version) = (self.scenes, picture.version());
        let (width, height) = picture.size();
        let write = |to: &Arc<dyn Texture>| {
            let region = Region { level: 0, at: [0; 3], size: [width, height, 1] };
            picture.see(&mut |bytes| to.write(region, bytes));
        };
        let same = |u: &&mut Upload| std::ptr::addr_eq(u.picture.as_ptr(), Arc::as_ptr(picture));
        if let Some(known) = self.uploads.iter_mut().find(same) {
            known.seen = scene;
            if std::mem::replace(&mut known.version, version) != version {
                write(&known.texture);
            }
            return Some(known.texture.clone());
        }
        // The memory of a picture that nobody shows any more.
        let is_free = |u: &Upload| {
            let d = u.texture.description();
            u.seen + 1 < scene && (d.width, d.height) == (width, height)
        };
        let texture = match self.uploads.iter().position(is_free) {
            Some(i) => self.uploads.swap_remove(i).texture,
            None => {
                let (depth, levels, samples) = (1, 1, 1);
                let (target, storage) = (false, false);
                let (kind, format) = (Kind::D2, Format::Rgba8);
                let d = Description { kind, format, width, height, depth, levels, samples, target, storage };
                self.gpu.texture(d).ok()?
            }
        };
        write(&texture);
        let picture = Arc::downgrade(picture);
        self.uploads.push(Upload { picture, version, texture: texture.clone(), seen: scene });
        Some(texture)
    }

    /// Draws a scene at a place of a target. The rest of the target gets black. The first row of the target is the highest one.
    pub fn draw(&mut self, scene: &Scene, target: &Target, place: Place) {
        self.scenes += 1;
        let pictures: Vec<_> = scene
            .pieces
            .iter()
            .map(|p| match &p.source {
                Source::Card(frame) => Some(of_device(&frame.picture)),
                Source::Memory(pixels) => self.upload(pixels),
            })
            .collect();
        self.uploads.retain(|u| u.seen + 8 > self.scenes);
        let (width, height) = (target.width, target.height);
        // For OpenGL everything here is upside down.
        let mut clear = Clear { area: Rect::new(0, 0, width as i32, height as i32), ..Clear::default() };
        clear.colors[0] = Some(([0, 0, 0, 1.0f32.to_bits()], 15));
        self.gpu.clear(target, &clear);
        let inside = Rect::new(place.left as i32, place.top as i32, place.width as i32, place.height as i32);
        let scale = [place.width as f32 / scene.width as f32, place.height as f32 / scene.height as f32];
        for (piece, picture) in scene.pieces.iter().zip(&pictures) {
            let (device, tools): (&dyn Device, _) = (&self.gpu, self.gpu.tools());
            if piece.dim > 0.0 {
                tools.darken(device, target, piece.dim.min(1.0), inside);
            }
            let Some(picture) = picture else { continue };
            let (from, opaque, own) = match &piece.source {
                Source::Card(f) => ([0.0, 1.0, 1.0, 0.0], f.opaque, (f.width, f.height)),
                Source::Memory(p) => ([0.0, 0.0, 1.0, 1.0], false, p.size()),
            };
            let x = |v: f32| (place.left as f32 + v * scale[0]) / width as f32 * 2.0 - 1.0;
            let y = |v: f32| (place.top as f32 + v * scale[1]) / height as f32 * 2.0 - 1.0;
            let (left, top, size) = (piece.x as f32, piece.y as f32, piece.size);
            let smooth = scale != [1.0, 1.0] || own != size;
            let corners = [x(left), y(top), x(left + size.0 as f32), y(top + size.1 as f32)];
            let shown = Shown { picture, from, alpha: piece.alpha.clamp(0.0, 1.0), opaque, smooth };
            tools.show(device, target, &shown, corners, inside);
        }
    }

    /// Draws a scene in its own size and shows its pixels, with the bytes from one row to the next.
    pub fn look(&mut self, scene: &Scene, see: &mut dyn FnMut(&[u8], usize)) {
        let _open = exit::enter();
        let size = (scene.width, scene.height);
        if size.0 == 0 || size.1 == 0 {
            return;
        }
        if self.viewer.as_ref().is_none_or(|v| v.size() != size) {
            self.viewer = Viewer::new(&self.gpu, size);
        }
        let Some(viewer) = self.viewer.take() else { return };
        self.draw(scene, &viewer.target(false), Place { left: 0, top: 0, width: size.0, height: size.1 });
        viewer.read(&self.gpu, see);
        self.viewer = Some(viewer);
    }
}
