//! Text fields of a page as editors for input methods.

use std::sync::Weak;

use bareapk_vm::{Env, Kind, Ref, This, Thrown};
use bareapk_web::page::{Editing, Input};

use super::screen;
use super::view::View;
use crate::java;

const CLASS: &str = "com/android/webview/chromium/InputConnection";
const BASE: &str = "android/view/inputmethod/BaseInputConnection";

type C = This<Weak<View>>;

/// `InputType` and `EditorInfo.IME_*` for a field.
fn describe(field: &Editing) -> (i32, i32) {
    const TEXT: i32 = 0x1;
    const NUMBER: i32 = 0x2;
    const PHONE: i32 = 0x3;
    const SIGNED_DECIMAL: i32 = 0x1000 | 0x2000;
    const WEB_TEXT: i32 = TEXT | 0xa0;
    const WEB_MAIL: i32 = TEXT | 0xd0;
    const WEB_PASSWORD: i32 = TEXT | 0xe0;
    const URI: i32 = TEXT | 0x10;
    const MULTI_LINE: i32 = 0x2_0000;
    const SENTENCES: i32 = 0x4000;
    const AUTO_CORRECT: i32 = 0x8000;
    let kind = match field.kind.as_str() {
        _ if field.is_password => WEB_PASSWORD,
        "number" => NUMBER | SIGNED_DECIMAL,
        "numeric" => NUMBER,
        "decimal" => NUMBER | 0x2000,
        "tel" => PHONE,
        "email" => WEB_MAIL,
        "url" => URI,
        "none" => 0,
        _ if field.is_multiline => WEB_TEXT | MULTI_LINE | SENTENCES | AUTO_CORRECT,
        _ => WEB_TEXT | AUTO_CORRECT,
    };
    /// `IME_FLAG_NO_FULLSCREEN` and `IME_FLAG_NO_EXTRACT_UI`.
    const FLAGS: i32 = 0x200_0000 | 0x1000_0000;
    const NO_ENTER_ACTION: i32 = 0x4000_0000;
    let action = match field.action.as_str() {
        "go" => 2,
        "search" => 3,
        "send" => 4,
        "next" => 5,
        "done" => 6,
        "previous" => 7,
        _ if field.kind == "search" => 3,
        _ if field.is_multiline => 1 | NO_ENTER_ACTION,
        _ => 6,
    };
    (kind, action | FLAGS)
}

/// `onCreateInputConnection`. Null when no field has the focus.
pub(super) fn connection(view: &View, env: &Env, info: Ref) -> Result<Ref, Thrown> {
    let Some(field) = view.known.lock().editing.clone() else { return Ok(Ref::NULL) };
    let Some(object) = screen::shown(view, env)? else { return Ok(Ref::NULL) };
    let (kind, action) = describe(&field);
    env.set_field(info, "inputType", kind)?;
    env.set_field(info, "imeOptions", action)?;
    env.set_field(info, "initialSelStart", field.selection.0 as i32)?;
    env.set_field(info, "initialSelEnd", field.selection.1 as i32)?;
    Kind::ensure(env, CLASS, kind_of_connection)?;
    let made = env.new_of_kind(CLASS, "(Landroid/view/View;Z)V", (object, true), view.weak())?;
    fill(env, made, &field)?;
    *view.objects.connection.lock() = Some(env.weak(made));
    Ok(made)
}

/// Puts the state of the field into the `Editable`, from which the platform answers questions of input methods.
fn fill(env: &Env, connection: Ref, field: &Editing) -> Result<(), Thrown> {
    let editable: Ref = env.call(connection, "getEditable", "()Landroid/text/Editable;", ())?;
    if editable.is_null() {
        return Ok(());
    }
    let length: i32 = env.call(editable, "length", "()I", ())?;
    let text = env.new_string(&field.text)?;
    let descriptor = "(IILjava/lang/CharSequence;)Landroid/text/Editable;";
    env.call::<Ref>(editable, "replace", descriptor, (0, length, text))?;
    let end: i32 = env.call(editable, "length", "()I", ())?;
    let place = |at: usize| (at as i32).min(end);
    let descriptor = "(Landroid/text/Spannable;II)V";
    let range = (editable, place(field.selection.0), place(field.selection.1));
    env.call_static::<()>("android/text/Selection", "setSelection", descriptor, range)?;
    match field.composition {
        Some((from, to)) if from < to => {
            let range = (editable, place(from), place(to));
            env.call_static(BASE, "setComposingSpans", descriptor, range)
        }
        _ => env.call_static(BASE, "removeComposingSpans", "(Landroid/text/Spannable;)V", (editable,)),
    }
}

