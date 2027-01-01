//! Keys, and the text of an input method.

use bareapk_web::page::*;

use crate::book::{Session, open};

/// A page that keeps the events of typing in `log`.
const PAGE: &str = "<textarea id=i></textarea><iframe id=f srcdoc='<input>'></iframe><script>log = [];\
    ['keydown', 'keyup'].forEach(k => addEventListener(k, e => log.push([k, e.key, e.code, e.keyCode].join(' '))));\
    addEventListener('input', e => log.push('input ' + e.inputType)); i.focus()</script>";

/// What the page saw since the last question, when the last event has come.
fn seen(s: &Session, last: &str) -> Vec<String> {
    s.until("log.at(-1)", &format!("{last:?}"));
    serde_json::from_str(&s.evaluate("log.splice(0)")).unwrap()
}

#[test]
fn a_page_sees_that_an_input_method_writes() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show(PAGE);
    for (input, kind, text) in [
        (Input::Text("Zo".into()), "insertText", "Zo"),
        (Input::Delete { before: 1, after: 0 }, "deleteContentBackward", "Z"),
        (Input::Compose { text: "oe".into(), cursor: 2 }, "insertCompositionText", "Zoe"),
    ] {
        s.page.input(input);
        let seen = seen(&s, "keyup Unidentified  229");
        assert_eq!(seen, ["keydown Unidentified  229", &format!("input {kind}"), "keyup Unidentified  229"]);
        assert_eq!(s.evaluate("i.value"), format!("{text:?}"));
    }
    s.page.input(Input::FinishComposing);
    s.page.input(Input::Text("\n".into()));
    assert_eq!(seen(&s, "keyup Enter Enter 13").iter().filter(|e| e.contains("Enter")).count(), 2);
    assert_eq!(s.evaluate("i.value"), "\"Zoe\\n\"");
}

#[test]
fn a_page_gets_each_key_once() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show(PAGE);
    s.page.input(Input::Text("ab".into()));
    seen(&s, "keyup Unidentified  229");
    for (name, code, number, text, event, value) in [
        ("Enter", "Enter", 13, "\r", Some("input insertLineBreak"), "ab\n"),
        ("Backspace", "Backspace", 8, "", Some("input deleteContentBackward"), "ab"),
        ("ArrowLeft", "ArrowLeft", 37, "", None, "ab"),
        ("c", "KeyC", 67, "c", Some("input insertText"), "acb"),
    ] {
        let down = Key {
            is_down: true,
            key: name.into(),
            code: code.into(),
            number,
            text: text.into(),
            ..Key::default()
        };
        s.page.input(Input::Key(down.clone()));
        s.page.input(Input::Key(Key { is_down: false, text: String::new(), ..down }));
        let [down, up] = ["keydown", "keyup"].map(|kind| format!("{kind} {name} {code} {number}"));
        let wanted: Vec<&str> = [down.as_str()].into_iter().chain(event).chain([up.as_str()]).collect();
        assert_eq!(seen(&s, &up), wanted);
        assert_eq!(s.evaluate("i.value"), format!("{value:?}"));
    }
}

fn press(s: &mut Session, id: u64, name: &str, is_used: bool) {
    let text = if name.len() == 1 { name.to_owned() } else { String::new() };
    let key = Key { id, is_down: true, key: name.into(), text, ..Key::default() };
    s.page.input(Input::Key(key));
    s.wait(&format!("key {id} {is_used}"));
}

#[test]
fn keys_without_a_use_come_back() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show(
        "<input id=i><p style='height:4000px'><script>onkeydown = e => { if (e.key === 'x') e.preventDefault() }</script>",
    );
    s.evaluate("document.body.focus()");
    press(&mut s, 1, "y", false);
    press(&mut s, 2, "x", true);
    press(&mut s, 3, "ArrowUp", false);
    press(&mut s, 4, "ArrowRight", false);
    press(&mut s, 5, "ArrowDown", true);
    s.evaluate("i.focus()");
    press(&mut s, 6, "y", true);
    assert_eq!(s.evaluate("i.value"), "\"y\"");
}

/// The page does not see such a key, and the last one that it saw came from an input method.
#[test]
fn a_key_for_a_frame_has_a_use() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show(PAGE);
    s.page.input(Input::Text("a".into()));
    seen(&s, "keyup Unidentified  229");
    s.evaluate("f.contentDocument.querySelector('input').focus()");
    press(&mut s, 1, "b", true);
    assert_eq!(s.evaluate("f.contentDocument.querySelector('input').value"), "\"b\"");
}
