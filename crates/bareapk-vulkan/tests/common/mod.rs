//! Calls of Vulkan as the machine code of an app makes them.

use std::ffi::c_void;
use std::sync::Arc;

use ash::vk;
use bareapk_vulkan::{Arguments, Vulkan};

/// The calls of an app, by their names.
pub struct Caller(pub Arc<Vulkan>);

impl Caller {
    pub fn call(&self, name: &str, numbers: &[u64]) -> vk::Result {
        let mut a = Arguments::default();
        a.numbers[..numbers.len()].copy_from_slice(numbers);
        let function = self.0.find(name).unwrap_or_else(|| panic!("there is no {name}"));
        // SAFETY: this test follows the rules of Vulkan, and each address is one of a structure that stays during the call.
        vk::Result::from_raw(unsafe { self.0.call(&function, &a) } as i32)
    }

    pub fn good(&self, name: &str, numbers: &[u64]) {
        assert_eq!(self.call(name, numbers), vk::Result::SUCCESS, "{name}");
    }

    /// Calls a function that gives no result.
    pub fn run(&self, name: &str, numbers: &[u64]) {
        let _ = self.call(name, numbers);
    }
}

pub fn at<T>(value: &T) -> u64 {
    std::ptr::from_ref(value).cast::<c_void>() as usize as u64
}

pub fn to<T>(value: &mut T) -> u64 {
    std::ptr::from_mut(value).cast::<c_void>() as usize as u64
}

/// An instance, a card, a family of queues that draws, a device and its queue. None without Vulkan.
pub fn open(v: &Caller) -> Option<(u64, u64, u32, u64, u64)> {
    let names = [vk::KHR_SURFACE_NAME.as_ptr(), vk::KHR_ANDROID_SURFACE_NAME.as_ptr()];
    // A driver may hide the functions of 1.1 from an app that does not ask for that version, and MoltenVK does.
    let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
    let info = vk::InstanceCreateInfo::default().application_info(&app).enabled_extension_names(&names);
    let (mut instance, mut card, mut count) = (0u64, 0u64, 1u32);
    if v.call("vkCreateInstance", &[at(&info), 0, to(&mut instance)]) != vk::Result::SUCCESS {
        return None;
    }
    let first = v.call("vkEnumeratePhysicalDevices", &[instance, to(&mut count), to(&mut card)]);
    assert!(first == vk::Result::SUCCESS || first == vk::Result::INCOMPLETE, "{first}");
    if count == 0 {
        return None;
    }
    let mut families = [vk::QueueFamilyProperties::default(); 16];
    let mut count = families.len() as u32;
    v.run("vkGetPhysicalDeviceQueueFamilyProperties", &[card, to(&mut count), to(&mut families)]);
    let draws = |f: &vk::QueueFamilyProperties| f.queue_flags.contains(vk::QueueFlags::GRAPHICS);
    let family = families[..count as usize].iter().position(draws)? as u32;
    let queues = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&[1.0])];
    let names = [vk::KHR_SWAPCHAIN_NAME.as_ptr()];
    let info = vk::DeviceCreateInfo::default().queue_create_infos(&queues).enabled_extension_names(&names);
    let (mut device, mut queue) = (0u64, 0u64);
    v.good("vkCreateDevice", &[card, at(&info), 0, to(&mut device)]);
    v.run("vkGetDeviceQueue", &[device, family.into(), 0, to(&mut queue)]);
    Some((instance, card, family, device, queue))
}
