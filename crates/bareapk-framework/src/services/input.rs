//! `IInputManager`: the touch screen and the virtual keyboard.

use std::sync::Arc;

use bareapk_control::{Event, PointerShape};
use bareapk_vm::{Env, Ref, Thrown};
use sha1::{Digest, Sha1};

use super::Context;
use crate::natives::view::keys;

const TOUCH_SCREEN: i32 = 1;
/// `KeyCharacterMap.VIRTUAL_KEYBOARD`.
const KEYBOARD: i32 = -1;
/// The keys that a phone has beside its screen: `KeyEvent.KEYCODE_VOLUME_UP`, `KEYCODE_VOLUME_DOWN` and `KEYCODE_POWER`.
const SIDE_KEYS: [i32; 3] = [24, 25, 26];
/// `InputDevice.SOURCE_KEYBOARD`.
const SOURCE_KEYBOARD: i32 = 0x101;
/// `InputDevice.SOURCE_TOUCHSCREEN`.
const SOURCE_TOUCH: i32 = 0x1002;

/// The number by which Android knows a device that is part of the phone again: made from its name without spaces, because it has no
/// maker and no product.
fn descriptor(unique: &str, name: &str) -> String {
    let text = format!(":0000:0000:{unique}name:{}", name.replace(char::is_whitespace, ""));
    Sha1::digest(text).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn device(env: &Env, session: &crate::session::Session, id: i32) -> Result<Ref, Thrown> {
    if id != TOUCH_SCREEN && id != KEYBOARD {
        return Ok(Ref::NULL);
    }
    const BUILDER: &str = "Landroid/view/InputDevice$Builder;";
    let builder = env.new_object("android/view/InputDevice$Builder", "()V", ())?;
    let int = |name: &str, value: i32| env.call::<Ref>(builder, name, &format!("(I){BUILDER}"), (value,));
    let text = |name: &str, value: &str| {
        let value = env.new_string(value)?;
        env.call::<Ref>(builder, name, &format!("(Ljava/lang/String;){BUILDER}"), (value,))
    };
    int("setId", id)?;
    if id == KEYBOARD {
        int("setSources", SOURCE_KEYBOARD)?;
        // `KEYBOARD_TYPE_ALPHABETIC`.
        int("setKeyboardType", 2)?;
        text("setName", "Virtual")?;
        text("setDescriptor", &descriptor("uniqueId:<virtual>", "Virtual"))?;
        let map = keys::object(env, keys::virtual_map(env))?;
        env.call::<Ref>(
            builder,
            "setKeyCharacterMap",
            &format!("(Landroid/view/KeyCharacterMap;){BUILDER}"),
            (map,),
        )?;
        return env.call(builder, "build", "()Landroid/view/InputDevice;", ());
    }
    int("setSources", SOURCE_TOUCH)?;
    // `KEYBOARD_TYPE_NONE`.
    int("setKeyboardType", 0)?;
    text("setName", "Touch screen")?;
    text("setDescriptor", &descriptor("", "Touch screen"))?;
    // Every device has a map of its keys, also one without keys.
    let map = keys::object(env, Arc::default())?;
    env.call::<Ref>(
        builder,
        "setKeyCharacterMap",
        &format!("(Landroid/view/KeyCharacterMap;){BUILDER}"),
        (map,),
    )?;
    let (width, height) = session.device.state().size();
    for (axis, most) in [(0, width as f32), (1, height as f32), (2, 1.0)] {
        let range = (axis, SOURCE_TOUCH, 0.0f32, most, 0.0f32, 0.0f32, 0.0f32);
        env.call::<Ref>(builder, "addMotionRange", &format!("(IIFFFFF){BUILDER}"), range)?;
    }
    env.call(builder, "build", "()Landroid/view/InputDevice;", ())
}

/// Writes for each key code if the device has the key.
fn has_keys(_: &(), env: &Env, _device: i32, _source: i32, keys: Ref, out: Ref) -> Result<bool, Thrown> {
    let (keys, out) = (env.elements::<i32>(keys)?, env.elements::<bool>(out)?);
    for (n, key) in keys.iter().enumerate().take(out.len()) {
        out.set(n, SIDE_KEYS.contains(&key));
    }
    Ok(true)
}

/// The shape for a number of `PointerIcon.TYPE_*`.
fn shape(kind: i32) -> PointerShape {
    use PointerShape as P;
    match kind {
        0 => P::Hidden,
        1001 => P::ContextMenu,
        1002 => P::Hand,
        1003 => P::Help,
        1004 => P::Wait,
        1006 => P::Cell,
        1007 => P::Cross,
        1008 | 1022 => P::Text,
        1009 => P::VerticalText,
        1010 => P::Alias,
        1011 => P::Copy,
        1012 => P::NoDrop,
        1013 => P::AllScroll,
        1014 => P::LeftRight,
        1015 => P::UpDown,
        1016 => P::TopRight,
        1017 => P::TopLeft,
        1018 => P::ZoomIn,
        1019 => P::ZoomOut,
        1020 => P::Grab,
        1021 => P::Grabbing,
        _ => P::Arrow,
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let session = context.session.clone();
    let host = session.host.clone();
    context
        .service(())
        .method("setPointerIconType", move |_: &(), _: &Env, kind: i32| {
            host.event(Event::Pointer { shape: shape(kind) });
        })
        .method("requestPointerCapture", |_: &(), env: &Env, window: Ref, on: bool| {
            super::window::windows(env).capture(env, window, on);
        })
        .method("getInputDeviceIds", |_: &(), env: &Env| env.new_array_from(&[KEYBOARD, TOUCH_SCREEN]))
        .method("getInputDevice", move |_: &(), env: &Env, id: i32| device(env, &session, id))
        .method("hasKeys", has_keys)
        // The host gives keys by their place already.
        .method("getKeyCodeForKeyLocation", |_: &(), _: &Env, _device: i32, key: i32| key)
        .method("isInputDeviceEnabled", |_: &(), _: &Env, _id: i32| true)
        .method("registerInputDevicesChangedListener", |_: &(), _: &Env| {})
        .method("getVelocityTrackerStrategy", |_: &(), _: &Env| Ref::NULL)
        .method("isInTabletMode", |_: &(), _: &Env| -1)
        .method("injectInputEvent", |_: &(), env: &Env, event: Ref, mode: i32| {
            super::inject::inject(env, event, mode)
        })
        // Everything here belongs to one user, so there is no other target.
        .method("injectInputEventToTarget", |_: &(), env: &Env, event: Ref, mode: i32, _uid: i32| {
            super::inject::inject(env, event, mode)
        })
        .method("isMicMuted", |_: &(), _: &Env| -1)
        .build(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_virtual_keyboard_has_the_number_of_all_phones() {
        assert_eq!(descriptor("uniqueId:<virtual>", "Virtual"), "a718a782d34bc767f4689c232d64d527998ea7fd");
        assert_eq!(descriptor("", "Touch screen"), descriptor("", "Touchscreen"));
    }
}
