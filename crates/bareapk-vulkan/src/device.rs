//! Devices and their queues.

use std::ffi::CStr;
use std::sync::Arc;

use ash::vk;
use ash::vk::Handle;
use parking_lot::Mutex;

use crate::call::Arguments;
use crate::functions::Vulkan;
use crate::host::handle;
use crate::instance::{self, result, visible, wanted};
use crate::lists;
use crate::packed::{Lacks, Room};

/// What Android has and this crate makes.
const OWN: [(&CStr, u32); 1] = [(vk::KHR_SWAPCHAIN_NAME, 70)];

/// A device of the app.
pub struct Device {
    pub functions: ash::Device,
    pub card: vk::PhysicalDevice,
    pub memory: vk::PhysicalDeviceMemoryProperties,
    /// The first queue that the app has asked for, to say that a picture is free.
    pub first: Arc<Queue>,
    /// The card draws into memory that the processor reads, and a command for a copy would cost more than that.
    pub draws_rows: bool,
    /// Formats of phones that the card does not have.
    pub lacks: Lacks,
    /// Memory for unpacked pictures that nobody uses now.
    pub rooms: Mutex<Vec<Room>>,
}

pub struct Queue {
    pub queue: vk::Queue,
    pub device: vk::Device,
    pub family: u32,
    /// Held during each call for the queue, because swapchains use it too.
    pub lock: Mutex<()>,
}

/// Memory of the first kind in `wishes` that the card has.
///
/// # Safety
///
/// `needs` comes from this device.
pub unsafe fn allocate(
    device: &Device,
    needs: vk::MemoryRequirements,
    wishes: &[vk::MemoryPropertyFlags],
) -> Result<vk::DeviceMemory, vk::Result> {
    let kinds = device.memory.memory_types_as_slice();
    let find = |wish: vk::MemoryPropertyFlags| {
        let fits = |(i, kind): (usize, &vk::MemoryType)| {
            (needs.memory_type_bits >> i & 1 != 0 && kind.property_flags.contains(wish)).then_some(i as u32)
        };
        kinds.iter().enumerate().find_map(fits)
    };
    // A card without memory of its own has none of the first kind.
    let kind = wishes.iter().find_map(|w| find(*w)).or_else(|| find(vk::MemoryPropertyFlags::empty()));
    let kind = kind.ok_or(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)?;
    let info = vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(kind);
    // SAFETY: by the promise of the caller.
    unsafe { device.functions.allocate_memory(&info, None) }
}

/// The extensions of a card, for the app. None without the names of the computer.
///
/// # Safety
///
/// The card is one of the last instance.
unsafe fn of_card(v: &Vulkan, card: vk::PhysicalDevice) -> Result<Vec<vk::ExtensionProperties>, vk::Result> {
    let Some(instance) = v.instances.lock().last().copied() else {
        return Err(vk::Result::ERROR_INITIALIZATION_FAILED);
    };
    // SAFETY: by the promise of the caller.
    unsafe { instance::of(v, instance).enumerate_device_extension_properties(card) }
}

/// `vkEnumerateDeviceExtensionProperties`
pub unsafe fn extensions(v: &Vulkan, a: &Arguments) -> u64 {
    if a.wide(1) != 0 {
        return result(vk::Result::ERROR_LAYER_NOT_PRESENT);
    }
    // SAFETY: the app gives the card and both addresses.
    unsafe {
        match of_card(v, handle(a.wide(0))) {
            Ok(host) => {
                let all = visible(host, &OWN, v.app.names.is_some());
                result(lists::give(&all, a.address(2), a.address(3)))
            }
            Err(e) => result(e),
        }
    }
}

/// `vkCreateDevice`
pub unsafe fn create(v: &Vulkan, a: &Arguments) -> u64 {
    // SAFETY: the app gives the card and the structure, and both stay during the call.
    match unsafe { make(v, handle(a.wide(0)), &*a.address(1)) } {
        Ok(device) => {
            let made = device.functions.handle();
            v.queues.lock().insert(device.first.queue, device.first.clone());
            v.devices.lock().insert(made, Arc::new(device));
            // SAFETY: the app gives room for the handle.
            unsafe { a.address::<vk::Device>(3).write(made) };
            result(vk::Result::SUCCESS)
        }
        Err(e) => result(e),
    }
}

