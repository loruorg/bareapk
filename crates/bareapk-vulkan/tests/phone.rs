//! The card says that it is the one of a phone, in each way that an app can ask.
//!
//! `VULKAN=FILE` names the library with Vulkan, for a Mac. A Vulkan on the processor counts.

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ash::vk;
use bareapk_vulkan::{Connections, Names, Vulkan};
use common::{Caller, at, open, to};

const PHONE: (u32, u32) = (0x13b5, 0xb800_0000);

fn caller(names: Option<Names>) -> Option<Caller> {
    let connections = Connections {
        windows: Box::new(|_| None),
        unpack: |_, _, _, _, _| Vec::new(),
        missing: Box::new(|what| panic!("missing: {what}")),
        no_card: Box::new(|| {}),
        names,
    };
    let file = std::env::var_os("VULKAN").map(PathBuf::from);
    Some(Caller(Arc::new(Vulkan::open(file.as_deref(), true, connections)?)))
}

/// What the driver has kept of no pipeline at all: its head.
fn kept(v: &Caller, device: u64, start: &[u8]) -> Vec<u8> {
    let info = vk::PipelineCacheCreateInfo::default().initial_data(start);
    let (mut cache, mut size) = (0u64, 0usize);
    v.good("vkCreatePipelineCache", &[device, at(&info), 0, to(&mut cache)]);
    v.good("vkGetPipelineCacheData", &[device, cache, to(&mut size), 0]);
    let mut bytes = vec![0u8; size];
    v.good("vkGetPipelineCacheData", &[device, cache, to(&mut size), bytes.as_mut_ptr() as u64]);
    v.run("vkDestroyPipelineCache", &[device, cache, 0]);
    bytes.truncate(size);
    bytes
}

fn numbers(bytes: &[u8]) -> (u32, u32) {
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    (word(8), word(12))
}

#[test]
fn an_app_reads_the_card_of_a_phone() {
    let names = Names {
        name: "Mali-G715".into(),
        vendor: PHONE.0,
        device: PHONE.1,
        driver: 0xb80_0000,
        release: "v1.r47p0-01eac0".into(),
        version: Some(vk::make_api_version(0, 1, 1, 177)),
    };
    let Some(v) = caller(Some(names)) else {
        eprintln!("skipped: this computer has no Vulkan");
        return;
    };
    let Some((instance, card, _, device, _)) = open(&v) else {
        eprintln!("skipped: this computer has no card for Vulkan");
        return;
    };
    // A phone has one card, also when this computer has more.
    let mut count = 0u32;
    v.good("vkEnumeratePhysicalDevices", &[instance, to(&mut count), 0]);
    assert_eq!(count, 1);
    let mut group = vk::PhysicalDeviceGroupProperties::default();
    // An instance of the first version can be without these.
    let groups = ["vkEnumeratePhysicalDeviceGroups", "vkEnumeratePhysicalDeviceGroupsKHR"];
    for name in groups.into_iter().filter(|name| v.0.find(name).is_some()) {
        v.good(name, &[instance, to(&mut count), 0]);
        v.good(name, &[instance, to(&mut count), to(&mut group)]);
        assert_eq!((count, group.physical_device_count), (1, 1));
        assert_eq!(ash::vk::Handle::as_raw(group.physical_devices[0]), card);
    }

    let mut driver = vk::PhysicalDeviceDriverProperties::default();
    let mut ids = vk::PhysicalDeviceIDProperties::default();
    let mut all = vk::PhysicalDeviceProperties2::default().push_next(&mut driver).push_next(&mut ids);
    v.run("vkGetPhysicalDeviceProperties2", &[card, to(&mut all)]);
    let seen = all.properties;
    let mut old = vk::PhysicalDeviceProperties::default();
    v.run("vkGetPhysicalDeviceProperties", &[card, to(&mut old)]);
    for p in [seen, old] {
        assert_eq!(p.device_name_as_c_str(), Ok(c"Mali-G715"));
        assert_eq!((p.vendor_id, p.device_id, p.driver_version), (PHONE.0, PHONE.1, 0xb80_0000));
        assert_eq!(p.api_version, vk::make_api_version(0, 1, 1, 177));
        assert_eq!(p.device_type, vk::PhysicalDeviceType::INTEGRATED_GPU);
    }
    assert_eq!(driver.driver_name_as_c_str(), Ok(c"Mali-G715"));
    assert_eq!(driver.driver_info_as_c_str(), Ok(c"v1.r47p0-01eac0"));
    assert_eq!((driver.driver_id, ids.device_luid_valid), (vk::DriverId::ARM_PROPRIETARY, vk::FALSE));

    let mut count = 0u32;
    v.good("vkEnumerateDeviceExtensionProperties", &[card, 0, to(&mut count), 0]);
    let mut list = vec![vk::ExtensionProperties::default(); count as usize];
    let room = list.as_mut_ptr() as u64;
    v.good("vkEnumerateDeviceExtensionProperties", &[card, 0, to(&mut count), room]);
    for p in &list {
        let name = p.extension_name_as_c_str().unwrap().to_string_lossy();
        let of_computers = ["VK_NV_", "VK_NVX_", "VK_AMD_", "VK_INTEL_", "VK_EXT_pci_bus_info"];
        assert!(!of_computers.iter().any(|start| name.starts_with(start)), "{name}");
    }

    // An app keeps these bytes and looks at the numbers in them before it gives them back.
    let first = kept(&v, device, &[]);
    assert_eq!(numbers(&first), PHONE);
    assert_eq!(numbers(&kept(&v, device, &first)), PHONE);

    v.run("vkDestroyDevice", &[device, 0]);
    v.run("vkDestroyInstance", &[instance, 0]);
    assert!(v.0.end(Duration::from_secs(30)));
}
