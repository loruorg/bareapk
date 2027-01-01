//! The question if another version may take the place of the app, or if another app may be installed. It comes from a session
//! of the package installer, or from a file that the app opens.

use bareapk_vm::{Env, Ref, Thrown};

use super::ui::{self, Answer, Dialog};
use crate::files;
use crate::services::at_first;
use crate::services::package::installer;
use crate::session::{Prepared, Session};

/// The type of an APK.
pub(super) const TYPE: &str = "application/vnd.android.package-archive";
/// Extra with the number of a session.
pub(super) const SESSION: &str = "android.content.pm.extra.SESSION_ID";

/// Copies the data of an intent into the cache of the app and checks it.
fn from_file(
    env: &Env,
    session: &Session,
    activity: Ref,
    intent: Ref,
) -> Result<Result<Prepared, String>, Thrown> {
    let data: Ref = env.field(intent, "mData")?;
    if data.is_null() {
        return Ok(Err("The app names no file.".into()));
    }
    let resolver = ui::resolver(env, activity)?;
    let types = "(Landroid/net/Uri;Ljava/lang/String;)Landroid/os/ParcelFileDescriptor;";
    let opened = env.call::<Ref>(resolver, "openFileDescriptor", types, (data, env.new_string("r")?));
    let file = match opened {
        Ok(file) if !file.is_null() => file,
        Ok(_) => return Ok(Err("The file cannot be read.".into())),
        Err(thrown) => {
            return Ok(Err(format!("The file cannot be read: {}", env.describe(env.catch(thrown)))));
        }
    };
    let fd: i32 = env.call(file, "getFd", "()I", ())?;
    let to = format!("{}/code_cache/update.apk", session.app.data_dir());
    let os = env.vm().os();
    let checked = env.blocking(|| {
        let copied = files::read_open(os, fd).and_then(|data| files::write(os, &to, &data));
        match copied {
            Ok(()) => session.prepare_install(std::slice::from_ref(&to)),
            Err(e) => Err(format!("INSTALL_FAILED_INSUFFICIENT_STORAGE: {}", e.message())),
        }
    });
    env.call::<()>(file, "close", "()V", ())?;
    // The copy in the profile is the one that is used.
    let _ = env.disk(|os| files::remove_all(os, &to));
    Ok(checked)
}

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let session = crate::session::session(env);
    let intent = ui::intent(env, activity)?;
    let types = "(Ljava/lang/String;I)I";
    let id: i32 = env.call(intent, "getIntExtra", types, (env.new_string(SESSION)?, 0))?;
    let prepared = if id != 0 {
        let waiting = at_first(env, |env| Ok(installer::waiting(env, id)))?;
        waiting.ok_or_else(|| "This update is not there any more.".to_owned())
    } else {
        from_file(env, &session, activity, intent)?
    };
    let screen = env.global(activity);
    let prepared = match prepared {
        Ok(prepared) => prepared,
        Err(reason) => {
            // The word before the reason is for programs.
            let text = reason.split_once(": ").filter(|(word, _)| word.starts_with("INSTALL_"));
            let text = text.map_or(reason.as_str(), |(_, text)| text);
            let ok = ui::text(env, activity, "ok")?;
            let dialog =
                Dialog { title: "Not installed", message: Some(text), yes: Some(&ok), ..Dialog::default() };
            return ui::dialog(env, activity, &dialog, move |env, _| {
                ui::finish(env, screen.get(env), Ref::NULL)
            });
        }
    };
    let (title, text, yes) = match &prepared {
        Prepared::Update(update) => (
            format!("Update {}?", session.app.label),
            format!(
                "Version {} takes the place of this one. The app starts again and keeps its data.",
                update.version
            ),
            "Update",
        ),
        Prepared::Other(other) => {
            (format!("Install {}?", other.label), "It opens as an app of its own.".to_owned(), "Install")
        }
    };
    let no = ui::text(env, activity, "cancel")?;
    let dialog =
        Dialog { title: &title, message: Some(&text), yes: Some(yes), no: Some(&no), ..Dialog::default() };
    ui::dialog(env, activity, &dialog, move |env, answer| {
        match (&prepared, answer) {
            (Prepared::Update(update), Answer::Yes) => {
                // This thread stops with the process, so another one does the work.
                let (session, update) = (session.clone(), update.clone());
                let work = move || {
                    if let Err(reason) = session.run_update(update) {
                        session.log_error("PackageInstaller", &reason);
                    }
                };
                let started = std::thread::Builder::new().name("update".into()).spawn(work);
                return started
                    .map(drop)
                    .map_err(|e| env.throw_state(&format!("the update cannot start: {e}")));
            }
            (Prepared::Other(other), Answer::Yes) => at_first(env, |env| {
                installer::ask_host(env, id, other.clone());
                Ok(())
            })?,
            _ if id != 0 => at_first(env, |env| installer::refuse(env, id))?,
            _ => {}
        }
        ui::finish(env, screen.get(env), Ref::NULL)
    })
}