/// # Safety
///
/// The card is one of the last instance, and `info` follows the rules of Vulkan.
unsafe fn make(
    v: &Vulkan,
    card: vk::PhysicalDevice,
    info: &vk::DeviceCreateInfo<'_>,
) -> Result<Device, vk::Result> {
    let instance = v.instances.lock().last().copied().ok_or(vk::Result::ERROR_INITIALIZATION_FAILED)?;
    let instance = instance::of(v, instance);
    // SAFETY: by the promise of the caller.
    unsafe {
        let host = of_card(v, card)?;
        let names = lists::read(info.pp_enabled_extension_names, info.enabled_extension_count);
        let mut names = wanted(names, &visible(host.clone(), &OWN, v.app.names.is_some()), &OWN)?;
        // The layout of pictures for the screen comes with this one.
        let more = [vk::KHR_SWAPCHAIN_NAME, vk::KHR_PORTABILITY_SUBSET_NAME];
        let has = |wish: &CStr| host.iter().any(|p| p.extension_name_as_c_str() == Ok(wish));
        for name in more.into_iter().filter(|name| has(name)) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let names: Vec<_> = names.iter().map(|n| n.as_ptr()).collect();
        // An app that wants formats of phones gets them from this crate, and the card would refuse them.
        let lacks = Lacks::of(v, card);
        // A Vulkan over the interface of Apple names this extension. Each kind of copy takes much memory in the driver there.
        let kind = instance.get_physical_device_properties(card).device_type;
        let draws_rows = has(vk::KHR_PORTABILITY_SUBSET_NAME)
            && kind == vk::PhysicalDeviceType::INTEGRATED_GPU
            || kind == vk::PhysicalDeviceType::CPU;
        let mut features = info.p_enabled_features.as_ref().copied();
        features.iter_mut().for_each(|f| lacks.clear(f));
        let more = lists::find(info.p_next, vk::StructureType::PHYSICAL_DEVICE_FEATURES_2);
        let more = more.cast::<vk::PhysicalDeviceFeatures2<'_>>().as_mut();
        let wishes = more.as_ref().map(|m| m.features);
        let more = more.map(|m| {
            lacks.clear(&mut m.features);
            m
        });
        let own = vk::DeviceCreateInfo {
            p_enabled_features: features.as_ref().map_or(std::ptr::null(), |f| f),
            enabled_extension_count: names.len() as u32,
            pp_enabled_extension_names: names.as_ptr(),
            ..*info
        };
        let made = instance.create_device(card, &own, None);
        if let (Some(more), Some(wishes)) = (more, wishes) {
            more.features = wishes;
        }
        let functions = made?;
        if lacks.is_any() {
            v.packed.turn_on();
        }
        let queues = lists::read(info.p_queue_create_infos, info.queue_create_info_count);
        let family = queues.first().map_or(0, |q| q.queue_family_index);
        let flags = queues.first().map_or_else(Default::default, |q| q.flags);
        let of = vk::DeviceQueueInfo2::default().queue_family_index(family).flags(flags);
        let queue = if flags.is_empty() {
            functions.get_device_queue(family, 0)
        } else {
            functions.get_device_queue2(&of)
        };
        let first = Queue { queue, device: functions.handle(), family, lock: Mutex::new(()) };
        let memory = instance.get_physical_device_memory_properties(card);
        Ok(Device {
            functions,
            card,
            memory,
            first: Arc::new(first),
            draws_rows,
            lacks,
            rooms: Mutex::default(),
        })
    }
}

/// `vkDestroyDevice`
pub unsafe fn destroy(v: &Vulkan, a: &Arguments) -> u64 {
    // SAFETY: the app does not use the device any more.
    unsafe { end(v, handle(a.wide(0))) };
    0
}

/// Ends a device after its last work.
///
/// # Safety
///
/// Nobody uses the device any more.
pub unsafe fn end(v: &Vulkan, device: vk::Device) {
    let Some(device) = v.devices.lock().remove(&device) else { return };
    let made = device.functions.handle();
    v.queues.lock().retain(|_, q| q.device != made);
    // SAFETY: by the promise of the caller, and the device is not in our lists. The card can still draw for an app that was killed.
    // A lost one gives an error here, and has ended its work too.
    unsafe {
        let _ = device.functions.device_wait_idle();
        for (end, object) in v.objects.take(made.as_raw()) {
            v.pass(&end, &Arguments::default().with(0, made.as_raw()).with(1, object));
        }
    }
    // One that is left would keep a thread.
    v.swapchains.lock().retain(|_, s| s.device() != made);
    v.packed.forget(made);
    let rooms = std::mem::take(&mut *device.rooms.lock());
    // SAFETY: as above, and nothing of the device is left.
    unsafe {
        rooms.into_iter().for_each(|room| room.end(&device.functions));
        device.functions.destroy_device(None);
    }
}

/// `vkGetDeviceQueue`
pub unsafe fn queue(v: &Vulkan, a: &Arguments) -> u64 {
    let (family, index) = (a.number(1), a.number(2));
    let Some(device) = v.device(a.wide(0)) else { return 0 };
    // SAFETY: the app has asked for this queue when it made the device, and gives room for the handle.
    unsafe { note(v, &device, device.functions.get_device_queue(family, index), family, a.address(3)) };
    0
}

/// `vkGetDeviceQueue2`
pub unsafe fn queue_with_flags(v: &Vulkan, a: &Arguments) -> u64 {
    let Some(device) = v.device(a.wide(0)) else { return 0 };
    // SAFETY: as above.
    unsafe {
        let info = &*a.address::<vk::DeviceQueueInfo2<'_>>(1);
        let queue = device.functions.get_device_queue2(info);
        note(v, &device, queue, info.queue_family_index, a.address(2));
    }
    0
}

/// Keeps a queue in the list, and gives it to the app.
///
/// # Safety
///
/// `to` has room for a handle.
unsafe fn note(v: &Vulkan, device: &Device, queue: vk::Queue, family: u32, to: *mut vk::Queue) {
    if queue.as_raw() != 0 {
        let of = device.functions.handle();
        let new = || Arc::new(Queue { queue, device: of, family, lock: Mutex::new(()) });
        v.queues.lock().entry(queue).or_insert_with(new);
    }
    // SAFETY: by the promise of the caller.
    unsafe { to.write(queue) };
}
