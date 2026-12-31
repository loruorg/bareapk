//! The question whether the app may use something. A person answers it in a dialog.

use std::sync::Arc;

use bareapk_vm::{Env, Ref, Registry, Thrown};

use super::ui::{self, Answer, Dialog};
use crate::java;
use crate::permission::is_dangerous;

const NAMES: &str = "android.content.pm.extra.REQUEST_PERMISSIONS_NAMES";
const RESULTS: &str = "android.content.pm.extra.REQUEST_PERMISSIONS_RESULTS";
/// Apps ask for it after the other permissions of the location, and phones have an answer of its own for it.
const ALWAYS: &str = "android.permission.ACCESS_BACKGROUND_LOCATION";
/// The answer that allows it. Apps get it from `PackageManager.getBackgroundPermissionOptionLabel` for their explanations.
const ALL_THE_TIME: &str = "Allow all the time";

/// The text comes from the app for permissions, whose package a session does not have.
pub(crate) fn register(reg: &mut Registry) {
    reg.class("android/app/ApplicationPackageManager").replace(
        "getBackgroundPermissionOptionLabel",
        "()Ljava/lang/CharSequence;",
        |env: &Env, _: Ref| env.new_string(ALL_THE_TIME),
    );
}

/// What the group of a permission is called in the resources of the platform: `permgroupdesc_` and this.
fn group(permission: &str) -> Option<&'static str> {
    let short = permission.rsplit('.').next()?;
    Some(match short {
        "ACCESS_FINE_LOCATION" | "ACCESS_COARSE_LOCATION" => "location",
        "CAMERA" => "camera",
        "RECORD_AUDIO" => "microphone",
        "READ_CONTACTS" | "WRITE_CONTACTS" | "GET_ACCOUNTS" => "contacts",
        "READ_CALENDAR" | "WRITE_CALENDAR" => "calendar",
        "READ_SMS" | "SEND_SMS" | "RECEIVE_SMS" | "RECEIVE_MMS" | "RECEIVE_WAP_PUSH" => "sms",
        "READ_CALL_LOG" | "WRITE_CALL_LOG" | "PROCESS_OUTGOING_CALLS" => "calllog",
        "CALL_PHONE" | "READ_PHONE_STATE" | "READ_PHONE_NUMBERS" | "ANSWER_PHONE_CALLS" | "USE_SIP" => {
            "phone"
        }
        "BODY_SENSORS" | "BODY_SENSORS_BACKGROUND" => "sensors",
        "ACTIVITY_RECOGNITION" => "activityRecognition",
        "BLUETOOTH_CONNECT" | "BLUETOOTH_SCAN" | "BLUETOOTH_ADVERTISE" | "NEARBY_WIFI_DEVICES" => {
            "nearby_devices"
        }
        "READ_MEDIA_IMAGES" | "READ_MEDIA_VIDEO" | "READ_MEDIA_VISUAL_USER_SELECTED" => "readMediaVisual",
        "READ_MEDIA_AUDIO" => "readMediaAural",
        "READ_EXTERNAL_STORAGE" | "WRITE_EXTERNAL_STORAGE" => "storage",
        "POST_NOTIFICATIONS" => "notifications",
        _ => return None,
    })
}

fn names(env: &Env, intent: Ref) -> Result<Vec<String>, Thrown> {
    let types = "(Ljava/lang/String;)[Ljava/lang/String;";
    let names: Ref = env.call(intent, "getStringArrayExtra", types, (env.new_string(NAMES)?,))?;
    if names.is_null() {
        return Ok(Vec::new());
    }
    let all = env.elements::<Ref>(names)?;
    all.iter().map(|n| Ok(java::string(env, n)?.unwrap_or_default())).collect()
}

/// The answer for the app: an intent with the names and with 0 for each permission that it has, else -1.
pub(crate) fn result(env: &Env, names: &[String]) -> Result<Ref, Thrown> {
    let session = crate::session::session(env);
    let results: Vec<i32> =
        names.iter().map(|n| if session.app.has_permission(n) { 0 } else { -1 }).collect();
    let data = env.new_object("android/content/Intent", "()V", ())?;
    let text = "(Ljava/lang/String;[Ljava/lang/String;)Landroid/content/Intent;";
    env.call::<Ref>(data, "putExtra", text, (env.new_string(NAMES)?, env.new_string_array(names)?))?;
    let (key, results) = (env.new_string(RESULTS)?, env.new_array_from(&results)?);
    env.call::<Ref>(data, "putExtra", "(Ljava/lang/String;[I)Landroid/content/Intent;", (key, results))?;
    Ok(data)
}

/// The permissions of a request that a person must decide about.
pub(crate) fn open_questions(env: &Env, intent: Ref) -> Result<(Vec<String>, Vec<String>), Thrown> {
    let session = crate::session::session(env);
    let all = names(env, intent)?;
    let asks = |name: &&String| {
        let is_named = session.app.manifest.permissions.iter().any(|p| p.name == **name);
        is_named && is_dangerous(name) && !session.app.has_permission(name) && !session.app.is_refused(name)
    };
    let open = all.iter().filter(asks).cloned().collect();
    Ok((all, open))
}

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let (all, open) = open_questions(env, ui::intent(env, activity)?)?;
    // One question for each group, as on a phone.
    let mut groups: Vec<(Option<&'static str>, Vec<String>)> = Vec::new();
    for name in open {
        let own = group(&name);
        match groups.iter_mut().find(|(g, _)| own.is_some() && *g == own) {
            Some((_, names)) => names.push(name),
            None => groups.push((own, vec![name])),
        }
    }
    groups.reverse();
    ask(env, Arc::new(env.global(activity)), groups, Arc::new(all))
}

/// Asks about the last group and then about those before it.
fn ask(
    env: &Env,
    screen: Arc<bareapk_vm::Global>,
    mut groups: Vec<(Option<&'static str>, Vec<String>)>,
    all: Arc<Vec<String>>,
) -> Result<(), Thrown> {
    let activity = screen.get(env);
    let Some((group, names)) = groups.pop() else {
        return ui::finish(env, activity, result(env, &all)?);
    };
    let session = crate::session::session(env);
    let is_always = names.iter().any(|name| name == ALWAYS);
    let what = match group {
        _ if is_always => ui::text(env, activity, "permlab_accessBackgroundLocation")?,
        Some(group) => ui::text(env, activity, &format!("permgroupdesc_{group}"))?,
        None => names.join(", "),
    };
    let question = format!("Allow {} to {what}?", session.app.label);
    let yes = if is_always { ALL_THE_TIME.into() } else { ui::text(env, activity, "allow")? };
    let no = ui::text(env, activity, "deny")?;
    let dialog = Dialog { title: &question, yes: Some(&yes), no: Some(&no), ..Dialog::default() };
    ui::dialog(env, activity, &dialog, move |env, answer| {
        for name in &names {
            crate::session::session(env).app.decide(name, answer == Answer::Yes);
        }
        ask(env, screen.clone(), groups.clone(), all.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_have_groups() {
        assert_eq!(group("android.permission.CAMERA"), Some("camera"));
        assert_eq!(group("android.permission.INTERNET"), None);
    }
}
