//! Plain pictures in place of those with blocks.

use ash::vk;

use super::{Plain, plain};
use crate::call::Arguments;
use crate::functions::{Next, Vulkan};
use crate::host::handle;
use crate::{lists, named, swapchain};

/// A picture that the card has without its blocks.
#[derive(Clone, Copy)]
pub struct Image {
    pub(super) plain: Plain,
    extent: vk::Extent3D,
}

impl Image {
    /// Width and height of a level.
    pub fn size(&self, level: u32) -> (u32, u32) {
        ((self.extent.width >> level).max(1), (self.extent.height >> level).max(1))
    }
}

/// The wishes of the app for the plain picture.
///
/// # Safety
///
/// `info` has a chain of structures.
unsafe fn with_plain<'a>(info: &vk::ImageCreateInfo<'a>, plain: &Plain) -> vk::ImageCreateInfo<'a> {
    // The card could refuse the formats with blocks in a list for views. Without the list a view can have each format that fits.
    let list = vk::StructureType::IMAGE_FORMAT_LIST_CREATE_INFO;
    // SAFETY: by the promise of the caller.
    let p_next = unsafe { lists::without_first(info.p_next, list) };
    let flags = info.flags & !vk::ImageCreateFlags::BLOCK_TEXEL_VIEW_COMPATIBLE;
    vk::ImageCreateInfo { format: plain.format, flags, p_next, ..*info }
}

/// `vkCreateImage`
pub unsafe fn create(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the structure and room for the handle.
    unsafe {
        let info = &*a.address::<vk::ImageCreateInfo<'_>>(1);
        if let Some(swapchain) = named::swapchain_of(info) {
            return swapchain::like_pictures(v, swapchain, a.address(3));
        }
        let plain = v.device(a.wide(0)).and_then(|d| d.lacks.plain(info.format));
        let Some(plain) = plain else { return next.call(a) };
        let own = with_plain(info, &plain);
        let answer = next.call(&a.with(1, &raw const own as u64));
        if answer == 0 {
            let image = a.address::<vk::Image>(3).read();
            v.packed.images.lock().insert(image, Image { plain, extent: info.extent });
        }
        answer
    }
}

/// `vkDestroyImage`
pub unsafe fn destroy(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    if v.packed.is_on() {
        v.packed.images.lock().remove(&handle(a.wide(1)));
    }
    // SAFETY: the arguments are those of the app.
    unsafe { next.call(a) }
}

/// `vkCreateImageView`
pub unsafe fn view(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the structure.
    unsafe {
        let info = &*a.address::<vk::ImageViewCreateInfo<'_>>(1);
        let is_ours = v.packed.is_on() && v.packed.images.lock().contains_key(&info.image);
        match plain(info.format).filter(|_| is_ours) {
            Some(plain) => {
                let own = vk::ImageViewCreateInfo { format: plain.format, ..*info };
                next.call(&a.with(1, &raw const own as u64))
            }
            None => {
                if is_ours {
                    v.say("a view of the blocks of a compressed picture as numbers");
                }
                next.call(a)
            }
        }
    }
}

/// `vkGetDeviceImageMemoryRequirements`
pub unsafe fn requirements(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the structures.
    unsafe {
        let asked = &*a.address::<vk::DeviceImageMemoryRequirements<'_>>(1);
        let info = &*asked.p_create_info;
        let plain = v.device(a.wide(0)).and_then(|d| d.lacks.plain(info.format));
        let Some(plain) = plain else { return next.call(a) };
        let info = with_plain(info, &plain);
        let own = vk::DeviceImageMemoryRequirements { p_create_info: &info, ..*asked };
        next.call(&a.with(1, &raw const own as u64))
    }
}
