//! What a card says about itself when the app is to see the card of a phone: its name, its numbers and its driver. What it can do
//! stays as it is, because that has to work.

use std::ffi::{CStr, c_char};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::mem::offset_of;

use ash::vk;

use crate::call::Arguments;
use crate::functions::{Next, Vulkan};
use crate::host::handle;
use crate::packed::Around;
use crate::{instance, lists};

/// The card of a phone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Names {
    /// At most [`MOST_LETTERS`](Self::MOST_LETTERS) bytes.
    pub name: String,
    pub vendor: u32,
    pub device: u32,
    /// The version of the driver, as its maker counts.
    pub driver: u32,
    /// The release of the driver in words.
    pub release: String,
    /// The version of Vulkan, if the card of the computer has it too.
    pub version: Option<u32>,
}

/// Makers of the chips of phones by their number, with the number of their driver.
const MAKERS: [(u32, vk::DriverId, &str); 4] = [
    (0x13b5, vk::DriverId::ARM_PROPRIETARY, "arm"),
    (0x5143, vk::DriverId::QUALCOMM_PROPRIETARY, "qualcomm"),
    (0x1010, vk::DriverId::IMAGINATION_PROPRIETARY, "imagination"),
    (0x144d, vk::DriverId::SAMSUNG_PROPRIETARY, "samsung"),
];

/// Beginnings of the names of extensions that only cards of computers have, or that say where the card is in one.
const OF_COMPUTERS: [&str; 9] = [
    "VK_NV_",
    "VK_NVX_",
    "VK_AMD_",
    "VK_AMDX_",
    "VK_INTEL_",
    "VK_MESA_",
    "VK_VALVE_",
    "VK_EXT_pci_bus_info",
    "VK_EXT_physical_device_drm",
];

impl Names {
    /// Vulkan has room for so many bytes of a name, without the zero behind it.
    pub const MOST_LETTERS: usize = vk::MAX_PHYSICAL_DEVICE_NAME_SIZE - 1;

    /// The number of a maker of chips for phones, from what it says in OpenGL. 0 for one that nobody knows.
    pub fn vendor_of(maker: &str) -> u32 {
        let maker = maker.to_lowercase();
        MAKERS.iter().find(|(_, _, word)| maker.contains(word)).map_or(0, |(number, ..)| *number)
    }

    /// The version that an app sees on a card with this one: both without what is behind the second point decide.
    pub fn version_with(&self, card: u32) -> u32 {
        self.version.filter(|own| own >> 12 <= card >> 12).unwrap_or(card)
    }

    /// If an app can see an extension of the computer.
    pub(crate) fn shows(extension: &CStr) -> bool {
        let name = extension.to_string_lossy();
        !OF_COMPUTERS.iter().any(|start| name.starts_with(start))
    }

    fn maker(&self) -> vk::DriverId {
        let known = MAKERS.iter().find(|(number, ..)| *number == self.vendor);
        known.map_or(vk::DriverId::from_raw(0), |(_, driver, _)| *driver)
    }

    /// A number for the card that is always the same one for this phone. The one of the computer would tell two computers apart.
    fn uuid(&self, of: &str) -> [u8; vk::UUID_SIZE] {
        let half = |part: u8| {
            let mut hasher = DefaultHasher::new();
            (self, of, part).hash(&mut hasher);
            hasher.finish()
        };
        (u128::from(half(0)) << 64 | u128::from(half(1))).to_le_bytes()
    }

    fn write(&self, p: &mut vk::PhysicalDeviceProperties) {
        p.api_version = self.version_with(p.api_version);
        p.driver_version = self.driver;
        p.vendor_id = self.vendor;
        p.device_id = self.device;
        p.device_type = vk::PhysicalDeviceType::INTEGRATED_GPU;
        write_text(&mut p.device_name, &self.name);
    }

    /// What a chain of structures says about the card and its driver.
    ///
    /// # Safety
    ///
    /// `chain` is a chain of structures as Vulkan has them, and the driver has filled it.
    unsafe fn write_chain(&self, chain: *const std::ffi::c_void, version: u32) {
        let (device, driver) = (self.uuid("device"), self.uuid("driver"));
        let passed = vk::ConformanceVersion {
            major: vk::api_version_major(version) as u8,
            minor: vk::api_version_minor(version) as u8,
            ..Default::default()
        };
        // Both pairs of structures have the same fields.
        macro_rules! driver {
            ($kind:ident, $of:ident) => {
                if let Some(p) = lists::find(chain, vk::StructureType::$kind).cast::<vk::$of<'_>>().as_mut() {
                    p.driver_id = self.maker();
                    write_text(&mut p.driver_name, &self.name);
                    write_text(&mut p.driver_info, &self.release);
                    p.conformance_version = passed;
                }
            };
        }
        macro_rules! place {
            ($kind:ident, $of:ident) => {
                if let Some(p) = lists::find(chain, vk::StructureType::$kind).cast::<vk::$of<'_>>().as_mut() {
                    (p.device_uuid, p.driver_uuid) = (device, driver);
                    (p.device_luid, p.device_luid_valid) = ([0; vk::LUID_SIZE], vk::FALSE);
                    p.device_node_mask = 0;
                }
            };
        }
        // SAFETY: by the promise of the caller.
        unsafe {
            driver!(PHYSICAL_DEVICE_DRIVER_PROPERTIES, PhysicalDeviceDriverProperties);
            driver!(PHYSICAL_DEVICE_VULKAN_1_2_PROPERTIES, PhysicalDeviceVulkan12Properties);
            place!(PHYSICAL_DEVICE_ID_PROPERTIES, PhysicalDeviceIDProperties);
            place!(PHYSICAL_DEVICE_VULKAN_1_1_PROPERTIES, PhysicalDeviceVulkan11Properties);
        }
    }
}

