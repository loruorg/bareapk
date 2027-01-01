//! Keys: from the platform to a page, and back when the page does nothing with them.

use bareapk_vm::{Env, Ref, Thrown};
use bareapk_web::page::{Input, Key, modifier};

use super::delegate::access;
use super::view::{Slot, V, View};

/// The name of a key in the DOM: `key`, `code` and `keyCode`.
fn dom_key(code: i32) -> Option<(&'static str, &'static str, u32)> {
    Some(match code {
        19 => ("ArrowUp", "ArrowUp", 38),
        20 => ("ArrowDown", "ArrowDown", 40),
        21 => ("ArrowLeft", "ArrowLeft", 37),
        22 => ("ArrowRight", "ArrowRight", 39),
        23 | 66 | 160 => ("Enter", "Enter", 13),
        57 | 58 => ("Alt", "AltLeft", 18),
        59 | 60 => ("Shift", "ShiftLeft", 16),
        61 => ("Tab", "Tab", 9),
        62 => (" ", "Space", 32),
        67 => ("Backspace", "Backspace", 8),
        92 => ("PageUp", "PageUp", 33),
        93 => ("PageDown", "PageDown", 34),
        111 => ("Escape", "Escape", 27),
        112 => ("Delete", "Delete", 46),
        113 | 114 => ("Control", "ControlLeft", 17),
        117 | 118 => ("Meta", "MetaLeft", 91),
        122 => ("Home", "Home", 36),
        123 => ("End", "End", 35),
        124 => ("Insert", "Insert", 45),
        _ => return None,
    })
}

pub(super) fn key_of(env: &Env, event: Ref) -> Result<Option<Key>, Thrown> {
    let int = |name: &str| env.call::<i32>(event, name, "()I", ());
    let (kind, code, meta) = (int("getAction")?, int("getKeyCode")?, int("getMetaState")?);
    if kind > 1 {
        return Ok(None);
    }
    let on = |bit: i32, out: u8| if meta & bit != 0 { out } else { 0 };
    let modifiers = on(0x1, modifier::SHIFT)
        | on(0x2, modifier::ALT)
        | on(0x1000, modifier::CONTROL)
        | on(0x1_0000, modifier::META);
    let is_down = kind == 0;
    let is_repeat = int("getRepeatCount")? > 0;
    let named = dom_key(code);
    let unit = int("getUnicodeChar")?;
    let letter = u32::try_from(unit).ok().and_then(char::from_u32).filter(|c| *c >= ' ');
    let (key, dom_code, number, text) = match (named, letter) {
        (Some((" ", code, number)), _) => (" ".to_owned(), code.to_owned(), number, " ".to_owned()),
        (Some((key, code, number)), _) => {
            let text = if key == "Enter" { "\r" } else { "" };
            (key.to_owned(), code.to_owned(), number, text.to_owned())
        }
        (None, Some(c)) => {
            let upper = c.to_ascii_uppercase();
            let code = match upper {
                'A'..='Z' => format!("Key{upper}"),
                '0'..='9' => format!("Digit{upper}"),
                _ => String::new(),
            };
            (c.to_string(), code, upper as u32, c.to_string())
        }
        (None, None) => return Ok(None),
    };
    let text =
        if is_down && modifiers & (modifier::CONTROL | modifier::META) == 0 { text } else { String::new() };
    Ok(Some(Key { id: 0, is_down, is_repeat, key, code: dom_code, number, text, modifiers }))
}

pub(super) fn key(view: &V, env: &Env, event: Ref) -> Result<bool, Thrown> {
    let client = view.get(env, Slot::Client)?;
    if !client.is_null()
        && let Some(object) = view.java(env)
    {
        let text = "(Landroid/webkit/WebView;Landroid/view/KeyEvent;)Z";
        if env.call::<bool>(client, "shouldOverrideKeyEvent", text, (object, event))? {
            return env.call(
                access(view, env)?,
                "super_dispatchKeyEvent",
                "(Landroid/view/KeyEvent;)Z",
                (event,),
            );
        }
    }
    if to_page(view, env, event)? {
        return Ok(true);
    }
    env.call(access(view, env)?, "super_dispatchKeyEvent", "(Landroid/view/KeyEvent;)Z", (event,))
}

/// Gives a key to the page. False for one that no page gets.
pub(super) fn to_page(view: &View, env: &Env, event: Ref) -> Result<bool, Thrown> {
    let (Some(mut key), Some(page)) = (key_of(env, event)?, view.open_page()) else { return Ok(false) };
    {
        let mut known = view.known.lock();
        known.key_count += 1;
        key.id = known.key_count;
        known.keys.push((key.id, env.global(event)));
    }
    page.input(Input::Key(key));
    Ok(true)
}

/// The page has had a key. One without a use moves the focus out of the view, or goes to `onUnhandledKeyEvent`.
pub(super) fn done(env: &Env, view: &View, id: u64, is_used: bool) -> Result<(), Thrown> {
    let event = {
        let mut known = view.known.lock();
        let at = known.keys.iter().position(|(number, _)| *number == id);
        // For those before it there will be no answer.
        at.and_then(|at| known.keys.drain(..=at).next_back())
    };
    let (Some((_, event)), Some(object)) = (event.filter(|_| !is_used), view.java(env)) else {
        return Ok(());
    };
    let event = event.get(env);
    let int = |name: &str| env.call::<i32>(event, name, "()I", ());
    // `KeyEvent.KEYCODE_DPAD_*` and `View.FOCUS_*`.
    let direction = match (int("getAction")?, int("getKeyCode")?) {
        (0, 19) => Some(33),
        (0, 20) => Some(130),
        (0, 21) => Some(17),
        (0, 22) => Some(66),
        _ => None,
    };
    if let Some(direction) = direction {
        let next: Ref = env.call(object, "focusSearch", "(I)Landroid/view/View;", (direction,))?;
        if !next.is_null() && next != object && env.call::<bool>(next, "requestFocus", "()Z", ())? {
            return Ok(());
        }
    }
    let client = view.get(env, Slot::Client)?;
    if client.is_null() {
        return Ok(());
    }
    let text = "(Landroid/webkit/WebView;Landroid/view/KeyEvent;)V";
    env.call(client, "onUnhandledKeyEvent", text, (object, event))
}
