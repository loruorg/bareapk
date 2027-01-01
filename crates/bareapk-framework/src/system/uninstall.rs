//! The question if another app may be removed.

use bareapk_vm::{Env, Ref, Thrown};

use super::ui::{self, Answer, Dialog};
use crate::java;
use crate::services::at_first;
use crate::services::package::uninstall::{self, NUMBER};

/// `Activity.RESULT_OK` and `RESULT_FIRST_USER`, which means that the package is still there.
const DONE: i32 = -1;
const FAILED: i32 = 1;

fn close(env: &Env, activity: Ref, result: i32) -> Result<(), Thrown> {
    env.call::<()>(activity, "setResult", "(I)V", (result,))?;
    env.call(activity, "finish", "()V", ())
}

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let intent = ui::intent(env, activity)?;
    let address = java::string(env, env.field(intent, "mData")?)?.unwrap_or_default();
    let package = address.strip_prefix("package:").unwrap_or_default().to_owned();
    let number: i32 =
        env.call(intent, "getIntExtra", "(Ljava/lang/String;I)I", (env.new_string(NUMBER)?, 0))?;
    let session = crate::session::session(env);
    let screen = env.global(activity);
    let Some(app) = session.package(&package) else {
        // Nobody can remove what is not there, and the dialog says so.
        let _ = at_first(env, |env| uninstall::answer(env, number, &package, false))?;
        let ok = ui::text(env, activity, "ok")?;
        let dialog = Dialog { title: "App not found", yes: Some(&ok), ..Dialog::default() };
        return ui::dialog(env, activity, &dialog, move |env, _| close(env, screen.get(env), FAILED));
    };
    let title = format!("Uninstall {}?", app.label);
    let no = ui::text(env, activity, "cancel")?;
    let dialog = Dialog {
        title: &title,
        message: Some("Its data is deleted too."),
        yes: Some("Uninstall"),
        no: Some(&no),
        ..Dialog::default()
    };
    ui::dialog(env, activity, &dialog, move |env, answer| {
        let agrees = matches!(answer, Answer::Yes);
        let done = at_first(env, |env| uninstall::answer(env, number, &package, agrees))?;
        if let Err(reason) = &done {
            crate::session::session(env).log_error("PackageInstaller", reason);
        }
        // `Activity.RESULT_CANCELED`.
        let result = if !agrees {
            0
        } else if done.is_ok() {
            DONE
        } else {
            FAILED
        };
        close(env, screen.get(env), result)
    })
}
