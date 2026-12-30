//! The natives of the framework that static initializers may call while a start image is made, see
//! [`ahead`](bareapk_vm::ClassNatives::ahead).

use bareapk_vm::Registry;

pub(super) fn register(reg: &mut Registry) {
    let get = ["native_get", "native_get_int", "native_get_long", "native_get_boolean"];
    reg.class("android/os/SystemProperties").ahead_if(&get, |env, args| {
        let name = env.text_of_argument(args, 0)?;
        (name.starts_with("persist.") || name == "ro.sf.lcd_density").then(|| format!("the property {name}"))
    });
}
