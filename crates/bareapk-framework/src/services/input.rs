//! `IInputManager`: the touch screen and the virtual keyboard.

use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use crate::natives::view::keys;

const TOUCH_SCREEN: i32 = 1;
/// `KeyCharacterMap.VIRTUAL_KEYBOARD`.
const KEYBOARD: i32 = -1;
/// `InputDevice.SOURCE_KEYBOARD`.
const SOURCE_KEYBOARD: i32 = 0x101;
/// `InputDevice.SOURCE_TOUCHSCREEN`.
const SOURCE_TOUCH: i32 = 0x1002;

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
        text("setDescriptor", "bareapk-virtual-keyboard")?;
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
    text("setDescriptor", "bareapk-touch-screen")?;
    let (width, height) = session.device.state().size();
    for (axis, most) in [(0, width as f32), (1, height as f32), (2, 1.0)] {
        let range = (axis, SOURCE_TOUCH, 0.0f32, most, 0.0f32, 0.0f32, 0.0f32);
        env.call::<Ref>(builder, "addMotionRange", &format!("(IIFFFFF){BUILDER}"), range)?;
    }
    env.call(builder, "build", "()Landroid/view/InputDevice;", ())
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let session = context.session.clone();
    context
        .service(())
        .method("getInputDeviceIds", |_: &(), env: &Env| env.new_array_from(&[KEYBOARD, TOUCH_SCREEN]))
        .method("getInputDevice", move |_: &(), env: &Env, id: i32| device(env, &session, id))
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
