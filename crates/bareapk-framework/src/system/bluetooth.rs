//! The question if an app may switch Bluetooth on or off.

use bareapk_vm::{Env, Ref, Thrown};

use super::ui::{self, Answer, Dialog};
use crate::java;
use crate::services::bluetooth;

/// `BluetoothAdapter.ACTION_REQUEST_ENABLE` and `ACTION_REQUEST_DISABLE`.
pub(super) const ON: &str = "android.bluetooth.adapter.action.REQUEST_ENABLE";
pub(super) const OFF: &str = "android.bluetooth.adapter.action.REQUEST_DISABLE";

/// Without it nobody answers the question, as on a phone.
pub(super) fn exists(env: &Env) -> bool {
    crate::phone::bluetooth::exists(&crate::session::session(env).device)
}

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let action = java::text_field(env, ui::intent(env, activity)?, "mAction")?;
    let is_on = action.as_deref() != Some(OFF);
    let session = crate::session::session(env);
    let yes = |env: &Env, activity: Ref| {
        ui::finish(env, activity, env.new_object("android/content/Intent", "()V", ())?)
    };
    if bluetooth::is_on(&session) == is_on {
        return yes(env, activity);
    }
    let title = format!("{} wants to turn {} Bluetooth", session.app.label, if is_on { "on" } else { "off" });
    let dialog = Dialog { title: &title, yes: Some("Allow"), no: Some("Deny"), ..Dialog::default() };
    let screen = env.global(activity);
    ui::dialog(env, activity, &dialog, move |env, answer| match answer {
        Answer::Yes => {
            bluetooth::set(env, &session, is_on);
            yes(env, screen.get(env))
        }
        _ => ui::finish(env, screen.get(env), Ref::NULL),
    })
}
