//! The code behind the names of Vulkan.

use std::collections::HashMap;
use std::ffi::CString;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ash::vk;
use bareapk_mem::exit;
use parking_lot::Mutex;

use crate::call::{Arguments, call, floats_of};
use crate::device::{self, Device, Queue};
use crate::host::Host;
use crate::packed::{self, Around, Packed};
use crate::surface::{self, Surface};
use crate::swapchain::{self, Swapchain};
use crate::{Connections, instance, named};

/// A function of this crate. The result is a number or a `VkResult`.
type Own = unsafe fn(&Vulkan, &Arguments) -> u64;

/// What the app calls with a name.
#[derive(Clone, Copy)]
pub struct Function(Kind);

#[derive(Clone, Copy)]
enum Kind {
    Own(Own),
    Host {
        address: usize,
        floats: usize,
        /// The argument with functions of the app for memory. The computer cannot call them.
        allocator: Option<usize>,
        /// It works with this queue, or with all of the device.
        queues: Queues,
        /// Where the answer has a version: the argument with its address, and the bytes before it there.
        version: Option<(usize, usize)>,
        /// Runs in its place.
        around: Option<Around>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Queues {
    None,
    One,
    All,
}

impl Function {
    /// How many numbers with a point the function takes, behind its first argument.
    pub fn floats(&self) -> usize {
        match self.0 {
            Kind::Own(_) => 0,
            Kind::Host { floats, .. } => floats,
        }
    }
}

/// The function of the computer behind a name.
pub struct Next<'a> {
    vulkan: &'a Vulkan,
    address: usize,
    floats: usize,
    queues: Queues,
    version: Option<(usize, usize)>,
}

impl Next<'_> {
    /// # Safety
    ///
    /// As for [`Vulkan::call`].
    pub unsafe fn call(&self, a: &Arguments) -> u64 {
        let used = self.vulkan.queues_of(self.queues, a.wide(0));
        let _locks: Vec<_> = used.iter().map(|q| q.lock.lock()).collect();
        // SAFETY: by the promise of the caller, and the host has given the address for this name.
        unsafe {
            let result = call(self.address, self.floats, a);
            if let Some((place, before)) = self.version {
                instance::limit(a.address::<u32>(place).byte_add(before));
            }
            result
        }
    }
}

/// The Vulkan of the computer for one app.
pub struct Vulkan {
    pub(crate) host: Host,
    /// A Vulkan that runs on the processor counts as a card.
    pub(crate) takes_software: bool,
    pub(crate) app: Connections,
    pub(crate) packed: Packed,
    /// Numbers that the app has put on surfaces and swapchains, by the slot and the object.
    pub(crate) data: Mutex<HashMap<(vk::PrivateDataSlot, u64), u64>>,
    /// What apps have missed, each once.
    said: Mutex<Vec<String>>,
    /// Instances of the app, the newest last.
    pub(crate) instances: Mutex<Vec<vk::Instance>>,
    pub(crate) devices: Mutex<HashMap<vk::Device, Arc<Device>>>,
    pub(crate) queues: Mutex<HashMap<vk::Queue, Arc<Queue>>>,
    pub(crate) surfaces: Mutex<HashMap<u64, Arc<Surface>>>,
    pub(crate) swapchains: Mutex<HashMap<u64, Arc<Swapchain>>>,
    next: AtomicU64,
}

impl Vulkan {
    /// Opens the Vulkan of the system, or the library at `path`. None when there is none. `takes_software` is for tests on a
    /// computer without a card.
    pub fn open(path: Option<&Path>, takes_software: bool, app: Connections) -> Option<Self> {
        Some(Self {
            host: Host::open(path)?,
            takes_software,
            app,
            packed: Packed::default(),
            data: Mutex::default(),
            said: Mutex::default(),
            instances: Mutex::default(),
            devices: Mutex::default(),
            queues: Mutex::default(),
            surfaces: Mutex::default(),
            swapchains: Mutex::default(),
            next: AtomicU64::new(1),
        })
    }