/// Writes as much of a text as there is room for, and a zero.
fn write_text(to: &mut [c_char], text: &str) {
    to.fill(0);
    let room = to.len() - 1;
    let end = (0..=text.len().min(room)).rev().find(|at| text.is_char_boundary(*at)).unwrap_or(0);
    to.iter_mut().zip(text[..end].bytes()).for_each(|(to, from)| *to = from as c_char);
}

/// `vkGetPhysicalDeviceProperties`
unsafe fn properties(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the address, and the computer writes there.
    unsafe {
        next.call(a);
        if let Some(names) = &v.app.names {
            names.write(&mut *a.address(1));
        }
    }
    0
}

/// `vkGetPhysicalDeviceProperties2`
unsafe fn properties_2(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: as above, and the structure can have a chain.
    unsafe {
        next.call(a);
        if let Some(names) = &v.app.names {
            let all = &mut *a.address::<vk::PhysicalDeviceProperties2<'_>>(1);
            names.write(&mut all.properties);
            names.write_chain(all.p_next, all.properties.api_version);
        }
    }
    0
}

/// `vkEnumeratePhysicalDeviceGroups`: the one card of a phone is a group of its own.
unsafe fn groups(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    if v.app.names.is_none() {
        // SAFETY: the app gives the addresses, and the computer writes there.
        return unsafe { next.call(a) };
    }
    // SAFETY: the app gives the instance, the address of the number of groups, and null or room for so many of them.
    let result = unsafe {
        instance::cards_of(v, handle(a.wide(0))).map_or_else(
            |error| error,
            |cards| {
                let (count, to) =
                    (&mut *a.address::<u32>(1), a.address::<vk::PhysicalDeviceGroupProperties<'_>>(2));
                if to.is_null() {
                    *count = cards.len() as u32;
                    return vk::Result::SUCCESS;
                }
                let room = (*count as usize).min(cards.len());
                for (at, card) in cards.iter().take(room).enumerate() {
                    // What the app has chained to it stays.
                    let group = &mut *to.add(at);
                    (group.physical_device_count, group.subset_allocation) = (1, vk::FALSE);
                    group.physical_devices[0] = *card;
                }
                *count = room as u32;
                if room < cards.len() { vk::Result::INCOMPLETE } else { vk::Result::SUCCESS }
            },
        )
    };
    instance::result(result)
}

/// The same bytes with the numbers of another card, if they begin with those of `from`. An app compares them with those of its card, and
/// the driver with its own.
fn with_numbers(bytes: &mut [u8], from: (u32, u32), to: (u32, u32)) {
    let at = offset_of!(vk::PipelineCacheHeaderVersionOne, vendor_id);
    let Some(numbers) = bytes.get_mut(at..at + 8) else { return };
    let words = |(vendor, device): (u32, u32)| (u64::from(device) << 32 | u64::from(vendor)).to_le_bytes();
    if numbers == words(from) {
        numbers.copy_from_slice(&words(to));
    }
}

/// The numbers of the card of the computer behind a device of the app.
unsafe fn numbers(v: &Vulkan, device: u64) -> Option<(u32, u32)> {
    let card = v.device(device)?.card;
    let instance = v.instances.lock().last().copied()?;
    // SAFETY: the card is one of the last instance.
    let p = unsafe { instance::of(v, instance).get_physical_device_properties(card) };
    Some((p.vendor_id, p.device_id))
}

/// `vkGetPipelineCacheData`
unsafe fn cache_data(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the size and the room for so many bytes, and the driver says how many it has written.
    unsafe {
        let result = next.call(a);
        if let (Some(names), Some(size)) = (&v.app.names, a.address::<usize>(2).as_ref())
            && result as i32 >= 0
            && a.wide(3) != 0
            && let Some(own) = numbers(v, a.wide(0))
        {
            let bytes = std::slice::from_raw_parts_mut(a.address::<u8>(3), *size);
            with_numbers(bytes, own, (names.vendor, names.device));
        }
        result
    }
}

/// `vkCreatePipelineCache`
unsafe fn create_cache(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the structure, with the address and the size of what it has kept.
    unsafe {
        let Some(info) = a.address::<vk::PipelineCacheCreateInfo<'_>>(1).as_ref() else {
            return next.call(a);
        };
        let (Some(names), Some(own)) = (&v.app.names, numbers(v, a.wide(0))) else { return next.call(a) };
        let mut bytes = lists::read(info.p_initial_data.cast::<u8>(), info.initial_data_size as u32).to_vec();
        with_numbers(&mut bytes, (names.vendor, names.device), own);
        let info = vk::PipelineCacheCreateInfo {
            initial_data_size: bytes.len(),
            p_initial_data: bytes.as_ptr().cast(),
            ..*info
        };
        next.call(&a.with(1, std::ptr::from_ref(&info) as u64))
    }
}

