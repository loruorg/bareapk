//! Surfaces: windows of the app that a swapchain draws into.

use std::sync::Arc;

use ash::vk;

use crate::Window;
use crate::call::Arguments;
use crate::functions::Vulkan;
use crate::host::handle;
use crate::instance::{self, result};
use crate::lists;

/// What a swapchain can have. The bytes of the first two are the same, and the screen shows them as they are.
pub const FORMATS: [vk::Format; 3] =
    [vk::Format::R8G8B8A8_UNORM, vk::Format::R8G8B8A8_SRGB, vk::Format::R5G6B5_UNORM_PACK16];

/// The first one waits for the screen, and the second one never does.
pub const MODES: [vk::PresentModeKHR; 2] = [vk::PresentModeKHR::FIFO, vk::PresentModeKHR::MAILBOX];

/// Pictures that a swapchain needs, and the most that it can have.
pub const COUNTS: (u32, u32) = (2, 8);

const LARGEST: u32 = 8192;

pub struct Surface {
    pub window: Arc<dyn Window>,
}

/// `vkCreateAndroidSurfaceKHR`
pub unsafe fn create(v: &Vulkan, a: &Arguments) -> u64 {
    // SAFETY: the app gives the structure.
    let window = unsafe { (*a.address::<vk::AndroidSurfaceCreateInfoKHR<'_>>(1)).window };
    let Some(window) = (v.app.windows)(window as usize as u64) else {
        return result(vk::Result::ERROR_NATIVE_WINDOW_IN_USE_KHR);
    };
    let number = v.number();
    v.surfaces.lock().insert(number, Arc::new(Surface { window }));
    // SAFETY: the app gives room for the handle.
    unsafe { a.address::<u64>(3).write(number) };
    result(vk::Result::SUCCESS)
}

/// `vkDestroySurfaceKHR`
pub unsafe fn destroy(v: &Vulkan, a: &Arguments) -> u64 {
    v.surfaces.lock().remove(&a.wide(1));
    0
}

/// `vkGetPhysicalDeviceSurfaceSupportKHR`: each family of queues can show pictures, as on a phone.
pub unsafe fn support(_: &Vulkan, a: &Arguments) -> u64 {
    // SAFETY: the app gives the address.
    unsafe { a.address::<vk::Bool32>(3).write(vk::TRUE) };
    result(vk::Result::SUCCESS)
}

/// `vkGetPhysicalDeviceSurfaceCapabilitiesKHR`
pub unsafe fn capabilities(v: &Vulkan, a: &Arguments) -> u64 {
    let Some(surface) = v.surfaces.lock().get(&a.wide(1)).cloned() else {
        return result(vk::Result::ERROR_SURFACE_LOST_KHR);
    };
    let (width, height) = surface.window.size();
    let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT
        | vk::ImageUsageFlags::INPUT_ATTACHMENT
        | vk::ImageUsageFlags::SAMPLED
        | vk::ImageUsageFlags::TRANSFER_SRC
        | vk::ImageUsageFlags::TRANSFER_DST;
    let answer = vk::SurfaceCapabilitiesKHR {
        min_image_count: COUNTS.0,
        max_image_count: COUNTS.1,
        current_extent: vk::Extent2D { width, height },
        min_image_extent: vk::Extent2D { width: 1, height: 1 },
        max_image_extent: vk::Extent2D { width: LARGEST, height: LARGEST },
        max_image_array_layers: 1,
        supported_transforms: vk::SurfaceTransformFlagsKHR::IDENTITY,
        current_transform: vk::SurfaceTransformFlagsKHR::IDENTITY,
        supported_composite_alpha: vk::CompositeAlphaFlagsKHR::OPAQUE | vk::CompositeAlphaFlagsKHR::INHERIT,
        supported_usage_flags: usage,
    };
    // SAFETY: the app gives room for the answer.
    unsafe { a.address::<vk::SurfaceCapabilitiesKHR>(2).write(answer) };
    result(vk::Result::SUCCESS)
}

/// `vkGetPhysicalDeviceSurfaceFormatsKHR`
pub unsafe fn formats(v: &Vulkan, a: &Arguments) -> u64 {
    let Some(instance) = v.instances.lock().last().copied() else {
        return result(vk::Result::ERROR_SURFACE_LOST_KHR);
    };
    let (card, instance) = (handle(a.wide(0)), instance::of(v, instance));
    let draws = |format: &vk::Format| {
        // SAFETY: the card is one of the instance.
        let can = unsafe { instance.get_physical_device_format_properties(card, *format) };
        can.optimal_tiling_features.contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT)
    };
    let color_space = vk::ColorSpaceKHR::SRGB_NONLINEAR;
    let all = FORMATS.into_iter().filter(draws).map(|format| vk::SurfaceFormatKHR { format, color_space });
    let all: Vec<_> = all.collect();
    // SAFETY: the app gives both addresses.
    result(unsafe { lists::give(&all, a.address(2), a.address(3)) })
}

/// `vkGetPhysicalDeviceSurfacePresentModesKHR`
pub unsafe fn present_modes(_: &Vulkan, a: &Arguments) -> u64 {
    // SAFETY: the app gives both addresses.
    result(unsafe { lists::give(&MODES, a.address(2), a.address(3)) })
}

/// `vkGetPhysicalDevicePresentRectanglesKHR`: the parts of the window that a card shows, which is all of it.
pub unsafe fn rectangles(v: &Vulkan, a: &Arguments) -> u64 {
    let Some(surface) = v.surfaces.lock().get(&a.wide(1)).cloned() else {
        return result(vk::Result::ERROR_SURFACE_LOST_KHR);
    };
    let (width, height) = surface.window.size();
    let whole = vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width, height } };
    // SAFETY: the app gives both addresses.
    result(unsafe { lists::give(&[whole], a.address(2), a.address(3)) })
}

/// `vkGetDeviceGroupPresentCapabilitiesKHR`: the only card of a device shows its own pictures.
pub unsafe fn group_capabilities(_: &Vulkan, a: &Arguments) -> u64 {
    // SAFETY: the app gives the structure.
    let answer = unsafe { &mut *a.address::<vk::DeviceGroupPresentCapabilitiesKHR<'_>>(1) };
    answer.present_mask = Default::default();
    answer.present_mask[0] = 1;
    answer.modes = vk::DeviceGroupPresentModeFlagsKHR::LOCAL;
    result(vk::Result::SUCCESS)
}

/// `vkGetDeviceGroupSurfacePresentModesKHR`
pub unsafe fn group_modes(_: &Vulkan, a: &Arguments) -> u64 {
    // SAFETY: the app gives the address.
    unsafe {
        a.address::<vk::DeviceGroupPresentModeFlagsKHR>(2).write(vk::DeviceGroupPresentModeFlagsKHR::LOCAL);
    }
    result(vk::Result::SUCCESS)
}
