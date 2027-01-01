//! Functions of the computer that get a surface or a swapchain of ours. It does not know them, so these parts are done here.

use ash::vk;
use ash::vk::Handle;

use crate::call::Arguments;
use crate::functions::{Next, Vulkan};
use crate::host::handle;
use crate::instance::result;
use crate::lists;
use crate::packed::Around;
use crate::swapchain;

/// The swapchain in a chain of structures of `vkCreateImage`.
///
/// # Safety
///
/// `info` has a chain of structures.
pub unsafe fn swapchain_of(info: &vk::ImageCreateInfo<'_>) -> Option<u64> {
    let kind = vk::StructureType::IMAGE_SWAPCHAIN_CREATE_INFO_KHR;
    // SAFETY: by the promise of the caller.
    let found = unsafe {
        lists::find(info.p_next, kind).cast::<vk::ImageSwapchainCreateInfoKHR<'_>>().as_ref()?.swapchain
    };
    Some(found.as_raw()).filter(|s| *s != 0)
}

/// `vkBindImageMemory2`: an image can be one more name for a picture of a swapchain.
pub unsafe fn bind_images(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the list, and each structure has a chain.
    unsafe {
        let all = lists::read(a.address::<vk::BindImageMemoryInfo<'_>>(2), a.number(1));
        let kind = vk::StructureType::BIND_IMAGE_MEMORY_SWAPCHAIN_INFO_KHR;
        let of = |b: &vk::BindImageMemoryInfo<'_>| {
            lists::find(b.p_next, kind).cast::<vk::BindImageMemorySwapchainInfoKHR<'_>>().as_ref().copied()
        };
        if all.iter().all(|b| of(b).is_none()) {
            return next.call(a);
        }
        for b in all {
            let bound = match of(b).filter(|s| s.swapchain.as_raw() != 0) {
                Some(s) => swapchain::bind(v, s.swapchain.as_raw(), s.image_index, b.image),
                None => {
                    let one = a.with(1, 1).with(2, std::ptr::from_ref(b) as u64);
                    vk::Result::from_raw(next.call(&one) as i32)
                }
            };
            if bound != vk::Result::SUCCESS {
                return result(bound);
            }
        }
    }
    result(vk::Result::SUCCESS)
}

fn is_ours(a: &Arguments) -> bool {
    let kind = vk::ObjectType::from_raw(a.number(1) as i32);
    matches!(kind, vk::ObjectType::SURFACE_KHR | vk::ObjectType::SWAPCHAIN_KHR)
}

/// `vkSetPrivateData`
pub unsafe fn set_data(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    if !is_ours(a) {
        // SAFETY: the arguments are those of the app.
        return unsafe { next.call(a) };
    }
    v.data.lock().insert((handle(a.wide(3)), a.wide(2)), a.wide(4));
    result(vk::Result::SUCCESS)
}

/// `vkGetPrivateData`
pub unsafe fn data(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives room for the number.
    unsafe {
        if !is_ours(a) {
            return next.call(a);
        }
        let known = v.data.lock().get(&(handle(a.wide(3)), a.wide(2))).copied();
        a.address::<u64>(4).write(known.unwrap_or(0));
    }
    0
}

/// `vkDestroyPrivateDataSlot`
pub unsafe fn end_slot(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    let slot: vk::PrivateDataSlot = handle(a.wide(1));
    v.data.lock().retain(|(own, _), _| *own != slot);
    // SAFETY: the arguments are those of the app.
    unsafe { next.call(a) }
}

/// The function that runs in place of one of the computer.
pub fn around(name: &str) -> Option<Around> {
    Some(match name {
        "vkBindImageMemory2" | "vkBindImageMemory2KHR" => bind_images,
        "vkSetPrivateData" | "vkSetPrivateDataEXT" => set_data,
        "vkGetPrivateData" | "vkGetPrivateDataEXT" => data,
        "vkDestroyPrivateDataSlot" | "vkDestroyPrivateDataSlotEXT" => end_slot,
        _ => return None,
    })
}