/// The function that runs in place of one of the computer.
pub(crate) fn around(name: &str) -> Option<Around> {
    Some(match name.strip_suffix("KHR").unwrap_or(name) {
        "vkGetPhysicalDeviceProperties" => properties,
        "vkGetPhysicalDeviceProperties2" => properties_2,
        "vkEnumeratePhysicalDeviceGroups" => groups,
        "vkGetPipelineCacheData" => cache_data,
        "vkCreatePipelineCache" => create_cache,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone() -> Names {
        Names {
            name: "Mali-G715".into(),
            vendor: 0x13b5,
            device: 0xb800_0000,
            driver: 7,
            release: "v1.r47p0".into(),
            version: Some(vk::make_api_version(0, 1, 2, 9)),
        }
    }

    #[test]
    fn each_structure_names_the_card_of_the_phone() {
        let mut ids = vk::PhysicalDeviceIDProperties { device_luid_valid: vk::TRUE, ..Default::default() };
        let mut driver = vk::PhysicalDeviceDriverProperties::default();
        write_text(&mut driver.driver_name, "a card of a computer, and its name is long");
        driver.p_next = (&raw mut ids).cast();
        let mut all = vk::PhysicalDeviceProperties {
            api_version: vk::make_api_version(0, 1, 3, 280),
            ..Default::default()
        };
        phone().write(&mut all);
        // SAFETY: both structures stay until the end.
        unsafe { phone().write_chain((&raw const driver).cast(), all.api_version) };
        assert_eq!(all.device_name_as_c_str(), Ok(c"Mali-G715"));
        assert_eq!((all.vendor_id, all.device_id, all.driver_version), (0x13b5, 0xb800_0000, 7));
        assert_eq!(
            (all.api_version, all.device_type),
            (phone().version.unwrap(), vk::PhysicalDeviceType::INTEGRATED_GPU)
        );
        assert_eq!(driver.driver_name_as_c_str(), Ok(c"Mali-G715"));
        assert_eq!(driver.driver_info_as_c_str(), Ok(c"v1.r47p0"));
        assert_eq!(driver.driver_id, vk::DriverId::ARM_PROPRIETARY);
        assert_eq!((ids.device_luid_valid, ids.device_uuid), (vk::FALSE, phone().uuid("device")));
        assert_ne!(ids.device_uuid, ids.driver_uuid);
    }

    #[test]
    fn a_version_that_the_card_lacks_is_not_shown() {
        let (old, new) = (vk::make_api_version(0, 1, 1, 200), vk::make_api_version(0, 1, 2, 3));
        assert_eq!(phone().version_with(old), old);
        assert_eq!(phone().version_with(new), phone().version.unwrap());
        assert_eq!(Names::default().version_with(new), new);
    }

    #[test]
    fn what_a_driver_keeps_goes_both_ways() {
        let (computer, seen) = ((0x10de, 0x2d04), (0x13b5, 0xb800_0000));
        let mut bytes: Vec<u8> = (0..40).collect();
        let strange = bytes.clone();
        with_numbers(&mut bytes, computer, seen);
        assert_eq!(bytes, strange);
        bytes[8..12].copy_from_slice(&computer.0.to_le_bytes());
        bytes[12..16].copy_from_slice(&computer.1.to_le_bytes());
        let first = bytes.clone();
        with_numbers(&mut bytes, computer, seen);
        assert_eq!(bytes[8..16], [0xb5, 0x13, 0, 0, 0, 0, 0, 0xb8]);
        with_numbers(&mut bytes, seen, computer);
        assert_eq!(bytes, first);
        with_numbers(&mut bytes[..12], computer, seen);
        assert_eq!(bytes, first);
    }

    #[test]
    fn makers_are_known_by_their_word() {
        for (word, number) in
            [("ARM", 0x13b5), ("Qualcomm", 0x5143), ("Imagination Technologies", 0x1010), ("NVIDIA", 0)]
        {
            assert_eq!(Names::vendor_of(word), number, "{word}");
        }
        let shown =
            [c"VK_KHR_maintenance4", c"VK_EXT_robustness2", c"VK_NV_mesh_shader", c"VK_EXT_pci_bus_info"];
        assert_eq!(shown.map(Names::shows), [true, true, false, false]);
    }
}
