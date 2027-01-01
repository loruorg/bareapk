//! Who made the phone and which one it is.

use std::sync::Arc;

use bareapk_control::Phone;
use bareapk_vm::Vm;

use super::Part;
use crate::services::provider::settings;
use crate::session::Session;

pub(super) const IDENTITY: Part = Part {
    works: &[
        "identity.brand",
        "identity.manufacturer",
        "identity.model",
        "identity.device",
        "identity.product",
        "identity.board",
        "identity.hardware",
        "identity.platform",
        "identity.soc_manufacturer",
        "identity.soc_model",
        "identity.bootloader",
        "identity.radio",
        "identity.android_id",
        "identity.name",
    ],
    fill,
    ..Part::new("identity")
};

/// The values that the app sees now, where nobody has given any. [`properties`](super::properties) makes them.
fn fill(vm: &Arc<Vm>, session: &Session, phone: &mut Phone) {
    let who = &mut phone.identity;
    for (place, name) in [
        (&mut who.brand, "ro.product.brand"),
        (&mut who.manufacturer, "ro.product.manufacturer"),
        (&mut who.model, "ro.product.model"),
        (&mut who.device, "ro.product.device"),
        (&mut who.product, "ro.product.name"),
        (&mut who.board, "ro.product.board"),
        (&mut who.hardware, "ro.hardware"),
        (&mut who.platform, "ro.board.platform"),
        (&mut who.soc_manufacturer, "ro.soc.manufacturer"),
        (&mut who.soc_model, "ro.soc.model"),
        (&mut who.bootloader, "ro.bootloader"),
        (&mut who.radio, "gsm.version.baseband"),
    ] {
        if place.is_none() {
            *place = session.os.property(name).filter(|value| !value.is_empty());
        }
    }
    if who.name.is_none() {
        who.name = settings::of(vm).and_then(|all| all.get("global", "device_name"));
    }
}