    /// A number for a surface or a swapchain.
    pub(crate) fn number(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    /// The function with a name. None when neither this crate nor the computer has it.
    pub fn find(&self, name: &str) -> Option<Function> {
        if let Some(f) = own(name) {
            return Some(Function(Kind::Own(f)));
        }
        if instance::is_hidden(name) {
            return None;
        }
        let _open = exit::enter();
        let instance = self.instances.lock().last().copied();
        let address = match instance {
            Some(instance) => self.host.address(instance, &CString::new(name).ok()?)?,
            None => self.host.global(name)?,
        };
        let queues = match name {
            "vkDeviceWaitIdle" => Queues::All,
            _ if name.starts_with("vkQueue") => Queues::One,
            _ => Queues::None,
        };
        let (floats, allocator, version) = (floats_of(name), allocator_of(name), instance::version_in(name));
        let around = packed::around(name).or_else(|| named::around(name));
        Some(Function(Kind::Host { address, floats, allocator, queues, version, around }))
    }

    /// Calls a function with the arguments of the app.
    ///
    /// # Safety
    ///
    /// The arguments are those of an app that follows the rules of Vulkan. A wrong address or handle has the same effect as in a
    /// driver.
    pub unsafe fn call(&self, function: &Function, a: &Arguments) -> u64 {
        let _open = exit::enter();
        match function.0 {
            // SAFETY: by the promise of the caller.
            Kind::Own(f) => unsafe { f(self, a) },
            Kind::Host { address, floats, allocator, queues, version, around } => {
                let mut a = *a;
                if let Some(place) = allocator {
                    a.numbers[place] = 0;
                }
                let next = Next { vulkan: self, address, floats, queues, version };
                // SAFETY: as above.
                unsafe {
                    match around {
                        Some(around) => around(self, &a, &next),
                        None => next.call(&a),
                    }
                }
            }
        }
    }

    /// Tells by its name what an app needs and this crate does not have.
    pub(crate) fn say(&self, what: &str) {
        let mut said = self.said.lock();
        if !said.iter().any(|s| s == what) {
            said.push(what.to_owned());
            (self.app.missing)(what);
        }
    }

    /// The queues that nobody else may use during a call, always in the same order.
    fn queues_of(&self, queues: Queues, first: u64) -> Vec<Arc<Queue>> {
        if queues == Queues::None {
            return Vec::new();
        }
        let all = self.queues.lock();
        let is_used = |q: &&Arc<Queue>| match queues {
            Queues::One => vk::Handle::as_raw(q.queue) == first,
            _ => vk::Handle::as_raw(q.device) == first,
        };
        let mut used: Vec<_> = all.values().filter(is_used).cloned().collect();
        used.sort_by_key(|q| vk::Handle::as_raw(q.queue));
        used
    }

    pub(crate) fn device(&self, device: u64) -> Option<Arc<Device>> {
        self.devices.lock().get(&vk::Handle::from_raw(device)).cloned()
    }
}

/// Functions that need more than the computer has.
fn own(name: &str) -> Option<Own> {
    Some(match name {
        "vkCreateInstance" => instance::create,
        "vkDestroyInstance" => instance::destroy,
        "vkEnumerateInstanceExtensionProperties" => instance::extensions,
        "vkEnumerateInstanceLayerProperties" => instance::layers,
        "vkEnumerateDeviceLayerProperties" => instance::device_layers,
        "vkEnumeratePhysicalDevices" => instance::physical_devices,
        "vkEnumerateDeviceExtensionProperties" => device::extensions,
        "vkCreateDevice" => device::create,
        "vkDestroyDevice" => device::destroy,
        "vkGetDeviceQueue" => device::queue,
        "vkGetDeviceQueue2" => device::queue_with_flags,
        "vkCreateAndroidSurfaceKHR" => surface::create,
        "vkDestroySurfaceKHR" => surface::destroy,
        "vkGetPhysicalDeviceSurfaceSupportKHR" => surface::support,
        "vkGetPhysicalDeviceSurfaceCapabilitiesKHR" => surface::capabilities,
        "vkGetPhysicalDeviceSurfaceFormatsKHR" => surface::formats,
        "vkGetPhysicalDeviceSurfacePresentModesKHR" => surface::present_modes,
        "vkGetPhysicalDevicePresentRectanglesKHR" => surface::rectangles,
        "vkGetDeviceGroupPresentCapabilitiesKHR" => surface::group_capabilities,
        "vkGetDeviceGroupSurfacePresentModesKHR" => surface::group_modes,
        "vkCreateSwapchainKHR" => swapchain::create,
        "vkDestroySwapchainKHR" => swapchain::destroy,
        "vkGetSwapchainImagesKHR" => swapchain::images,
        "vkAcquireNextImageKHR" => swapchain::acquire,
        "vkAcquireNextImage2KHR" => swapchain::acquire_with_group,
        "vkQueuePresentKHR" => swapchain::present,
        _ => return None,
    })
}

/// The place of `pAllocator` in the arguments of a function.
fn allocator_of(name: &str) -> Option<usize> {
    match name {
        "vkCreateGraphicsPipelines" | "vkCreateComputePipelines" => Some(4),
        "vkCreateRayTracingPipelinesKHR" | "vkCreateRayTracingPipelinesNV" => {
            Some(if name.ends_with("KHR") { 5 } else { 4 })
        }
        "vkCreateDeferredOperationKHR" => Some(1),
        "vkAllocateMemory" | "vkFreeMemory" => Some(2),
        _ if name.starts_with("vkCreate") || name.starts_with("vkDestroy") => Some(2),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn functions_for_memory_are_found() {
        let places = [
            ("vkCreateBuffer", Some(2)),
            ("vkCreateGraphicsPipelines", Some(4)),
            ("vkDestroyPipeline", Some(2)),
            ("vkFreeMemory", Some(2)),
            ("vkAllocateCommandBuffers", None),
            ("vkFreeDescriptorSets", None),
            ("vkCmdDraw", None),
        ];
        places.into_iter().for_each(|(name, place)| assert_eq!(allocator_of(name), place, "{name}"));
    }
}
