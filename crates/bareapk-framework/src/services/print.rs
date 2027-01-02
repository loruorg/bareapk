//! `IPrintManager`: what the app prints. The device has no printers, and its print screen saves a document as a PDF file.

use std::sync::Arc;

use bareapk_os::binder::Packed;
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::given::Audience;
use super::{Context, at_first, bound};
use crate::java;
use crate::natives::os::{binder, remote};
use crate::session::session;

/// `PrintJobInfo.STATE_*`.
pub(crate) const CREATED: i32 = 1;
pub(crate) const COMPLETED: i32 = 5;
pub(crate) const FAILED: i32 = 6;
pub(crate) const CANCELED: i32 = 7;

/// One document that the app wants to print.
pub(crate) struct Job {
    /// `PrintJobId` as text.
    id: String,
    /// `PrintJobInfo`.
    info: Global,
    /// `IPrintDocumentAdapter`, which writes the document.
    pub adapter: Global,
}

#[derive(Default)]
struct Printing {
    jobs: Mutex<Vec<Arc<Job>>>,
    /// `IPrintJobStateChangeListener`.
    listeners: Audience,
}

fn new_id(env: &Env, text: &str) -> Result<Ref, Thrown> {
    env.new_object("android/print/PrintJobId", "(Ljava/lang/String;)V", (env.new_string(text)?,))
}

fn text_of(env: &Env, id: Ref) -> Result<String, Thrown> {
    if id.is_null() {
        return Ok(String::new());
    }
    env.string(env.call(id, "flattenToString", "()Ljava/lang/String;", ())?)
}

fn known(env: &Env, id: &str) -> Option<Arc<Job>> {
    env.vm().extension::<Printing>().jobs.lock().iter().find(|j| j.id == id).cloned()
}

/// The job that the data of an intent for the print screen names. A screen in another process has its own copy of it.
pub(crate) fn job(env: &Env, id: &str) -> Result<Option<Arc<Job>>, Thrown> {
    let here = known(env, id);
    if here.is_some() || session(env).other().is_none() {
        return Ok(here);
    }
    let packed = at_first(env, |env| known(env, id).map(|job| job.pack(env)).transpose())?;
    let Some(packed) = packed else { return Ok(None) };
    let job = Arc::new(remote::unpack(env, packed, |parcel| Job::read(env, id, parcel))?);
    env.vm().extension::<Printing>().jobs.lock().push(job.clone());
    Ok(Some(job))
}

impl Job {
    pub fn label(&self, env: &Env) -> Result<String, Thrown> {
        let label = env.call(self.info.get(env), "getLabel", "()Ljava/lang/String;", ())?;
        Ok(java::string(env, label)?.unwrap_or_default())
    }

    /// `PrintAttributes`.
    pub fn attributes(&self, env: &Env) -> Result<Ref, Thrown> {
        env.call(self.info.get(env), "getAttributes", "()Landroid/print/PrintAttributes;", ())
    }

    fn keep_attributes(&self, env: &Env, attributes: Ref) -> Result<(), Thrown> {
        let types = "(Landroid/print/PrintAttributes;)V";
        env.call(self.info.get(env), "setAttributes", types, (attributes,))
    }

    pub fn set_attributes(&self, env: &Env, attributes: Ref) -> Result<(), Thrown> {
        self.keep_attributes(env, attributes)?;
        let bytes = java::to_parcel(env, attributes)?;
        at_first(env, |env| {
            let Some(job) = known(env, &self.id) else { return Ok(()) };
            job.keep_attributes(env, java::from_parcel(env, "android/print/PrintAttributes", &bytes)?)
        })
    }

    fn pack(&self, env: &Env) -> Result<Packed, Thrown> {
        let adapter: Ref = env.call(self.adapter.get(env), "asBinder", "()Landroid/os/IBinder;", ())?;
        remote::pack(env, |parcel| {
            java::write_to(env, parcel, self.info.get(env))?;
            env.call(parcel, "writeStrongBinder", "(Landroid/os/IBinder;)V", (adapter,))
        })
    }

