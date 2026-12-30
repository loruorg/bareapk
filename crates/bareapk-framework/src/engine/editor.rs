//! Text from the host for the view that has the focus, as an input method gives it.

use bareapk_control::Bounds;
use bareapk_vm::{Env, Ref, Thrown};

use super::views;

/// `EditorInfo.IME_MASK_ACTION`, `IME_ACTION_*` and the flag of fields that want a new line.
const ACTION_MASK: i32 = 0xff;
const ACTION_UNSPECIFIED: i32 = 0;
const ACTION_NONE: i32 = 1;
const NO_ENTER_ACTION: i32 = 0x4000_0000;

/// The view with the focus, when it takes text.
fn focused(env: &Env) -> Result<Option<Ref>, Thrown> {
    let mut found = None;
    views::each_root(env, |root| {
        if found.is_some() || !env.call::<bool>(root, "hasWindowFocus", "()Z", ())? {
            return Ok(());
        }
        let view: Ref = env.call(root, "findFocus", "()Landroid/view/View;", ())?;
        if !view.is_null() && env.call::<bool>(view, "onCheckIsTextEditor", "()Z", ())? {
            found = Some(view);
        }
        Ok(())
    })?;
    Ok(found)
}

/// Opens the text field that has the focus. False when there is none.
fn with(env: &Env, work: impl FnOnce(Ref, Ref) -> Result<bool, Thrown>) -> Result<bool, Thrown> {
    let Some(view) = focused(env)? else { return Ok(false) };
    let info = env.new_object("android/view/inputmethod/EditorInfo", "()V", ())?;
    let descriptor = "(Landroid/view/inputmethod/EditorInfo;)Landroid/view/inputmethod/InputConnection;";
    let connection: Ref = env.call(view, "onCreateInputConnection", descriptor, (info,))?;
    if connection.is_null() { Ok(false) } else { work(connection, info) }
}

/// Writes text at the cursor, in place of text that is not finished. False when nothing takes it.
pub(super) fn commit(env: &Env, text: &str) -> Result<bool, Thrown> {
    with(env, |connection, _| {
        let text = env.new_string(text)?;
        env.call(connection, "commitText", "(Ljava/lang/CharSequence;I)Z", (text, 1))
    })
}

/// Writes text as a person does on a keyboard on the screen: where the Enter key has an action, a new line does that. Returns
/// what no field took.
pub(super) fn write(env: &Env, text: &str) -> Result<String, Thrown> {
    let mut rest = text;
    while let Some((line, next)) = rest.split_once('\n') {
        if !with(env, |_, info| Ok(action(env, info)?.is_some()))? {
            break;
        }
        if !line.is_empty() && !commit(env, line)? {
            return Ok(rest.to_owned());
        }
        enter(env)?;
        rest = next;
    }
    Ok(if rest.is_empty() || commit(env, rest)? { String::new() } else { rest.to_owned() })
}

/// Shows text that the input method of the host has not finished.
pub(super) fn compose(env: &Env, text: &str) -> Result<bool, Thrown> {
    with(env, |connection, _| {
        let text = env.new_string(text)?;
        env.call(connection, "setComposingText", "(Ljava/lang/CharSequence;I)Z", (text, 1))
    })
}

/// Does what the Enter key of a keyboard on the screen does in a field with an action, such as a search. False when the
/// field wants the key itself.
pub(super) fn enter(env: &Env) -> Result<bool, Thrown> {
    with(env, |connection, info| match action(env, info)? {
        Some(action) => env.call(connection, "performEditorAction", "(I)Z", (action,)),
        None => Ok(false),
    })
}

/// What the Enter key of a keyboard on the screen does in a field, beside a new line.
fn action(env: &Env, info: Ref) -> Result<Option<i32>, Thrown> {
    let options: i32 = env.field(info, "imeOptions")?;
    let action = options & ACTION_MASK;
    let is_line = options & NO_ENTER_ACTION != 0 || matches!(action, ACTION_UNSPECIFIED | ACTION_NONE);
    Ok((!is_line).then_some(action))
}

/// Where the text field with the focus is on the screen.
pub(crate) fn area(env: &Env) -> Result<Option<Bounds>, Thrown> {
    let Some(view) = focused(env)? else { return Ok(None) };
    let at = env.new_array_from(&[0i32; 2])?;
    env.call::<()>(view, "getLocationOnScreen", "([I)V", (at,))?;
    let [left, top] = [env.elements::<i32>(at)?.get(0), env.elements::<i32>(at)?.get(1)];
    let (width, height): (i32, i32) =
        (env.call(view, "getWidth", "()I", ())?, env.call(view, "getHeight", "()I", ())?);
    Ok(Some(Bounds { left, top, right: left + width, bottom: top + height }))
}
