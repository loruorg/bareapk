//! Where the processor finds the bytes of a buffer.
//!
//! The memory stays mapped from the first time that the app asks for it, because an app can take its address away before the commands
//! that need the bytes are sent.

use ash::vk;

use crate::call::Arguments;
use crate::functions::{Next, Vulkan};
use crate::host::handle;
use crate::instance::result;
use crate::lists;

/// `vkMapMemory`
pub unsafe fn map(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    let memory: vk::DeviceMemory = handle(a.wide(1));
    let Some(device) = v.device(a.wide(0)).filter(|d| d.lacks.is_any()) else {
        // SAFETY: the arguments are those of the app.
        return unsafe { next.call(a) };
    };
    let mut all = v.packed.memory.lock();
    let known = all.get(&memory).copied();
    let base = match known {
        Some(base) => base,
        None => {
            // SAFETY: the memory is one of the device, and nobody has mapped it.
            let mapped = unsafe {
                device.functions.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
            };
            match mapped {
                Ok(base) => *all.entry(memory).or_insert(base as usize),
                Err(e) => return result(e),
            }
        }
    };
    // SAFETY: the app gives room for the address.
    unsafe { a.address::<usize>(5).write(base + a.wide(2) as usize) };
    result(vk::Result::SUCCESS)
}

/// `vkUnmapMemory`
pub unsafe fn unmap(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    if v.packed.is_on() && v.packed.memory.lock().contains_key(&handle(a.wide(1))) {
        return 0;
    }
    // SAFETY: the arguments are those of the app.
    unsafe { next.call(a) }
}

/// `vkFreeMemory`, which also takes the address away.
pub unsafe fn free(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    if v.packed.is_on() {
        v.packed.memory.lock().remove(&handle(a.wide(1)));
    }
    // SAFETY: as above.
    unsafe { next.call(a) }
}

/// `vkBindBufferMemory`
pub unsafe fn bind(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    if v.packed.is_on() {
        v.packed.buffers.lock().insert(handle(a.wide(1)), (handle(a.wide(2)), a.wide(3)));
    }
    // SAFETY: as above.
    unsafe { next.call(a) }
}

/// `vkBindBufferMemory2`
pub unsafe fn bind_all(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the list.
    unsafe {
        if v.packed.is_on() {
            let all = lists::read(a.address::<vk::BindBufferMemoryInfo<'_>>(2), a.number(1));
            v.packed.buffers.lock().extend(all.iter().map(|b| (b.buffer, (b.memory, b.memory_offset))));
        }
        next.call(a)
    }
}

/// `vkDestroyBuffer`
pub unsafe fn destroy_buffer(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    if v.packed.is_on() {
        v.packed.buffers.lock().remove(&handle(a.wide(1)));
    }
    // SAFETY: the arguments are those of the app.
    unsafe { next.call(a) }
}