    /// The opposite of [`pack`](Self::pack).
    fn read(env: &Env, id: &str, parcel: Ref) -> Result<Job, Thrown> {
        let info = java::read_from(env, parcel, "android/print/PrintJobInfo")?;
        let adapter: Ref = env.call(parcel, "readStrongBinder", "()Landroid/os/IBinder;", ())?;
        let types = "(Landroid/os/IBinder;)Landroid/print/IPrintDocumentAdapter;";
        let adapter: Ref =
            env.call_static("android/print/IPrintDocumentAdapter$Stub", "asInterface", types, (adapter,))?;
        Ok(Job { id: id.to_owned(), info: env.global(info), adapter: env.global(adapter) })
    }

    pub fn state(&self, env: &Env) -> Result<i32, Thrown> {
        env.call(self.info.get(env), "getState", "()I", ())
    }

    fn keep_state(&self, env: &Env, state: i32) -> Result<(), Thrown> {
        env.call(self.info.get(env), "setState", "(I)V", (state,))
    }

    pub fn set_state(&self, env: &Env, state: i32) -> Result<(), Thrown> {
        self.keep_state(env, state)?;
        at_first(env, |env| {
            let Some(job) = known(env, &self.id) else { return Ok(()) };
            job.keep_state(env, state)?;
            let id = new_id(env, &self.id)?;
            let types = "(Landroid/print/PrintJobId;)V";
            let listeners = &env.vm().extension::<Printing>().listeners;
            listeners.tell(env, |listener| env.call(listener, "onPrintJobStateChanged", types, (id,)))
        })
    }
}

/// The attributes of a document, with a value for each one that the app left out.
fn complete(env: &Env, given: Ref) -> Result<Ref, Thrown> {
    const CLASS: &str = "android/print/PrintAttributes";
    const SIZE: &str = "Landroid/print/PrintAttributes$MediaSize;";
    const RESOLUTION: &str = "Landroid/print/PrintAttributes$Resolution;";
    const MARGINS: &str = "Landroid/print/PrintAttributes$Margins;";
    const BUILDER: &str = "Landroid/print/PrintAttributes$Builder;";
    let object = |name: &str, kind: &str| -> Result<Ref, Thrown> {
        if given.is_null() { Ok(Ref::NULL) } else { env.call(given, name, &format!("(){kind}"), ()) }
    };
    let number = |name: &str| -> Result<i32, Thrown> {
        if given.is_null() { Ok(0) } else { env.call(given, name, "()I", ()) }
    };
    let or = |value: Ref, other: &dyn Fn() -> Result<Ref, Thrown>| {
        if value.is_null() { other() } else { Ok(value) }
    };
    let size =
        or(object("getMediaSize", SIZE)?, &|| env.static_field(&format!("{CLASS}$MediaSize"), "ISO_A4"))?;
    let resolution = or(object("getResolution", RESOLUTION)?, &|| {
        let name = env.new_string("pdf")?;
        let types = "(Ljava/lang/String;Ljava/lang/String;II)V";
        env.new_object(&format!("{CLASS}$Resolution"), types, (name, name, 300, 300))
    })?;
    let margins = or(object("getMinMargins", MARGINS)?, &|| {
        env.static_field(&format!("{CLASS}$Margins"), "NO_MARGINS")
    })?;
    // `COLOR_MODE_COLOR` and `DUPLEX_MODE_NONE`.
    let (color, duplex) = (number("getColorMode")?, number("getDuplexMode")?);
    let (color, duplex) = (if color == 0 { 2 } else { color }, if duplex == 0 { 1 } else { duplex });
    let builder = env.new_object(&format!("{CLASS}$Builder"), "()V", ())?;
    env.call::<Ref>(builder, "setMediaSize", &format!("({SIZE}){BUILDER}"), (size,))?;
    env.call::<Ref>(builder, "setResolution", &format!("({RESOLUTION}){BUILDER}"), (resolution,))?;
    env.call::<Ref>(builder, "setMinMargins", &format!("({MARGINS}){BUILDER}"), (margins,))?;
    env.call::<Ref>(builder, "setColorMode", &format!("(I){BUILDER}"), (color,))?;
    env.call::<Ref>(builder, "setDuplexMode", &format!("(I){BUILDER}"), (duplex,))?;
    env.call(builder, "build", "()Landroid/print/PrintAttributes;", ())
}