/// The focus or the content of a field changed.
pub(super) fn changed(env: &Env, view: &View, field: Option<Editing>) -> Result<(), Thrown> {
    let before = std::mem::replace(&mut view.known.lock().editing, field.clone());
    let Some(object) = screen::shown(view, env)? else { return Ok(()) };
    let manager: Ref = {
        let context: Ref = env.call(object, "getContext", "()Landroid/content/Context;", ())?;
        let name = env.new_string("input_method")?;
        env.call(context, "getSystemService", "(Ljava/lang/String;)Ljava/lang/Object;", (name,))?
    };
    if manager.is_null() {
        return Ok(());
    }
    let is_same = match (&before, &field) {
        (Some(a), Some(b)) => {
            (&a.kind, a.is_multiline, a.is_password) == (&b.kind, b.is_multiline, b.is_password)
        }
        (None, None) => return Ok(()),
        _ => false,
    };
    if !is_same {
        *view.objects.connection.lock() = None;
        env.call::<()>(manager, "restartInput", "(Landroid/view/View;)V", (object,))?;
        return match field {
            Some(_) => {
                env.call::<bool>(manager, "showSoftInput", "(Landroid/view/View;I)Z", (object, 0)).map(|_| ())
            }
            None => {
                let token: Ref = env.call(object, "getWindowToken", "()Landroid/os/IBinder;", ())?;
                let text = "(Landroid/os/IBinder;I)Z";
                env.call::<bool>(manager, "hideSoftInputFromWindow", text, (token, 0)).map(|_| ())
            }
        };
    }
    let Some(field) = field else { return Ok(()) };
    let connection = view.objects.connection.lock().as_ref().and_then(|c| c.get(env));
    if let Some(connection) = connection {
        fill(env, connection, &field)?;
    }
    let composition = field.composition.map_or((-1, -1), |(a, b)| (a as i32, b as i32));
    let arguments =
        (object, field.selection.0 as i32, field.selection.1 as i32, composition.0, composition.1);
    env.call(manager, "updateSelection", "(Landroid/view/View;IIII)V", arguments)
}

fn send(connection: &C, input: Input) -> bool {
    let view = connection.upgrade();
    let page = view.as_ref().and_then(|v| v.open_page());
    if let Some(page) = page {
        page.input(input);
    }
    page.is_some()
}

/// Changes the own copy of the text at once, because an input method may ask for it before the page has answered.
fn change(connection: &C, env: &Env, change: impl FnOnce(&mut Editing)) -> Result<(), Thrown> {
    let Some(view) = connection.upgrade() else { return Ok(()) };
    let field = {
        let mut known = view.known.lock();
        let Some(field) = &mut known.editing else { return Ok(()) };
        change(field);
        field.clone()
    };
    fill(env, connection.object(), &field)
}

/// Puts text in place of a range that is counted in UTF-16 units.
fn replace(text: &mut String, range: (usize, usize), new: &str) -> usize {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    let (from, to) = (range.0.min(units.len()), range.1.min(units.len()));
    let new: Vec<u16> = new.encode_utf16().collect();
    let end = from + new.len();
    units.splice(from..to.max(from), new);
    *text = String::from_utf16_lossy(&units);
    end
}

fn commit(connection: &C, env: &Env, text: Ref, _cursor: i32) -> Result<bool, Thrown> {
    let text = java::string(env, text)?.unwrap_or_default();
    change(connection, env, |field| {
        let range = field.composition.take().unwrap_or(field.selection);
        let end = replace(&mut field.text, range, &text);
        field.selection = (end, end);
    })?;
    Ok(send(connection, Input::Text(text)))
}

fn compose(connection: &C, env: &Env, text: Ref, _cursor: i32) -> Result<bool, Thrown> {
    let text = java::string(env, text)?.unwrap_or_default();
    change(connection, env, |field| {
        let range = field.composition.unwrap_or(field.selection);
        let end = replace(&mut field.text, range, &text);
        field.selection = (end, end);
        field.composition = (end > range.0).then_some((range.0, end));
    })?;
    let cursor = text.encode_utf16().count();
    Ok(send(connection, Input::Compose { text, cursor }))
}

fn delete(connection: &C, env: &Env, before: i32, after: i32) -> Result<bool, Thrown> {
    let (before, after) = (before.max(0) as usize, after.max(0) as usize);
    change(connection, env, |field| {
        let (start, end) = field.selection;
        replace(&mut field.text, (end, end + after), "");
        replace(&mut field.text, (start.saturating_sub(before), start), "");
        let cursor = start.saturating_sub(before);
        field.selection = (cursor, cursor + (end - start));
    })?;
    Ok(send(connection, Input::Delete { before, after }))
}

fn kind_of_connection() -> Kind<Weak<View>> {
    Kind::new(CLASS, BASE, &[])
        .method("commitText", commit)
        .method("setComposingText", compose)
        .method("finishComposingText", |c: &C, env: &Env| {
            change(c, env, |field| field.composition = None)?;
            Ok::<bool, Thrown>(send(c, Input::FinishComposing))
        })
        .method("deleteSurroundingText", delete)
        .method("setSelection", |c: &C, env: &Env, start: i32, end: i32| {
            let range = (start.max(0) as usize, end.max(0) as usize);
            change(c, env, |field| field.selection = range)?;
            Ok::<bool, Thrown>(send(c, Input::Select { start: range.0, end: range.1 }))
        })
        .method("performEditorAction", |c: &C, _: &Env, _: i32| send(c, Input::EditorAction))
        .method("sendKeyEvent", |c: &C, env: &Env, event: Ref| {
            Ok::<bool, Thrown>(match super::keys::key_of(env, event)? {
                Some(key) => send(c, Input::Key(key)),
                None => false,
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_count_utf_16() {
        let mut text = "a😀bc".to_owned();
        assert_eq!(replace(&mut text, (1, 3), "é"), 2);
        assert_eq!(text, "aébc");
        assert_eq!(replace(&mut text, (3, 99), "xy"), 5);
        assert_eq!(text, "aébxy");
    }
}
