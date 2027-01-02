//! Images and sync objects.

use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use super::constants as egl;
use super::{Done, Egl, Frame};
use crate::context::{Context, Image};
use crate::device::{
    Attachment, Blit, Clear, Description, Fence, Kind, Rect, Region, Target, Texture, next_target_number,
};
use crate::pixels::format::{Base, Format};

#[derive(Clone)]
pub(super) enum Sync {
    /// Work of the card.
    Fence(Arc<dyn Fence>),
    /// A sign that the app sets and takes back.
    Sign(Arc<Sign>),
}

impl Sync {
    fn wait(&self, nanos: u64) -> bool {
        match self {
            Self::Fence(fence) => fence.wait(nanos),
            Self::Sign(sign) => sign.wait(nanos),
        }
    }
}

#[derive(Default)]
pub(super) struct Sign {
    is_set: Mutex<bool>,
    changed: Condvar,
}

impl Sign {
    fn set(&self, on: bool) {
        *self.is_set.lock() = on;
        self.changed.notify_all();
    }

    fn wait(&self, nanos: u64) -> bool {
        let mut is_set = self.is_set.lock();
        // The largest number means that there is no end.
        let end = Instant::now().checked_add(Duration::from_nanos(nanos)).filter(|_| nanos != u64::MAX);
        while !*is_set {
            match end {
                Some(end) if self.changed.wait_until(&mut is_set, end).timed_out() => break,
                Some(_) => {}
                None => self.changed.wait(&mut is_set),
            }
        }
        *is_set
    }
}

impl Egl {
    /// Keeps a picture under a name, for `glEGLImageTargetTexture2DOES`.
    pub fn add_image(&self, picture: Arc<dyn Texture>) -> u64 {
        self.name_image(Image { picture, internal: None })
    }

    fn name_image(&self, image: Image) -> u64 {
        let name = self.next();
        self.images.0.lock().insert(name, image);
        name
    }

    /// `eglCreateImage` from an object of a context.
    pub fn create_image(&self, display: u64, context: u64, target: i32, buffer: u64) -> Done<u64> {
        self.check(display)?;
        if context != self.current_context() || context == 0 {
            return Err(egl::BAD_CONTEXT);
        }
        let find = |c: &mut Context| match target {
            egl::GL_TEXTURE_2D => c.image_of_texture(buffer as u32, None),
            egl::GL_TEXTURE_CUBE_MAP_POSITIVE_X..=egl::GL_TEXTURE_CUBE_MAP_NEGATIVE_Z => {
                let side = (target - egl::GL_TEXTURE_CUBE_MAP_POSITIVE_X) as u32;
                c.image_of_texture(buffer as u32, Some(side))
            }
            egl::GL_RENDERBUFFER => c.image_of_renderbuffer(buffer as u32),
            _ => None,
        };
        let image = self.with_context(find).flatten().ok_or(egl::BAD_PARAMETER)?;
        Ok(self.name_image(image))
    }

    /// A picture of the device with these pixels. The rows stay in their order.
    pub fn picture_from_pixels(&self, width: u32, height: u32, pixels: &[u8]) -> Done<Arc<dyn Texture>> {
        let description = Description {
            kind: Kind::D2,
            format: Format::Rgba8,
            width,
            height,
            depth: 1,
            levels: 1,
            samples: 1,
            target: true,
            storage: false,
        };
        let picture = self.device()?.texture(description).map_err(|_| egl::BAD_ALLOC)?;
        picture.write(Region { level: 0, at: [0; 3], size: [width, height, 1] }, pixels);
        Ok(picture)
    }

