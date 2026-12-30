//! `StringBlock`: the texts of a table or XML file.

use bareapk_apk::res::StringPool;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

/// The Rust side of a `StringBlock`.
pub(super) struct Strings(pub StringPool);

fn get(env: &Env, strings: Peer<Strings>, index: i32) -> Result<Ref, Thrown> {
    match strings.0.get(index as u32) {
        Some(text) => env.new_string(&text),
        None => {
            Err(env.throw("java/lang/IndexOutOfBoundsException", &format!("no string {index} in the pool")))
        }
    }
}

/// Tag, first and last unit of each style.
fn style(env: &Env, strings: Peer<Strings>, index: i32) -> Result<Ref, Thrown> {
    let spans = strings.0.span_indexes(index as u32);
    if spans.is_empty() {
        return Ok(Ref::NULL);
    }
    let numbers: Vec<i32> =
        spans.iter().flat_map(|(tag, first, last)| [*tag as i32, *first as i32, *last as i32]).collect();
    env.new_array_from(&numbers)
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/content/res/StringBlock")
        .method("nativeGetSize", "(J)I", |_: &Env, strings: Peer<Strings>| strings.0.len() as i32)
        .method("nativeGetString", "(JI)Ljava/lang/String;", get)
        .method("nativeGetStyle", "(JI)[I", style)
        .method("nativeDestroy", "(J)V", |_: &Env, strings: Peer<Strings>| strings.free());
}
