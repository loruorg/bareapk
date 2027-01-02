//! Instances and the cards that they have.

use std::ffi::{CStr, c_char};
use std::mem::offset_of;
use std::path::Path;

use ash::vk;
use bareapk_mem::exit;

use crate::call::Arguments;
use crate::functions::Vulkan;
use crate::host::{Host, handle};
use crate::lists;
use crate::names::Names;

/// What Android has and this crate makes.
const OWN: [(&CStr, u32); 2] = [(vk::KHR_SURFACE_NAME, 25), (vk::KHR_ANDROID_SURFACE_NAME, 6)];

/// The flag for a Vulkan that lacks a part of the rules, such as one on top of another interface.
const PORTABLE: vk::InstanceCreateFlags = vk::InstanceCreateFlags::ENUMERATE_PORTABILITY_KHR;

/// The newest version that Android 14 has. An app can know no more.
const NEWEST: u32 = vk::API_VERSION_1_3;

/// Where a function writes the version of something: the argument with the address, and the bytes before the version there.
pub fn version_in(name: &str) -> Option<(usize, usize)> {
    let of_card = offset_of!(vk::PhysicalDeviceProperties, api_version);
    match name {
        "vkEnumerateInstanceVersion" => Some((0, 0)),
        "vkGetPhysicalDeviceProperties" => Some((1, of_card)),
        "vkGetPhysicalDeviceProperties2" | "vkGetPhysicalDeviceProperties2KHR" => {
            Some((1, offset_of!(vk::PhysicalDeviceProperties2<'_>, properties) + of_card))
        }
        _ => None,
    }
}

/// Changes a version that is too new for an app.
///
/// # Safety
///
/// The address has a version.
pub unsafe fn limit(version: *mut u32) {
    // SAFETY: by the promise of the caller.
    unsafe {
        if version.read() >= vk::make_api_version(0, 1, 4, 0) {
            version.write(NEWEST);
        }
    }
}

pub fn result(r: vk::Result) -> u64 {
    r.as_raw() as u32 as u64
}

/// Functions and extensions that show pictures in another way than Android, or that call functions of the app. The computer cannot
/// call those.
pub fn is_hidden(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let parts = [
        "surface",
        "swapchain",
        "display",
        "present",
        "debug_report",
        "debugreport",
        "debug_utils",
        "debugutils",
        "validation",
        "fullscreen",
        "full_screen",
        "win32",
        "xlib",
        "xcb",
        "wayland",
        "device_memory_report",
        // Its only function has a number with a point behind two handles.
        "pageable_device_local_memory",
        "devicememorypriority",
    ];
    parts.iter().any(|part| name.contains(part))
}

/// The name of an extension.
fn name(p: &vk::ExtensionProperties) -> &CStr {
    p.extension_name_as_c_str().unwrap_or_default()
}

/// The list for the app: what the computer has without the hidden ones, and our own. The card of a phone has none that only computers
/// know.
pub fn visible(
    host: Vec<vk::ExtensionProperties>,
    own: &[(&CStr, u32)],
    is_phone: bool,
) -> Vec<vk::ExtensionProperties> {
    let is_shown = |p: &vk::ExtensionProperties| {
        !name(p).to_str().is_ok_and(is_hidden) && (!is_phone || Names::shows(name(p)))
    };
    let mut all: Vec<_> = host.into_iter().filter(is_shown).collect();
    all.extend(own.iter().map(|(name, version)| {
        let mut p = vk::ExtensionProperties { spec_version: *version, ..Default::default() };
        let to = p.extension_name.iter_mut().zip(name.to_bytes());
        to.for_each(|(to, from)| *to = *from as c_char);
        p
    }));
    all
}

/// Names that the app turns on, without our own. An error when nobody has one of them.
///
/// # Safety
///
/// `names` are texts of C that stay for `'a`.
pub unsafe fn wanted<'a>(
    names: &[*const c_char],
    all: &[vk::ExtensionProperties],
    own: &[(&CStr, u32)],
) -> Result<Vec<&'a CStr>, vk::Result> {
    let mut out = Vec::new();
    for at in names {
        // SAFETY: by the promise of the caller.
        let wish = unsafe { CStr::from_ptr(*at) };
        if !all.iter().any(|p| name(p) == wish) {
            return Err(vk::Result::ERROR_EXTENSION_NOT_PRESENT);
        }
        if own.iter().all(|(name, _)| *name != wish) {
            out.push(wish);
        }
    }
    Ok(out)
}

/// An instance with these extensions and those that the computer needs for its cards.
///
/// # Safety
///
/// `info` follows the rules of Vulkan, except for its extensions.
unsafe fn make(
    host: &Host,
    all: &[vk::ExtensionProperties],
    info: &vk::InstanceCreateInfo<'_>,
    mut names: Vec<&CStr>,
) -> Result<ash::Instance, vk::Result> {
    let mut flags = info.flags;
    let has = |wish: &CStr| all.iter().any(|p| name(p) == wish);
    // The pictures of a swapchain have a layout that only comes with the extension of the computer.
    for more in [vk::KHR_SURFACE_NAME, vk::KHR_PORTABILITY_ENUMERATION_NAME] {
        if has(more) && !names.contains(&more) {
            names.push(more);
        }
    }
    if has(vk::KHR_PORTABILITY_ENUMERATION_NAME) {
        flags |= PORTABLE;
    }
    let names: Vec<_> = names.iter().map(|n| n.as_ptr()).collect();
    // What can hang on this structure calls functions of the app.
    let own = vk::InstanceCreateInfo {
        flags,
        p_application_info: info.p_application_info,
        ..vk::InstanceCreateInfo::default().enabled_extension_names(&names)
    };
    // SAFETY: by the promise of the caller.
    let made = unsafe { host.entry.create_instance(&own, None) };
    // The drivers are there now, and they end before this.
    exit::watch();
    made
}

/// The version of Vulkan that the best card of the computer has. None without a card. Nothing stays open.
pub fn version_of_cards(path: Option<&Path>, takes_software: bool) -> Option<u32> {
    let _open = exit::enter();
    let host = Host::open(path)?;
    // SAFETY: the structure is complete, and nobody else has the instance.
    unsafe {
        let info = vk::InstanceCreateInfo::default();
        let instance = make(&host, &host.instance_extensions(), &info, Vec::new()).ok()?;
        let cards = cards(&instance, takes_software).unwrap_or_default();
        let version = |card: &vk::PhysicalDevice| instance.get_physical_device_properties(*card).api_version;
        let best = cards.iter().map(version).max().map(|version| version.min(NEWEST));
        instance.destroy_instance(None);
        best
    }
}

/// `vkCreateInstance`
pub unsafe fn create(v: &Vulkan, a: &Arguments) -> u64 {
    let host = v.host.instance_extensions();
    // SAFETY: the app gives the structure, and it stays during the call.
    let made = unsafe {
        let info = &*a.address::<vk::InstanceCreateInfo<'_>>(0);
        if info.enabled_layer_count > 0 {
            return result(vk::Result::ERROR_LAYER_NOT_PRESENT);
        }
        let names = lists::read(info.pp_enabled_extension_names, info.enabled_extension_count);
        match wanted(names, &visible(host.clone(), &OWN, v.app.names.is_some()), &OWN) {
            Ok(names) => make(&v.host, &host, info, names),
            Err(e) => return result(e),
        }
    };
    match made {
        Ok(instance) => {
            v.instances.lock().push(instance.handle());
            // SAFETY: the app gives room for the handle.
            unsafe { a.address::<vk::Instance>(2).write(instance.handle()) };
            result(vk::Result::SUCCESS)
        }
        Err(e) => {
            // The loader of the computer is there, and no driver.
            if e == vk::Result::ERROR_INCOMPATIBLE_DRIVER {
                (v.app.no_card)();
            }
            result(e)
        }
    }
}

/// `vkDestroyInstance`
pub unsafe fn destroy(v: &Vulkan, a: &Arguments) -> u64 {
    let instance: vk::Instance = handle(a.wide(0));
    let mut all = v.instances.lock();
    let Some(place) = all.iter().position(|i| *i == instance) else { return 0 };
    all.remove(place);
    // SAFETY: the instance is one of ours, and the app does not use it any more.
    unsafe { of(v, instance).destroy_instance(None) };
    0
}

/// The functions of an instance.
pub fn of(v: &Vulkan, instance: vk::Instance) -> ash::Instance {
    // SAFETY: the instance comes from this library.
    unsafe { ash::Instance::load(v.host.entry.static_fn(), instance) }
}

/// `vkEnumerateInstanceExtensionProperties`
pub unsafe fn extensions(v: &Vulkan, a: &Arguments) -> u64 {
    if a.wide(0) != 0 {
        return result(vk::Result::ERROR_LAYER_NOT_PRESENT);
    }
    let all = visible(v.host.instance_extensions(), &OWN, v.app.names.is_some());
    // SAFETY: the app gives both addresses.
    result(unsafe { lists::give(&all, a.address(1), a.address(2)) })
}

/// `vkEnumerateInstanceLayerProperties`
pub unsafe fn layers(_: &Vulkan, a: &Arguments) -> u64 {
    // SAFETY: the app gives the address.
    result(unsafe { lists::give::<vk::LayerProperties>(&[], a.address(0), std::ptr::null_mut()) })
}

/// `vkEnumerateDeviceLayerProperties`
pub unsafe fn device_layers(_: &Vulkan, a: &Arguments) -> u64 {
    // SAFETY: as above.
    result(unsafe { lists::give::<vk::LayerProperties>(&[], a.address(1), std::ptr::null_mut()) })
}

/// `vkEnumeratePhysicalDevices`
pub unsafe fn physical_devices(v: &Vulkan, a: &Arguments) -> u64 {
    let instance: vk::Instance = handle(a.wide(0));
    // SAFETY: the app gives the instance and both addresses.
    unsafe {
        match cards_of(v, instance) {
            Ok(all) => {
                if all.is_empty() {
                    (v.app.no_card)();
                }
                result(lists::give(&all, a.address(1), a.address(2)))
            }
            Err(e) => result(e),
        }
    }
}

/// The cards that an app sees. A phone has one, so the app gets the one that a game takes by itself when it can choose.
///
/// # Safety
///
/// The instance is one of ours.
pub unsafe fn cards_of(v: &Vulkan, instance: vk::Instance) -> Result<Vec<vk::PhysicalDevice>, vk::Result> {
    // SAFETY: by the promise of the caller.
    unsafe {
        let functions = of(v, instance);
        let mut all = cards(&functions, v.takes_software)?;
        if v.app.names.is_some() {
            let kind =
                |card: &vk::PhysicalDevice| functions.get_physical_device_properties(*card).device_type;
            let kinds: Vec<_> = all.iter().map(kind).collect();
            all = strongest(&kinds).map(|at| all[at]).into_iter().collect();
        }
        Ok(all)
    }
}

/// The place of the strongest card in a list, and the first one of several.
fn strongest(kinds: &[vk::PhysicalDeviceType]) -> Option<usize> {
    const ORDER: [vk::PhysicalDeviceType; 4] = [
        vk::PhysicalDeviceType::DISCRETE_GPU,
        vk::PhysicalDeviceType::INTEGRATED_GPU,
        vk::PhysicalDeviceType::VIRTUAL_GPU,
        vk::PhysicalDeviceType::OTHER,
    ];
    let rank = |at: &usize| ORDER.iter().position(|kind| *kind == kinds[*at]).unwrap_or(ORDER.len());
    (0..kinds.len()).min_by_key(rank)
}

/// The cards of an instance. A Vulkan on the processor is none, because our own OpenGL ES is faster there.
///
/// # Safety
///
/// The instance is one of ours.
unsafe fn cards(
    functions: &ash::Instance,
    takes_software: bool,
) -> Result<Vec<vk::PhysicalDevice>, vk::Result> {
    // SAFETY: by the promise of the caller.
    unsafe {
        let mut all = functions.enumerate_physical_devices()?;
        all.retain(|card| {
            let kind = functions.get_physical_device_properties(*card).device_type;
            takes_software || kind != vk::PhysicalDeviceType::CPU
        });
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_has_the_strongest_card() {
        use vk::PhysicalDeviceType as Kind;
        let of = |kinds: &[Kind]| strongest(kinds);
        assert_eq!(of(&[Kind::INTEGRATED_GPU, Kind::DISCRETE_GPU, Kind::DISCRETE_GPU, Kind::CPU]), Some(1));
        assert_eq!(of(&[Kind::CPU, Kind::INTEGRATED_GPU]), Some(1));
        assert_eq!((of(&[Kind::CPU]), of(&[])), (Some(0), None));
    }

    #[test]
    fn the_app_sees_what_a_phone_has() {
        let of = |name: &CStr| visible(Vec::new(), &[(name, 1)], false);
        let host = [c"VK_KHR_xcb_surface", c"VK_EXT_debug_utils", c"VK_KHR_get_physical_device_properties2"];
        let all = visible(host.iter().flat_map(|n| of(n)).collect(), &OWN, false);
        let names: Vec<_> = all.iter().map(|p| name(p).to_str().unwrap()).collect();
        assert_eq!(
            names,
            ["VK_KHR_get_physical_device_properties2", "VK_KHR_surface", "VK_KHR_android_surface"]
        );
        let ask = |names: &[&CStr]| {
            let names: Vec<_> = names.iter().map(|n| n.as_ptr()).collect();
            // SAFETY: these are texts of C.
            unsafe { wanted(&names, &all, &OWN) }
        };
        let two = [c"VK_KHR_android_surface", c"VK_KHR_get_physical_device_properties2"];
        assert_eq!(ask(&two), Ok(vec![two[1]]));
        assert_eq!(ask(&[c"VK_EXT_debug_utils"]), Err(vk::Result::ERROR_EXTENSION_NOT_PRESENT));
    }

    #[test]
    fn versions_stay_within_those_of_android() {
        let mut all = vk::PhysicalDeviceProperties2::default();
        all.properties.api_version = vk::make_api_version(0, 1, 4, 309);
        let (_, before) = version_in("vkGetPhysicalDeviceProperties2").unwrap();
        // SAFETY: the structure has the version there.
        unsafe { limit((&raw mut all).cast::<u32>().byte_add(before)) };
        assert_eq!(all.properties.api_version, vk::API_VERSION_1_3);
        let mut old = vk::make_api_version(0, 1, 1, 7);
        // SAFETY: this is a version.
        unsafe { limit(&mut old) };
        assert_eq!(old, vk::make_api_version(0, 1, 1, 7));
    }

    #[test]
    fn functions_of_other_systems_are_hidden() {
        for name in ["vkCreateXcbSurfaceKHR", "vkCreateDebugUtilsMessengerEXT", "vkQueuePresentKHR"] {
            assert!(is_hidden(name), "{name}");
        }
        for name in ["vkCmdDraw", "vkCreateImage", "vkCmdBeginRenderPass2KHR"] {
            assert!(!is_hidden(name), "{name}");
        }
    }
}
