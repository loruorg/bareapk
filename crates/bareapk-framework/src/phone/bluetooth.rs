//! Bluetooth. Without a word about it, the phone has none.

use bareapk_control::Phone;
use bareapk_control::phone::Bluetooth;

use super::Part;
use crate::device::Device;
use crate::services::bluetooth;

pub(super) const BLUETOOTH: Part = Part {
    works: &["bluetooth"],
    fill: |_, session, phone| {
        if exists(&session.device) {
            phone.bluetooth.is_on = phone.bluetooth.is_on.or(Some(true));
        }
    },
    heard: bluetooth::tell_change,
    announce: bluetooth::announce,
    ..Part::new("bluetooth")
};

pub(crate) fn exists_in(phone: &Phone) -> bool {
    phone.bluetooth != Bluetooth::default()
}

pub(crate) fn exists(device: &Device) -> bool {
    exists_in(&device.phone())
}