    /// The same in the memory of an older picture, if it has the right size and nobody else shows it.
    pub fn renewed_picture(
        &self,
        old: Option<Arc<dyn Texture>>,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Done<Arc<dyn Texture>> {
        let fits = |t: &Arc<dyn Texture>| {
            let d = t.description();
            (d.width, d.height) == (width, height)
        };
        match old.filter(fits) {
            Some(old) => {
                old.write(Region { level: 0, at: [0; 3], size: [width, height, 1] }, pixels);
                Ok(old)
            }
            None => self.picture_from_pixels(width, height, pixels),
        }
    }

    /// A copy of a part of a picture whose first row is the highest one, as a window has it. `flip` turns it over from left to
    /// right, and from top to bottom.
    pub fn frame_of(
        &self,
        from: &Arc<dyn Texture>,
        part: Rect,
        flip: (bool, bool),
        opaque: bool,
    ) -> Done<Frame> {
        let device = self.device()?;
        let (width, height) = (part.width.max(1) as u32, part.height.max(1) as u32);
        let source = from.description();
        let to = device.texture(Description { width, height, levels: 1, target: true, ..source.clone() });
        let picture = to.map_err(|_| egl::BAD_ALLOC)?;
        let target = |texture: &Arc<dyn Texture>, width, height| Target {
            colors: vec![Some(Attachment {
                texture: texture.clone(),
                level: 0,
                layer: 0,
                layers: 1,
                base: Base::Rgba,
            })],
            width,
            height,
            samples: 1,
            number: next_target_number(),
            ..Target::default()
        };
        let (right, top) = (width as i32, height as i32);
        let (x, y) = (if flip.0 { [right, 0] } else { [0, right] }, if flip.1 { [0, top] } else { [top, 0] });
        device.blit(&Blit {
            from: &target(from, source.width, source.height),
            color: 0,
            to: &target(&picture, width, height),
            source: [part.x, part.y, part.x + right, part.y + top],
            place: [x[0], y[0], x[1], y[1]],
            scissor: Rect::new(0, 0, right, top),
            colors: 1,
            depth: false,
            stencil: false,
            smooth: false,
        });
        Ok(Frame { picture, width, height, opaque })
    }

    /// A copy of a frame whose first row is the highest one, as in all other pictures of the system.
    pub fn upright(&self, frame: &Frame) -> Done<Arc<dyn Texture>> {
        let device = self.device()?;
        let (width, height) = (frame.width, frame.height);
        let description = frame.picture.description().clone();
        let to = device.texture(description).map_err(|_| egl::BAD_ALLOC)?;
        let base = if frame.opaque { Base::Rgb } else { Base::Rgba };
        let target = |texture: &Arc<dyn Texture>| Target {
            colors: vec![Some(Attachment::first(texture.clone(), base))],
            width,
            height,
            samples: 1,
            number: next_target_number(),
            ..Target::default()
        };
        let (from, place) = (target(&frame.picture), target(&to));
        let whole = [0, 0, width as i32, height as i32];
        let scissor = Rect::new(0, 0, whole[2], whole[3]);
        if frame.opaque {
            // The copy leaves alpha as it is.
            let mut clear = Clear { area: scissor, ..Clear::default() };
            clear.colors[0] = Some(([0, 0, 0, 1.0f32.to_bits()], 15));
            device.clear(&place, &clear);
        }
        device.blit(&Blit {
            from: &from,
            color: 0,
            to: &place,
            source: whole,
            place: [0, whole[3], whole[2], 0],
            scissor,
            colors: 1,
            depth: false,
            stencil: false,
            smooth: false,
        });
        Ok(to)
    }

    pub fn destroy_image(&self, display: u64, image: u64) -> Done<()> {
        self.check(display)?;
        self.images.0.lock().remove(&image).map(drop).ok_or(egl::BAD_PARAMETER)
    }

    /// Waits until the device has done all calls of this thread.
    pub fn finish_calls(&self) {
        if let Some(fence) = self.with_context(|c| c.device().fence()) {
            fence.wait(1_000_000_000);
        }
    }

    /// `attributes` are those of the app, and `unknown` is the error for another kind.
    pub fn create_sync(&self, display: u64, kind: i32, attributes: &[(i32, i32)], unknown: i32) -> Done<u64> {
        self.check(display)?;
        let sync = match kind {
            egl::SYNC_FENCE | egl::SYNC_REUSABLE_KHR if !attributes.is_empty() => {
                return Err(egl::BAD_ATTRIBUTE);
            }
            egl::SYNC_REUSABLE_KHR => Sync::Sign(Arc::default()),
            egl::SYNC_FENCE | egl::SYNC_NATIVE_FENCE_ANDROID => {
                Sync::Fence(self.with_context(|c| c.device().fence()).ok_or(egl::BAD_MATCH)?)
            }
            _ => return Err(unknown),
        };
        let name = self.next();
        self.syncs.lock().insert(name, sync);
        Ok(name)
    }

    /// `eglSignalSyncKHR`
    pub fn signal_sync(&self, display: u64, sync: u64, mode: i32) -> Done<()> {
        self.check(display)?;
        let Sync::Sign(sign) = self.sync(sync)? else { return Err(egl::BAD_MATCH) };
        match mode {
            egl::SIGNALED => sign.set(true),
            egl::UNSIGNALED => sign.set(false),
            _ => return Err(egl::BAD_PARAMETER),
        }
        Ok(())
    }

    pub fn destroy_sync(&self, display: u64, sync: u64) -> Done<()> {
        self.check(display)?;
        self.syncs.lock().remove(&sync).map(drop).ok_or(egl::BAD_PARAMETER)
    }

    /// Whether there is such a sync object of the card.
    pub fn check_sync(&self, display: u64, sync: u64) -> Done<()> {
        self.check(display)?;
        match self.sync(sync)? {
            Sync::Fence(_) => Ok(()),
            Sync::Sign(_) => Err(egl::BAD_PARAMETER),
        }
    }

    fn sync(&self, sync: u64) -> Done<Sync> {
        self.syncs.lock().get(&sync).cloned().ok_or(egl::BAD_PARAMETER)
    }

    /// `eglWaitSync`: the card does all work in the order of the calls, so it never has to wait for an earlier one. It cannot wait
    /// for a sign.
    pub fn wait_on_card(&self, display: u64, sync: u64, flags: i32) -> Done<()> {
        self.check(display)?;
        match self.sync(sync)? {
            Sync::Sign(_) => Err(egl::BAD_MATCH),
            Sync::Fence(_) if flags == 0 => Ok(()),
            Sync::Fence(_) => Err(egl::BAD_PARAMETER),
        }
    }

    pub fn wait_sync(&self, display: u64, sync: u64, nanos: u64) -> Done<i32> {
        self.check(display)?;
        let done = self.sync(sync)?.wait(nanos);
        Ok(if done { egl::CONDITION_SATISFIED } else { egl::TIMEOUT_EXPIRED })
    }

    pub fn sync_attribute(&self, display: u64, sync: u64, what: i32) -> Done<i32> {
        self.check(display)?;
        let sync = self.sync(sync)?;
        let is_sign = matches!(sync, Sync::Sign(_));
        Ok(match what {
            egl::SYNC_TYPE if is_sign => egl::SYNC_REUSABLE_KHR,
            egl::SYNC_TYPE => egl::SYNC_FENCE,
            egl::SYNC_CONDITION if !is_sign => egl::SYNC_PRIOR_COMMANDS_COMPLETE,
            egl::SYNC_STATUS if sync.wait(0) => egl::SIGNALED,
            egl::SYNC_STATUS => egl::UNSIGNALED,
            _ => return Err(egl::BAD_ATTRIBUTE),
        })
    }
}
