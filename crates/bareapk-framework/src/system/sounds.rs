//! The screen on which a person picks a sound for calls, messages or alarms.

use bareapk_vm::{Env, Ref, Thrown};

use super::{form, ui};
use crate::services::provider::Uri;

pub(super) const ACTION: &str = "android.intent.action.RINGTONE_PICKER";
/// The columns of `MediaStore.Audio` for the bits of `RingtoneManager.TYPE_*`.
const KINDS: [(i32, &str); 3] = [(1, "is_ringtone"), (2, "is_notification"), (4, "is_alarm")];
const ALL: i32 = 7;

/// The name of an extra of the intent.
fn extra(name: &str) -> String {
    format!("android.intent.extra.ringtone.{name}")
}

/// The condition for sounds of these kinds.
fn of_kinds(kinds: i32) -> String {
    let wanted: Vec<String> =
        KINDS.iter().filter(|(bit, _)| kinds & bit != 0).map(|(_, column)| format!("{column} = 1")).collect();
    if wanted.is_empty() { "0".into() } else { wanted.join(" OR ") }
}

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let intent = ui::intent(env, activity)?;
    let flag = |name: &str| {
        let name = env.new_string(&extra(name))?;
        env.call::<bool>(intent, "getBooleanExtra", "(Ljava/lang/String;Z)Z", (name, true))
    };
    let kinds: i32 =
        env.call(intent, "getIntExtra", "(Ljava/lang/String;I)I", (env.new_string(&extra("TYPE"))?, ALL))?;
    // `RingtoneManager.TYPE_ALL` can also be -1.
    let kinds = if kinds & ALL == 0 { ALL } else { kinds & ALL };
    let title = ui::text_extra(env, intent, &extra("TITLE"))?;
    ui::set_title(env, activity, title.as_deref().unwrap_or("Choose a sound"))?;

    // Each line has its label and its address. Silence has none.
    let mut lines: Vec<(String, Option<String>)> = Vec::new();
    if flag("SHOW_SILENT")? {
        lines.push(("None".into(), None));
    }
    if flag("SHOW_DEFAULT")? {
        let usual = ui::object_extra(env, intent, &extra("DEFAULT_URI"))?;
        let usual = crate::java::string(env, usual)?.unwrap_or_else(|| {
            let name = match kinds {
                2 => "notification_sound",
                4 => "alarm_alert",
                _ => "ringtone",
            };
            format!("content://settings/system/{name}")
        });
        lines.push(("Default".into(), Some(usual)));
    }
    for volume in ["internal", "external"] {
        let table = format!("content://media/{volume}/audio/media");
        let all = form::rows(env, &table, &["_id", "title"], Some(of_kinds(kinds)), Some("title"))?;
        for row in all {
            let [id, title] = &row[..] else { continue };
            lines.push((title.clone(), Some(format!("{table}/{id}"))));
        }
    }

    let labels: Vec<String> = lines.iter().map(|(label, _)| label.clone()).collect();
    let screen = env.global(activity);
    let list = ui::list(env, activity, move |env, at| {
        let Some((_, address)) = lines.get(at) else { return Ok(()) };
        let picked = address.as_deref().map_or(Ok(Ref::NULL), |address| Uri::object(env, address))?;
        let data = env.new_object("android/content/Intent", "()V", ())?;
        let types = "(Ljava/lang/String;Landroid/os/Parcelable;)Landroid/content/Intent;";
        env.call::<Ref>(data, "putExtra", types, (env.new_string(&extra("PICKED_URI"))?, picked))?;
        ui::finish(env, screen.get(env), data)
    })?;
    let content = ui::column(env, activity)?;
    ui::fill(env, activity, list, &labels)?;
    ui::add(env, content, list)?;
    ui::show(env, activity, content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_columns() {
        assert_eq!(of_kinds(2), "is_notification = 1");
        assert_eq!(of_kinds(5), "is_ringtone = 1 OR is_alarm = 1");
    }
}
