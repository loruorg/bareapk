//! The question if an app may be the one for something, for example for text messages or for calls.

use bareapk_vm::{Env, Ref, Thrown};

use super::ui::{self, Answer, Dialog};
use crate::java;
use crate::services::at_first;
use crate::services::roles::{ASSISTANT, BROWSER, DIALER, HOME, SMS, roles};

pub(super) const ACTION: &str = "android.app.role.action.REQUEST_ROLE";
/// The question of older apps, which is about text messages.
pub(super) const OF_MESSAGES: &str = "android.provider.Telephony.ACTION_CHANGE_DEFAULT";
/// The same about calls.
pub(super) const OF_CALLS: &str = "android.telecom.action.CHANGE_DEFAULT_DIALER";

fn name_of(role: &str) -> &'static str {
    match role {
        HOME => "home app",
        BROWSER => "browser app",
        SMS => "SMS app",
        DIALER => "phone app",
        ASSISTANT => "assistant app",
        _ => "app",
    }
}

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let session = crate::session::session(env);
    let intent = ui::intent(env, activity)?;
    let action = java::text_field(env, intent, "mAction")?;
    let role = match action.as_deref() {
        Some(OF_MESSAGES) => SMS.to_owned(),
        Some(OF_CALLS) => DIALER.to_owned(),
        _ => ui::text_extra(env, intent, "android.intent.extra.ROLE_NAME")?.unwrap_or_default(),
    };
    let caller: Ref = env.call(activity, "getCallingPackage", "()Ljava/lang/String;", ())?;
    let caller = java::string(env, caller)?.unwrap_or_else(|| session.app.package().to_owned());
    let done = |env: &Env| env.new_object("android/content/Intent", "()V", ());
    let (holder, is_able) = at_first(env, |env| {
        let roles = roles(env);
        Ok((roles.holder(&role), roles.is_available(&role) && roles.is_able(&caller, &role)))
    })?;
    if holder.as_ref() == Some(&caller) {
        return ui::finish(env, activity, done(env)?);
    }
    // As on a phone, an app that cannot have the role hears no at once.
    if !is_able {
        return ui::finish(env, activity, Ref::NULL);
    }
    let label = session.package(&caller).map_or_else(|| caller.clone(), |app| app.label.clone());
    let title = format!("Set {label} as your default {}?", name_of(&role));
    let no = ui::text(env, activity, "cancel")?;
    let dialog = Dialog { title: &title, yes: Some("Set as default"), no: Some(&no), ..Dialog::default() };
    let screen = env.global(activity);
    ui::dialog(env, activity, &dialog, move |env, answer| {
        let choose = |env: &Env| roles(env).choose(env, &role, Some(&caller));
        let is_chosen = answer == Answer::Yes && at_first(env, choose)?;
        ui::finish(env, screen.get(env), if is_chosen { done(env)? } else { Ref::NULL })
    })
}
