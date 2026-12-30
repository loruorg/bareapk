//! The print screen: paper, direction, and a PDF file as the result.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown, Value};

use super::ui::{self, Dialog};
use crate::callback::callback;
use crate::java;
use crate::natives::os::binder;
use crate::services::print::{self, CANCELED, COMPLETED, CREATED, FAILED, Job};

const CLASS: &str = "android/print/PrintAttributes";
const SIZE: &str = "Landroid/print/PrintAttributes$MediaSize;";
/// Fields of `PrintAttributes.MediaSize`.
const PAPERS: [&str; 7] = ["ISO_A3", "ISO_A4", "ISO_A5", "NA_LETTER", "NA_LEGAL", "NA_TABLOID", "JIS_B5"];
/// Number of the request for the place of the file.
const WHERE: i32 = 1;

fn job(env: &Env, activity: Ref) -> Result<Option<Arc<Job>>, Thrown> {
    let data: Ref = env.field(ui::intent(env, activity)?, "mData")?;
    if data.is_null() {
        return Ok(None);
    }
    let id = java::string(env, env.call(data, "getSchemeSpecificPart", "()Ljava/lang/String;", ())?)?;
    Ok(id.and_then(|id| print::job(env, &id)))
}

fn paper(env: &Env, job: &Job) -> Result<Ref, Thrown> {
    env.call(job.attributes(env)?, "getMediaSize", &format!("(){SIZE}"), ())
}

fn set_paper(env: &Env, job: &Job, size: Ref) -> Result<(), Thrown> {
    let types = format!("({SIZE})V");
    let attributes = java::copy(env, job.attributes(env)?)?;
    env.call::<()>(attributes, "setMediaSize", &types, (size,))?;
    job.set_attributes(env, attributes)
}

fn is_portrait(env: &Env, size: Ref) -> Result<bool, Thrown> {
    env.call(size, "isPortrait", "()Z", ())
}

fn turned(env: &Env, size: Ref, portrait: bool) -> Result<Ref, Thrown> {
    let name = if portrait { "asPortrait" } else { "asLandscape" };
    env.call(size, name, &format!("(){SIZE}"), ())
}

fn label(env: &Env, activity: Ref, size: Ref) -> Result<String, Thrown> {
    let types = "()Landroid/content/pm/PackageManager;";
    let packages: Ref = env.call(activity, "getPackageManager", types, ())?;
    let types = "(Landroid/content/pm/PackageManager;)Ljava/lang/CharSequence;";
    let text = env.call(size, "getLabel", types, (packages,))?;
    Ok(java::string(env, text)?.unwrap_or_default())
}

fn direction(portrait: bool) -> &'static str {
    if portrait { "Portrait" } else { "Landscape" }
}

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let Some(job) = job(env, activity)? else { return ui::finish(env, activity, Ref::NULL) };
    let name = job.label(env)?;
    ui::set_title(env, activity, &name)?;
    let content = ui::column(env, activity)?;
    let screen = Arc::new(env.global(activity));

    let size = paper(env, &job)?;
    let papers = {
        let (job, screen) = (job.clone(), screen.clone());
        let slot = Arc::new(std::sync::OnceLock::<Global>::new());
        let own = slot.clone();
        let choose = move |env: &Env| {
            let activity = screen.get(env);
            let sizes: Vec<Arc<Global>> = PAPERS
                .iter()
                .map(|p| {
                    env.static_field::<Ref>(&format!("{CLASS}$MediaSize"), p).map(|s| Arc::new(env.global(s)))
                })
                .collect::<Result<_, _>>()?;
            let items: Vec<String> =
                sizes.iter().map(|s| label(env, activity, s.get(env))).collect::<Result<_, _>>()?;
            let (job, own, names) = (job.clone(), own.clone(), items.clone());
            let dialog = Dialog { title: "Paper size", items: &items, ..Dialog::default() };
            ui::dialog(env, activity, &dialog, move |env, answer| {
                let ui::Answer::Item(at) = answer else { return Ok(()) };
                let Some((size, name)) = sizes.get(at).zip(names.get(at)) else { return Ok(()) };
                let portrait = is_portrait(env, paper(env, &job)?)?;
                set_paper(env, &job, turned(env, size.get(env), portrait)?)?;
                own.get().map_or(Ok(()), |button| ui::set_text(env, button.get(env), name))
            })
        };
        let button = ui::button(env, activity, &label(env, activity, size)?, choose)?;
        // Only this function sets it, and only once.
        let _ = slot.set(env.global(button));
        button
    };
    ui::add(env, content, papers)?;

    let turn = {
        let job = job.clone();
        let slot = Arc::new(std::sync::OnceLock::<Global>::new());
        let own = slot.clone();
        let turn = move |env: &Env| {
            let size = paper(env, &job)?;
            let portrait = !is_portrait(env, size)?;
            set_paper(env, &job, turned(env, size, portrait)?)?;
            own.get().map_or(Ok(()), |button| ui::set_text(env, button.get(env), direction(portrait)))
        };
        let button = ui::button(env, activity, direction(is_portrait(env, size)?), turn)?;
        let _ = slot.set(env.global(button));
        button
    };
    ui::add(env, content, turn)?;

    let save = move |env: &Env| {
        let action = env.new_string("android.intent.action.CREATE_DOCUMENT")?;
        let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
        let mime = (env.new_string("application/pdf")?,);
        env.call::<Ref>(intent, "setType", "(Ljava/lang/String;)Landroid/content/Intent;", mime)?;
        let file = if name.to_lowercase().ends_with(".pdf") { name.clone() } else { format!("{name}.pdf") };
        let pair = (env.new_string("android.intent.extra.TITLE")?, env.new_string(&file)?);
        let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "putExtra", types, pair)?;
        env.call(screen.get(env), "startActivityForResult", "(Landroid/content/Intent;I)V", (intent, WHERE))
    };
    ui::add(env, content, ui::button(env, activity, "Save as PDF", save)?)?;
    ui::show(env, activity, content)?;
    binder::as_system(env, || env.call(job.adapter.get(env), "start", "()V", ()))
}

