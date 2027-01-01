//! Puts the pictures of a screen on top of each other on the card.

use std::sync::{Arc, Weak};

use super::view::{self, Viewer};
use super::{Gpu, exit};
use crate::auto::of_device;
use crate::device::tools::Shown;
use crate::device::{Clear, Description, Device, Kind, Rect, Region, Target, Texture};
use crate::pixels::format::{Base, Format};
use crate::show::{Piece, Pixels, Place, Scene, Source};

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
    /// For a window of another size than the screen: the whole screen, and the same in the width of the window.
    stages: [Option<Arc<dyn Texture>>; 2],
}

impl Composer {
    pub fn new(gpu: &Arc<Gpu>) -> Self {
        Self { gpu: gpu.clone(), uploads: Vec::new(), scenes: 0, viewer: None, stages: [None, None] }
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
        let pictures: Vec<_> = scene.pieces.iter().map(|p| self.picture(p)).collect();
        self.uploads.retain(|u| u.seen + 8 > self.scenes);
        if (place.width, place.height) == (scene.width, scene.height) {
            self.stages = [None, None];
        } else if self.draw_scaled(scene, &pictures, target, place).is_some() {
            return;
        }
        self.put_together(scene, &pictures, target, place);
    }

    fn picture(&mut self, piece: &Piece) -> Option<Arc<dyn Texture>> {
        match &piece.source {
            Source::Card(frame) => Some(of_device(&frame.picture)),
            Source::Memory(pixels) => self.upload(pixels),
        }
    }

    /// A picture to draw into on the way to the window. None when the card has no memory for it.
    fn stage(&mut self, number: usize, size: (u32, u32)) -> Option<Arc<dyn Texture>> {
        let fits = |t: &Arc<dyn Texture>| (t.description().width, t.description().height) == size;
        let stage = self.stages[number].take().filter(fits);
        // Between both directions colors can lie a little below black and above white, which the second one needs.
        let format = [Format::Rgba8, Format::Rgba16Float][number];
        let stage = stage.or_else(|| view::picture(&self.gpu, format, size))?;
        self.stages[number] = Some(stage.clone());
        Some(stage)
    }

    /// Draws a scene in another size, first its width and then its height. None when the card has no memory for that.
    fn draw_scaled(
        &mut self,
        scene: &Scene,
        pictures: &[Option<Arc<dyn Texture>>],
        target: &Target,
        place: Place,
    ) -> Option<()> {
        // A picture that fills the screen alone needs no copy, and it can have more or fewer pixels than the screen.
        let alone = match (&scene.pieces[..], pictures) {
            ([piece], [Some(picture)]) if piece.fills(scene) => Some((corners_of(piece), picture.clone())),
            _ => None,
        };
        let ((from, opaque, size), whole) = match alone {
            Some(alone) => alone,
            None => {
                let size = (scene.width, scene.height);
                let whole = self.stage(0, size)?;
                let all = Place { left: 0, top: 0, width: size.0, height: size.1 };
                self.put_together(scene, pictures, &view::target_of(whole.clone(), Base::Rgb), all);
                (([0.0, 0.0, 1.0, 1.0], true, size), whole)
            }
        };
        let half = self.stage(1, (place.width, size.1))?;
        let (gpu, tools) = (&self.gpu, self.gpu.tools());
        let shown = Shown { picture: &whole, from, alpha: 1.0, opaque, smooth: false };
        let texels = size.0 as f32 / place.width as f32;
        let to = view::target_of(half.clone(), Base::Rgb);
        let all = Rect::new(0, 0, to.width as i32, to.height as i32);
        tools.scale(gpu, &to, &shown, [-1.0, -1.0, 1.0, 1.0], (false, texels), all);

        self.blacken(target);
        let shown = Shown { picture: &half, from: [0.0, 0.0, 1.0, 1.0], ..shown };
        let texels = size.1 as f32 / place.height as f32;
        let corners = corners(target, place, [0.0, 0.0, 1.0, 1.0]);
        tools.scale(gpu, target, &shown, corners, (true, texels), inside(place));
        Some(())
    }

    fn blacken(&self, target: &Target) {
        // For OpenGL everything here is upside down.
        let area = Rect::new(0, 0, target.width as i32, target.height as i32);
        let mut clear = Clear { area, ..Clear::default() };
        clear.colors[0] = Some(([0, 0, 0, 1.0f32.to_bits()], 15));
        self.gpu.clear(target, &clear);
    }

    /// Draws the pictures of a scene on top of each other.
    fn put_together(
        &self,
        scene: &Scene,
        pictures: &[Option<Arc<dyn Texture>>],
        target: &Target,
        place: Place,
    ) {
        self.blacken(target);
        let inside = inside(place);
        let scale = [place.width as f32 / scene.width as f32, place.height as f32 / scene.height as f32];
        for (piece, picture) in scene.pieces.iter().zip(pictures) {
            let (device, tools): (&dyn Device, _) = (&self.gpu, self.gpu.tools());
            if piece.dim > 0.0 {
                tools.darken(device, target, piece.dim.min(1.0), inside);
            }
            let Some(picture) = picture else { continue };
            let (from, opaque, own) = corners_of(piece);
            let (width, height) = (scene.width as f32, scene.height as f32);
            let (left, top, size) = (piece.x as f32, piece.y as f32, piece.size);
            let smooth = scale != [1.0, 1.0] || own != size;
            let (right, bottom) = (left + size.0 as f32, top + size.1 as f32);
            let part = [left / width, top / height, right / width, bottom / height];
            let corners = corners(target, place, part);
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

/// The corners of a piece in its picture, whether the picture has no transparent parts, and its size. The first row of OpenGL is the
/// lowest one.
fn corners_of(piece: &Piece) -> ([f32; 4], bool, (u32, u32)) {
    match &piece.source {
        Source::Card(f) => ([0.0, 1.0, 1.0, 0.0], f.opaque, (f.width, f.height)),
        Source::Memory(p) => ([0.0, 0.0, 1.0, 1.0], false, p.size()),
    }
}

/// A part of a place, whose corners count from 0 to 1, in a target whose corners count from -1 to 1.
fn corners(target: &Target, place: Place, [left, top, right, bottom]: [f32; 4]) -> [f32; 4] {
    let along = |start: u32, length: u32, part: f32, whole: u32| {
        (start as f32 + part * length as f32) / whole as f32 * 2.0 - 1.0
    };
    let x = |part| along(place.left, place.width, part, target.width);
    let y = |part| along(place.top, place.height, part, target.height);
    [x(left), y(top), x(right), y(bottom)]
}

fn inside(place: Place) -> Rect {
    Rect::new(place.left as i32, place.top as i32, place.width as i32, place.height as i32)
}
