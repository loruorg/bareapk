//! Images and sync objects.

use std::sync::Arc;

use super::constants as egl;
use super::{Done, Egl};
use crate::context::Context;
use crate::device::{Description, Fence, Kind, Region, Texture};
use crate::pixels::format::Format;

pub(super) enum Sync {
    /// Work of the card.
    Fence(Arc<dyn Fence>),
}

impl Egl {
    /// Keeps a picture under a name, for `glEGLImageTargetTexture2DOES`.
    pub fn add_image(&self, picture: Arc<dyn Texture>) -> u64 {
        let name = self.next();
        self.images.0.lock().insert(name, picture);
        name
    }

    /// `eglCreateImage` from an object of a context.
    pub fn create_image(&self, display: u64, context: u64, target: i32, buffer: u64) -> Done<u64> {
        self.check(display)?;
        if context != self.current_context() || context == 0 {
            return Err(egl::BAD_CONTEXT);
        }
        let find = |c: &mut Context| match target {
            egl::GL_TEXTURE_2D => c.picture_of_texture(buffer as u32),
            egl::GL_RENDERBUFFER => c.picture_of_renderbuffer(buffer as u32),
            _ => None,
        };
        let picture = self.with_context(find).flatten().ok_or(egl::BAD_PARAMETER)?;
        Ok(self.add_image(picture))
    }

    /// An image from the pixels of another part of the system, whose first row is the highest one.
    pub fn create_image_from_pixels(&self, width: u32, height: u32, pixels: &[u8]) -> Done<u64> {
        Ok(self.add_image(self.picture_from_pixels(width, height, pixels)?))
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

    pub fn destroy_image(&self, display: u64, image: u64) -> Done<()> {
        self.check(display)?;
        self.images.0.lock().remove(&image).map(drop).ok_or(egl::BAD_PARAMETER)
    }

    pub fn create_sync(&self, display: u64, kind: i32) -> Done<u64> {
        self.check(display)?;
        if !matches!(kind, egl::SYNC_FENCE | egl::SYNC_NATIVE_FENCE_ANDROID) {
            return Err(egl::BAD_ATTRIBUTE);
        }
        let fence = self.with_context(|c| c.device().fence()).ok_or(egl::BAD_MATCH)?;
        let name = self.next();
        self.syncs.lock().insert(name, Sync::Fence(fence));
        Ok(name)
    }

    pub fn destroy_sync(&self, display: u64, sync: u64) -> Done<()> {
        self.check(display)?;
        self.syncs.lock().remove(&sync).map(drop).ok_or(egl::BAD_PARAMETER)
    }

    fn fence(&self, sync: u64) -> Done<Arc<dyn Fence>> {
        let syncs = self.syncs.lock();
        let Sync::Fence(fence) = syncs.get(&sync).ok_or(egl::BAD_PARAMETER)?;
        Ok(fence.clone())
    }

    pub fn wait_sync(&self, display: u64, sync: u64, nanos: u64) -> Done<i32> {
        self.check(display)?;
        let done = self.fence(sync)?.wait(nanos);
        Ok(if done { egl::CONDITION_SATISFIED } else { egl::TIMEOUT_EXPIRED })
    }

    pub fn sync_attribute(&self, display: u64, sync: u64, what: i32) -> Done<i32> {
        self.check(display)?;
        let fence = self.fence(sync)?;
        Ok(match what {
            egl::SYNC_TYPE => egl::SYNC_FENCE,
            egl::SYNC_CONDITION => egl::SYNC_PRIOR_COMMANDS_COMPLETE,
            egl::SYNC_STATUS => {
                if fence.wait(0) {
                    egl::SIGNALED
                } else {
                    egl::UNSIGNALED
                }
            }
            _ => return Err(egl::BAD_ATTRIBUTE),
        })
    }
}
