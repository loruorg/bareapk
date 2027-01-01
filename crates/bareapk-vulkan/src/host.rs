//! The Vulkan of the computer.

use std::ffi::{CStr, CString};
use std::path::Path;

use ash::vk;
use ash::vk::Handle;

pub struct Host {
    pub entry: ash::Entry,
}

impl Host {
    /// Opens the library: the one of `path`, or that of the system. None when there is none.
    pub fn open(path: Option<&Path>) -> Option<Self> {
        // SAFETY: the library of a driver has nothing to do before its first call.
        let entry = unsafe {
            match path {
                Some(path) => ash::Entry::load_from(path),
                None => ash::Entry::load(),
            }
        };
        Some(Self { entry: entry.ok()? })
    }

    /// The code behind a name. Without an instance, only a few functions are there.
    pub fn address(&self, instance: vk::Instance, name: &CStr) -> Option<usize> {
        // SAFETY: the instance is one of this library, or none.
        unsafe { self.entry.get_instance_proc_addr(instance, name.as_ptr()) }.map(|f| f as usize)
    }

    pub fn global(&self, name: &str) -> Option<usize> {
        self.address(vk::Instance::null(), &CString::new(name).ok()?)
    }

    /// Names of the extensions of all instances. Those of layers are not here, because an app has no layers.
    pub fn instance_extensions(&self) -> Vec<vk::ExtensionProperties> {
        // SAFETY: the library is open.
        unsafe { self.entry.enumerate_instance_extension_properties(None) }.unwrap_or_default()
    }
}

/// A handle from a number of the app.
pub fn handle<T: Handle>(number: u64) -> T {
    T::from_raw(number)
}
