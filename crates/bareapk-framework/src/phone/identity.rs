//! Who made the phone and which one it is.

use std::sync::Arc;

use bareapk_control::Phone;
use bareapk_vm::Vm;

use super::Part;
use crate::services::provider::settings;
use crate::session::Session;

pub(super) const IDENTITY: Part = Part { works: &["identity"], fill, ..Part::new("identity") };

/// The process of the home screen. The makers of phones have their own, and the others take that of Android.
pub(crate) fn home_process(phone: &Phone) -> &'static str {
    if !phone.is_named() {
        return "com.bareapk.home";
    }
    match phone.identity.brand.as_deref().unwrap_or_default().to_ascii_lowercase().as_str() {
        "google" => "com.google.android.apps.nexuslauncher",
        "samsung" => "com.sec.android.app.launcher",
        "xiaomi" | "redmi" | "poco" => "com.miui.home",
        _ => "com.android.launcher3",
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_with_a_name_has_the_home_screen_of_its_maker() {
        let of = |brand: &str| {
            let mut phone = Phone::default();
            (phone.identity.brand, phone.identity.device) = (Some(brand.to_owned()), Some("one".to_owned()));
            home_process(&phone)
        };
        assert_eq!(home_process(&Phone::default()), "com.bareapk.home");
        assert_eq!((of("google"), of("Xiaomi")), ("com.google.android.apps.nexuslauncher", "com.miui.home"));
        assert_eq!(of("nobody knows it"), "com.android.launcher3");
    }
}
