//! `IInputManager`: the touch screen and the virtual keyboard.

use bareapk_vm::{Env, Ref, Service, Thrown};

use super::Context;

const TOUCH_SCREEN: i32 = 1;
/// `InputDevice.SOURCE_TOUCHSCREEN`.
const SOURCE_TOUCH: i32 = 0x1002;

fn device(env: &Env, session: &crate::session::Session, id: i32) -> Result<Ref, Thrown> {
    if id != TOUCH_SCREEN {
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
    Service::new(context.class, "android/os/Binder", &[context.interface], ())
        .method("getInputDeviceIds", |_: &(), env: &Env| env.new_array_from(&[TOUCH_SCREEN]))
        .method("getInputDevice", move |_: &(), env: &Env, id: i32| device(env, &session, id))
        .method("isInputDeviceEnabled", |_: &(), _: &Env, id: i32| id == TOUCH_SCREEN)
        .method("registerInputDevicesChangedListener", |_: &(), _: &Env| {})
        .method("getVelocityTrackerStrategy", |_: &(), _: &Env| Ref::NULL)
        .method("isInTabletMode", |_: &(), _: &Env| -1)
        .method("isMicMuted", |_: &(), _: &Env| -1)
        .build(env)
}
