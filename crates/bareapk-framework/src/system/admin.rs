//! The question whether the app may be an administrator of the device.

use bareapk_vm::{Env, Ref, Thrown};

use super::ui::{self, Answer, Dialog};
use crate::java;
use crate::services::admin;

pub(super) const ACTION: &str = "android.app.action.ADD_DEVICE_ADMIN";
/// `DevicePolicyManager.EXTRA_DEVICE_ADMIN` and `EXTRA_ADD_EXPLANATION`.
const COMPONENT: &str = "android.app.extra.DEVICE_ADMIN";
const EXPLANATION: &str = "android.app.extra.ADD_EXPLANATION";

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let intent = ui::intent(env, activity)?;
    let component = ui::object_extra(env, intent, COMPONENT)?;
    if component.is_null() || admin::is_active(env, component)? {
        // `Activity.RESULT_OK` when there is nothing left to ask.
        env.call::<()>(activity, "setResult", "(I)V", (if component.is_null() { 0 } else { -1 },))?;
        return env.call(activity, "finish", "()V", ());
    }
    let label = crate::session::session(env).app.label.clone();
    let key = env.new_string(EXPLANATION)?;
    let types = "(Ljava/lang/String;)Ljava/lang/CharSequence;";
    let why = java::string(env, env.call(intent, "getCharSequenceExtra", types, (key,))?)?;
    let what = "It can then turn the screen off, and erase its data and end.";
    let message = why.map_or_else(|| what.to_owned(), |why| format!("{why}\n\n{what}"));
    let (screen, component) = (env.global(activity), env.global(component));
    let dialog = Dialog {
        title: &format!("Make {label} an administrator?"),
        message: Some(&message),
        view: None,
        last_field: None,
        items: &[],
        yes: Some("Activate"),
        no: Some("Cancel"),
    };
    ui::dialog(env, activity, &dialog, move |env, answer| {
        let is_yes = matches!(answer, Answer::Yes);
        if is_yes {
            admin::switch(env, component.get(env), true)?;
        }
        env.call::<()>(screen.get(env), "setResult", "(I)V", (if is_yes { -1 } else { 0 },))?;
        env.call(screen.get(env), "finish", "()V", ())
    })
}