pub(super) fn resume(_: &Env, _: Ref) -> Result<(), Thrown> {
    Ok(())
}

/// A person who leaves the screen before the file is there does not want to print.
pub(super) fn pause(env: &Env, activity: Ref) -> Result<(), Thrown> {
    if !env.call::<bool>(activity, "isFinishing", "()Z", ())? {
        return Ok(());
    }
    let Some(job) = job(env, activity)? else { return Ok(()) };
    if job.state(env)? == CREATED { end(env, &job, CANCELED) } else { Ok(()) }
}

fn end(env: &Env, job: &Job, state: i32) -> Result<(), Thrown> {
    job.set_state(env, state)?;
    binder::as_system(env, || env.call(job.adapter.get(env), "finish", "()V", ()))
}

pub(super) fn result(env: &Env, activity: Ref, request: i32, code: i32, data: Ref) -> Result<(), Thrown> {
    // `Activity.RESULT_OK`.
    if request != WHERE || code != -1 || data.is_null() {
        return Ok(());
    }
    let Some(job) = job(env, activity)? else { return Ok(()) };
    let types = "()Landroid/content/ContentResolver;";
    let resolver: Ref = env.call(activity, "getContentResolver", types, ())?;
    let types = "(Landroid/net/Uri;Ljava/lang/String;)Landroid/os/ParcelFileDescriptor;";
    let args = (env.field::<Ref>(data, "mData")?, env.new_string("wt")?);
    let file: Ref = env.call(resolver, "openFileDescriptor", types, args)?;
    write(env, job, activity, file)
}

/// Lets the app lay its document out and then write all pages into the file. The app closes the file.
fn write(env: &Env, job: Arc<Job>, activity: Ref, file: Ref) -> Result<(), Thrown> {
    let screen = Arc::new(env.global(activity));
    let (own, seen, file) = (job.clone(), screen.clone(), env.global(file));
    let laid_out = callback(env, "android/print/ILayoutResultCallback", move |env, call| {
        match &*call.method().name() {
            "onLayoutFinished" => {
                let (job, screen) = (own.clone(), seen.clone());
                let written = callback(env, "android/print/IWriteResultCallback", move |env, call| {
                    match &*call.method().name() {
                        "onWriteFinished" => {
                            end(env, &job, COMPLETED)?;
                            ui::finish(env, screen.get(env), Ref::NULL)?;
                        }
                        "onWriteFailed" => fail(env, &job, screen.get(env), call.get(env, 0)?)?,
                        "onWriteCanceled" => fail(env, &job, screen.get(env), Ref::NULL)?,
                        "asBinder" => return Ok(Value::Ref(Ref::NULL)),
                        _ => {}
                    }
                    Ok(Value::Void)
                })?;
                let all: Ref = env.static_field("android/print/PageRange", "ALL_PAGES")?;
                let pages = java::array(env, "android/print/PageRange", [all], Ok)?;
                let types = "([Landroid/print/PageRange;Landroid/os/ParcelFileDescriptor;\
                             Landroid/print/IWriteResultCallback;I)V";
                let args = (pages, file.get(env), written, 2);
                binder::as_system(env, || env.call::<()>(own.adapter.get(env), "write", types, args))?;
            }
            "onLayoutFailed" => fail(env, &own, seen.get(env), call.get(env, 0)?)?,
            "onLayoutCanceled" => fail(env, &own, seen.get(env), Ref::NULL)?,
            "asBinder" => return Ok(Value::Ref(Ref::NULL)),
            _ => {}
        }
        Ok(Value::Void)
    })?;
    let before = env.new_object(&format!("{CLASS}$Builder"), "()V", ())?;
    let before: Ref = env.call(before, "build", "()Landroid/print/PrintAttributes;", ())?;
    let extras = env.new_object("android/os/Bundle", "()V", ())?;
    let types = "(Landroid/print/PrintAttributes;Landroid/print/PrintAttributes;\
                 Landroid/print/ILayoutResultCallback;Landroid/os/Bundle;I)V";
    let args = (before, job.attributes(env)?, laid_out, extras, 1);
    binder::as_system(env, || env.call(job.adapter.get(env), "layout", types, args))
}

/// Says why the document could not be written.
fn fail(env: &Env, job: &Job, activity: Ref, reason: Ref) -> Result<(), Thrown> {
    end(env, job, FAILED)?;
    let reason = java::string(env, reason)?.unwrap_or_else(|| "The app could not write the document.".into());
    let screen = env.global(activity);
    let ok = ui::text(env, activity, "ok")?;
    let dialog = Dialog { title: "Not saved", message: Some(&reason), yes: Some(&ok), ..Dialog::default() };
    ui::dialog(env, activity, &dialog, move |env, _| ui::finish(env, screen.get(env), Ref::NULL))
}
