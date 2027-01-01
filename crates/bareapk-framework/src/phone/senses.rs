//! Sensors and cameras.

use std::sync::Arc;

use bareapk_control::Phone;
use bareapk_vm::Vm;

use super::Part;
use crate::{sensors, services};

pub(super) const SENSORS: Part = Part {
    works: &["sensors"],
    fill: |vm, _, phone| fill(vm, phone),
    heard: |env, _| {
        sensors::changed(env.vm());
        Ok(())
    },
    ..Part::new("sensors")
};
pub(super) const CAMERAS: Part =
    Part { works: &["cameras"], heard: services::camera::tell_change, ..Part::new("cameras") };

fn fill(vm: &Arc<Vm>, phone: &mut Phone) {
    phone.sensors = Some(sensors::of_phone(vm));
}