/// `IntentSender` that opens the print screen for a job.
fn screen(env: &Env, id: &str) -> Result<Ref, Thrown> {
    let intent = crate::system::print_intent(env)?;
    let types = "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Landroid/net/Uri;";
    let parts = (env.new_string(crate::system::PRINT_SCHEME)?, env.new_string(id)?, Ref::NULL);
    let uri: Ref = env.call_static("android/net/Uri", "fromParts", types, parts)?;
    env.call::<Ref>(intent, "setData", "(Landroid/net/Uri;)Landroid/content/Intent;", (uri,))?;
    // `PendingIntent.FLAG_IMMUTABLE`.
    let types = "(Landroid/content/Context;ILandroid/content/Intent;I)Landroid/app/PendingIntent;";
    let args = (bound::application(env)?, 0, intent, 1 << 26);
    let pending: Ref = env.call_static("android/app/PendingIntent", "getActivity", types, args)?;
    env.call(pending, "getIntentSender", "()Landroid/content/IntentSender;", ())
}

fn print(
    p: &Arc<Printing>,
    env: &Env,
    label: Option<String>,
    adapter: Ref,
    attributes: Ref,
    _package: Ref,
    app: i32,
    _user: i32,
) -> Result<Ref, Thrown> {
    let id = env.new_object("android/print/PrintJobId", "()V", ())?;
    let text = text_of(env, id)?;
    let info = env.new_object("android/print/PrintJobInfo", "()V", ())?;
    env.call::<()>(info, "setId", "(Landroid/print/PrintJobId;)V", (id,))?;
    let label = java::text(env, label.as_deref())?;
    env.call::<()>(info, "setLabel", "(Ljava/lang/String;)V", (label,))?;
    let attributes = complete(env, attributes)?;
    env.call::<()>(info, "setAttributes", "(Landroid/print/PrintAttributes;)V", (attributes,))?;
    env.call::<()>(info, "setAppId", "(I)V", (app,))?;
    env.call::<()>(info, "setState", "(I)V", (CREATED,))?;
    env.call::<()>(info, "setCopies", "(I)V", (1,))?;
    let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis() as i64);
    env.call::<()>(info, "setCreationTime", "(J)V", (now,))?;
    let job = Job { id: text.clone(), info: env.global(info), adapter: env.global(adapter) };
    p.jobs.lock().push(Arc::new(job));

    let out = env.new_object("android/os/Bundle", "()V", ())?;
    let parts = [
        ("android.print.intent.extra.EXTRA_PRINT_JOB", java::copy(env, info)?),
        (
            "android.print.intent.extra.EXTRA_PRINT_DIALOG_INTENT",
            binder::as_system(env, || screen(env, &text))?,
        ),
    ];
    for (key, value) in parts {
        let types = "(Ljava/lang/String;Landroid/os/Parcelable;)V";
        env.call::<()>(out, "putParcelable", types, (env.new_string(key)?, value))?;
    }
    Ok(out)
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type P = Arc<Printing>;
    context
        .service(env.vm().extension::<Printing>())
        .method("print", print)
        .method("getPrintJobInfos", |p: &P, env: &Env| {
            let all = p.jobs.lock().clone();
            java::list(env, all, |job| java::copy(env, job.info.get(env)))
        })
        .method("getPrintJobInfo", |p: &P, env: &Env, id: Ref| {
            let id = text_of(env, id)?;
            let found = p.jobs.lock().iter().find(|j| j.id == id).cloned();
            found.map_or(Ok(Ref::NULL), |job| java::copy(env, job.info.get(env)))
        })
        .method("cancelPrintJob", |_: &P, env: &Env, id: Ref| match job(env, &text_of(env, id)?)? {
            Some(job) if job.state(env)? == CREATED => job.set_state(env, CANCELED),
            _ => Ok(()),
        })
        // There are no print services, so nothing about them ever changes.
        .method("getPrintServices", |_: &P, env: &Env| env.new_object("java/util/ArrayList", "()V", ()))
        .method("addPrintServicesChangeListener", |_: &P, _: &Env| {})
        .method("removePrintServicesChangeListener", |_: &P, _: &Env| {})
        .method("addPrintJobStateChangeListener", |p: &P, env: &Env, listener: Ref| {
            p.listeners.add(env, listener, ())
        })
        .method("removePrintJobStateChangeListener", |p: &P, env: &Env, listener: Ref| {
            p.listeners.remove(env, listener);
        })
        .build(env)
}
