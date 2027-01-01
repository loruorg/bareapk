//! `createPrintDocumentAdapter`: a page as a PDF file for the print service, or for an app that saves it.

use std::sync::Weak;

use bareapk_vm::{Env, Kind, Ref, This, Thrown};
use parking_lot::Mutex;

use super::on_main;
use super::view::{V, View};
use crate::java;

const CLASS: &str = "com/android/webview/chromium/PrintAdapter";
/// A4, for an app that names no size, in inches.
const PAPER: (f32, f32) = (8.27, 11.69);

struct Adapter {
    view: Weak<View>,
    name: String,
    paper: Mutex<(f32, f32)>,
}

type A = This<Adapter>;

pub(super) fn adapter(view: &V, env: &Env, name: Option<String>) -> Result<Ref, Thrown> {
    Kind::ensure(env, CLASS, || {
        Kind::new(CLASS, "android/print/PrintDocumentAdapter", &[])
            .method("onLayout", |a: &A, env: &Env, _: Ref, wanted: Ref, _: Ref, callback: Ref, _: Ref| {
                if let Some(paper) = paper_of(env, wanted)? {
                    *a.paper.lock() = paper;
                }
                let name = env.new_string(&a.name)?;
                let info = env.new_object(
                    "android/print/PrintDocumentInfo$Builder",
                    "(Ljava/lang/String;)V",
                    (name,),
                )?;
                let info: Ref = env.call(info, "build", "()Landroid/print/PrintDocumentInfo;", ())?;
                env.call::<()>(
                    callback,
                    "onLayoutFinished",
                    "(Landroid/print/PrintDocumentInfo;Z)V",
                    (info, true),
                )
            })
            .method("onWrite", |a: &A, env: &Env, _: Ref, file: Ref, _: Ref, callback: Ref| {
                write(a, env, file, callback)
            })
    })?;
    let name = name.unwrap_or_else(|| "page".into());
    env.new_of_kind(CLASS, "()V", (), Adapter { view: view.weak(), name, paper: Mutex::new(PAPER) })
}

fn paper_of(env: &Env, attributes: Ref) -> Result<Option<(f32, f32)>, Thrown> {
    if attributes.is_null() {
        return Ok(None);
    }
    let text = "()Landroid/print/PrintAttributes$MediaSize;";
    let size: Ref = env.call(attributes, "getMediaSize", text, ())?;
    if size.is_null() {
        return Ok(None);
    }
    // In thousandths of an inch.
    let side = |name: &str| Ok::<f32, Thrown>(env.call::<i32>(size, name, "()I", ())? as f32 / 1000.0);
    Ok(Some((side("getWidthMils")?, side("getHeightMils")?)))
}

fn write(a: &Adapter, env: &Env, file: Ref, callback: Ref) -> Result<(), Thrown> {
    let Some(view) = a.view.upgrade() else { return failed(env, callback) };
    // The app may close its descriptor as soon as this method returns.
    let own: Ref = env.call(file, "dup", "()Landroid/os/ParcelFileDescriptor;", ())?;
    let (own, callback, vm) = (env.global(own), env.global(callback), view.web.vm());
    let paper = *a.paper.lock();
    view.page().print(
        paper,
        Box::new(move |pdf| {
            on_main(&vm, move |env| {
                let (own, callback) = (own.get(env), callback.get(env));
                let is_written = match pdf {
                    Some(pdf) => env.ignore(put(env, own, &pdf)).is_some(),
                    None => false,
                };
                env.call::<()>(own, "close", "()V", ())?;
                if !is_written {
                    return failed(env, callback);
                }
                let all: Ref = env.static_field("android/print/PageRange", "ALL_PAGES")?;
                let pages = java::array(env, "android/print/PageRange", [all], Ok)?;
                env.call(callback, "onWriteFinished", "([Landroid/print/PageRange;)V", (pages,))
            });
        }),
    );
    Ok(())
}

fn put(env: &Env, file: Ref, pdf: &[u8]) -> Result<(), Thrown> {
    let descriptor: Ref = env.call(file, "getFileDescriptor", "()Ljava/io/FileDescriptor;", ())?;
    let stream = env.new_object("java/io/FileOutputStream", "(Ljava/io/FileDescriptor;)V", (descriptor,))?;
    let bytes: Vec<i8> = pdf.iter().map(|b| *b as i8).collect();
    env.call(stream, "write", "([B)V", (env.new_array_from(&bytes)?,))
}

fn failed(env: &Env, callback: Ref) -> Result<(), Thrown> {
    env.call(callback, "onWriteFailed", "(Ljava/lang/CharSequence;)V", (Ref::NULL,))
}
