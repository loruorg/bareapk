//! `XmlBlock`: parsers of binary XML.

use std::sync::{Arc, OnceLock};

use bareapk_apk::res::xml::{Document, Event, Parser};
use bareapk_apk::res::{DynamicRefs, Value, kind};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use bytes::Bytes;
use parking_lot::Mutex;

use super::strings::Strings;

/// What `nativeNext` gives for a damaged file. Java code throws the exception.
const BAD_DOCUMENT: i32 = 0x8000_0001_u32 as i32;
/// `XmlBlock.ERROR_NULL_DOCUMENT`.
const NULL_DOCUMENT: i32 = i32::MIN + 8;

/// The Rust side of an `XmlBlock`.
pub(super) struct Block {
    document: Arc<Document>,
    /// The peer of its `StringBlock`, which lives as long as this one.
    strings: OnceLock<i64>,
}

/// The Rust side of an `XmlBlock.Parser`.
pub(super) struct State(pub Mutex<Parser>);

impl Block {
    pub fn new(data: Bytes, refs: Option<Arc<DynamicRefs>>) -> bareapk_apk::Result<Self> {
        Ok(Self { document: Arc::new(Document::with_refs(data, refs)?), strings: OnceLock::new() })
    }
}

fn create(env: &Env, data: Ref, offset: i32, len: i32) -> Result<Peer<Block>, Thrown> {
    let bytes: Vec<u8> = env.array_range::<i8>(data, offset, len)?.iter().map(|b| b as u8).collect();
    match Block::new(bytes.into(), None) {
        Ok(block) => Ok(Peer::new(env, block)),
        Err(error) => Err(env.throw_argument(&error.to_string())),
    }
}

fn destroy(env: &Env, block: Peer<Block>) {
    if let Some(strings) = block.strings.get() {
        env.free_peer(*strings);
    }
    block.free();
}

fn strings(env: &Env, block: Peer<Block>) -> i64 {
    *block.strings.get_or_init(|| Peer::new(env, Strings(block.document.pool().clone())).raw())
}

fn create_state(env: &Env, block: Peer<Block>, source: i32) -> Peer<State> {
    let mut parser = block.document.parse();
    parser.source = source as u32;
    Peer::new(env, State(Mutex::new(parser)))
}

/// The next event with the numbers of `XmlPullParser`. Namespaces are left out.
fn next(_: &Env, state: Peer<State>) -> i32 {
    let mut parser = state.0.lock();
    loop {
        match parser.next_event() {
            Ok(Event::StartDocument) => return 0,
            Ok(Event::EndDocument) => return 1,
            Ok(Event::StartTag) => return 2,
            Ok(Event::EndTag) => return 3,
            Ok(Event::Text) => return 4,
            Ok(Event::StartNamespace | Event::EndNamespace) => {}
            Err(_) => return BAD_DOCUMENT,
        }
    }
}

fn index(value: Option<u32>) -> i32 {
    value.map_or(-1, |v| v as i32)
}

/// Asks a parser. The platform closes it at the end of the document, and code that reads on gets a number for that.
fn ask(state: Option<Peer<State>>, question: impl FnOnce(&Parser) -> i32) -> i32 {
    state.map_or(NULL_DOCUMENT, |state| question(&state.0.lock()))
}

fn attribute_position(_: &Env, state: Option<Peer<State>>, namespace: Option<String>, name: String) -> i32 {
    ask(state, |parser| parser.find_attribute(namespace.as_deref(), &name).map_or(-1, |n| n as i32))
}

/// The text of the source for an attribute without a namespace.
fn raw_text(parser: &Parser, position: Option<usize>) -> i32 {
    index(position.and_then(|n| parser.attribute(n)).and_then(|a| a.raw))
}

fn style(parser: &Parser) -> i32 {
    match parser.style_position().and_then(|n| parser.attribute(n)).map(|a| a.value) {
        Some(Value { kind: kind::REFERENCE | kind::ATTRIBUTE, data }) => data as i32,
        _ => 0,
    }
}

pub(super) fn register(reg: &mut Registry) {
    type S = Option<Peer<State>>;
    reg.class("android/content/res/XmlBlock")
        .method("nativeCreate", "([BII)J", create)
        .method("nativeDestroy", "(J)V", destroy)
        .method("nativeGetStringBlock", "(J)J", strings)
        .method("nativeCreateParseState", "(JI)J", create_state)
        .method("nativeDestroyParseState", "(J)V", |_: &Env, state: Peer<State>| state.free())
        .method("nativeNext", "(J)I", next)
        .method("nativeGetNamespace", "(J)I", |_: &Env, s: S| ask(s, |p| index(p.namespace_index())))
        .method("nativeGetName", "(J)I", |_: &Env, s: S| ask(s, |p| index(p.name_index())))
        .method("nativeGetText", "(J)I", |_: &Env, s: S| ask(s, |p| index(p.text_index())))
        .method("nativeGetLineNumber", "(J)I", |_: &Env, s: S| ask(s, |p| index(p.line())))
        .method("nativeGetSourceResId", "(J)I", |_: &Env, s: S| ask(s, |p| p.source as i32))
        .method("nativeGetAttributeCount", "(J)I", |_: &Env, s: S| ask(s, |p| p.attribute_count() as i32))
        .method("nativeGetAttributeNamespace", "(JI)I", |_: &Env, s: S, n: i32| {
            ask(s, |p| index(p.attribute(n as usize).and_then(|a| a.namespace)))
        })
        .method("nativeGetAttributeName", "(JI)I", |_: &Env, s: S, n: i32| {
            ask(s, |p| index(p.attribute(n as usize).and_then(|a| a.name)))
        })
        .method("nativeGetAttributeResource", "(JI)I", |_: &Env, s: S, n: i32| {
            ask(s, |p| p.attribute_id(n as usize) as i32)
        })
        .method("nativeGetAttributeDataType", "(JI)I", |_: &Env, s: S, n: i32| {
            ask(s, |p| p.attribute(n as usize).map_or(0, |a| a.value.kind.into()))
        })
        .method("nativeGetAttributeData", "(JI)I", |_: &Env, s: S, n: i32| {
            ask(s, |p| p.attribute(n as usize).map_or(0, |a| a.value.data as i32))
        })
        .method("nativeGetAttributeStringValue", "(JI)I", |_: &Env, s: S, n: i32| {
            ask(s, |p| raw_text(p, Some(n as usize)))
        })
        .method("nativeGetAttributeIndex", "(JLjava/lang/String;Ljava/lang/String;)I", attribute_position)
        .method("nativeGetIdAttribute", "(J)I", |_: &Env, s: S| ask(s, |p| raw_text(p, p.id_position())))
        .method("nativeGetClassAttribute", "(J)I", |_: &Env, s: S| {
            ask(s, |p| raw_text(p, p.class_position()))
        })
        .method("nativeGetStyleAttribute", "(J)I", |_: &Env, s: S| ask(s, style));
}
