//! `org.apache.harmony.xml.ExpatParser`, the engine of SAX on Android.

mod parser;
mod text;

use std::sync::{Arc, Mutex, MutexGuard};

use self::parser::{Attribute, Event, Name, Parser, index_of};
use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown};

type ParserPeer = Peer<Mutex<Parser>>;
type AttributesPeer = Peer<Arc<Vec<Attribute>>>;

const EXCEPTION: &str = "org/apache/harmony/xml/ExpatException";

fn lock(p: &Mutex<Parser>) -> MutexGuard<'_, Parser> {
    p.lock().unwrap_or_else(|e| e.into_inner())
}

/// Gives input to the parser and its events to the Java object. The parser is free while Java code runs, because a
/// callback can ask for the position or for a parser of an entity.
fn run(
    env: &Env,
    this: Ref,
    parser: &ParserPeer,
    last: bool,
    feed: impl FnOnce(&mut Parser) -> Result<(), &'static str>,
) -> Result<(), Thrown> {
    let fail = |e: &str| env.throw(EXCEPTION, e);
    feed(&mut lock(parser)).map_err(fail)?;
    loop {
        let event = lock(parser).next(last).map_err(fail)?;
        match event {
            Some(e) => deliver(env, this, e)?,
            None => return Ok(()),
        }
    }
}

fn optional(env: &Env, text: Option<&String>) -> Result<Ref, Thrown> {
    text.map_or(Ok(Ref::NULL), |t| env.new_string(t))
}

/// A name from the table of literals. The same names come again and again, and apps compare them with `==`.
fn shared(env: &Env, name: &str) -> Result<Ref, Thrown> {
    env.new_string(name).map(|s| env.intern(s))
}

fn names(env: &Env, n: &Name) -> Result<(Ref, Ref, Ref), Thrown> {
    Ok((shared(env, &n.uri)?, shared(env, &n.local)?, shared(env, &n.whole)?))
}

fn deliver(env: &Env, this: Ref, event: Event) -> Result<(), Thrown> {
    let call3 = |method: &str, a: Ref, b: Ref, c: Ref| {
        let descriptor = "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V";
        env.call::<()>(this, method, descriptor, (a, b, c))
    };
    let call2 = |method: &str, a: Ref, b: Ref| {
        env.call::<()>(this, method, "(Ljava/lang/String;Ljava/lang/String;)V", (a, b))
    };
    let chars = |method: &str, text: &str| {
        let units: Vec<u16> = text.encode_utf16().collect();
        env.call::<()>(this, method, "([CI)V", (env.new_array_from(&units)?, units.len() as i32))
    };
    match event {
        Event::Text(t) => chars("text", &t),
        Event::Comment(t) => chars("comment", &t),
        Event::Start(name, attributes) => {
            let (uri, local, whole) = names(env, &name)?;
            let count = attributes.len() as i32;
            let list = Peer::new(env, Arc::new(attributes));
            let descriptor = "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;JI)V";
            let done =
                env.call::<()>(this, "startElement", descriptor, (uri, local, whole, list.raw(), count));
            // The list is good for this call only. Java code takes a copy if it wants more.
            list.free();
            done
        }
        Event::End(name) => {
            let (uri, local, whole) = names(env, &name)?;
            call3("endElement", uri, local, whole)
        }
        Event::StartNamespace { prefix, uri } => {
            call2("startNamespace", shared(env, &prefix.unwrap_or_default())?, shared(env, &uri)?)
        }
        Event::EndNamespace(prefix) => {
            let prefix = shared(env, &prefix.unwrap_or_default())?;
            env.call::<()>(this, "endNamespace", "(Ljava/lang/String;)V", (prefix,))
        }
        Event::StartCdata => env.call::<()>(this, "startCdata", "()V", ()),
        Event::EndCdata => env.call::<()>(this, "endCdata", "()V", ()),
        Event::Instruction { target, data } => {
            call2("processingInstruction", shared(env, &target)?, env.new_string(&data)?)
        }
        Event::StartDtd { name, public, system } => call3(
            "startDtd",
            env.new_string(&name)?,
            optional(env, public.as_ref())?,
            optional(env, system.as_ref())?,
        ),
        Event::EndDtd => env.call::<()>(this, "endDtd", "()V", ()),
        Event::External { name, public, system } => {
            let public = optional(env, public.as_ref())?;
            call3("handleExternalEntity", env.new_string(&name)?, public, env.new_string(&system)?)
        }
        Event::Notation { name, public, system } => {
            let public = optional(env, public.as_ref())?;
            call3("notationDecl", env.new_string(&name)?, public, optional(env, system.as_ref())?)
        }
        Event::Unparsed { name, public, system, notation } => {
            let s = "Ljava/lang/String;";
            let args = (
                env.new_string(&name)?,
                optional(env, public.as_ref())?,
                env.new_string(&system)?,
                env.new_string(&notation)?,
            );
            env.call::<()>(this, "unparsedEntityDecl", &format!("({s}{s}{s}{s})V"), args)
        }
    }
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("org/apache/harmony/xml/ExpatParser")
        .method("staticInitialize", "(Ljava/lang/String;)V", |_: &Env, _: Ref| {})
        .method(
            "initialize",
            "(Ljava/lang/String;Z)J",
            |env: &Env, _: Ref, encoding: Option<String>, spaces: bool| {
                let made = Parser::new(encoding.as_deref(), spaces);
                made.map(|p| Peer::new(env, Mutex::new(p))).map_err(|e| env.throw_argument(e))
            },
        )
        .method("createEntityParser", "(JLjava/lang/String;)J", |env: &Env, parent: ParserPeer, _: Ref| {
            let child = lock(&parent).child();
            Peer::new(env, Mutex::new(child))
        })
        .method(
            "appendString",
            "(JLjava/lang/String;Z)V",
            |env: &Env, this: Ref, p: ParserPeer, text: String, last: bool| {
                run(env, this, &p, last, |p| {
                    p.feed_text(&text);
                    if last { p.feed_bytes(&[], true) } else { Ok(()) }
                })
            },
        )
        .method(
            "appendChars",
            "(J[CII)V",
            |env: &Env, this: Ref, p: ParserPeer, from: Ref, at: i32, n: i32| {
                let text = String::from_utf16_lossy(&env.array_range::<u16>(from, at, n)?.to_vec());
                run(env, this, &p, false, |p| {
                    p.feed_text(&text);
                    Ok(())
                })
            },
        )
        .method(
            "appendBytes",
            "(J[BII)V",
            |env: &Env, this: Ref, p: ParserPeer, from: Ref, at: i32, n: i32| {
                let bytes = env.array_range::<i8>(from, at, n)?.to_vec();
                run(env, this, &p, false, |p| p.feed_bytes(bytemuck::cast_slice(&bytes), false))
            },
        )
        .method("release", "(J)V", |env: &Env, _: Ref, raw: i64| {
            env.free_peer(raw);
        })
        .method("releaseParser", "(J)V", |env: &Env, raw: i64| {
            env.free_peer(raw);
        })
        .method("line", "(J)I", |_: &Env, p: ParserPeer| lock(&p).position().0)
        .method("column", "(J)I", |_: &Env, p: ParserPeer| lock(&p).position().1)
        .method("cloneAttributes", "(JI)J", |env: &Env, list: i64, _: i32| {
            // Zero is an element without attributes.
            let copy = Peer::<Arc<Vec<Attribute>>>::from_raw(env, list).map(|l| Arc::clone(&l));
            Peer::new(env, copy.unwrap_or_default())
        });
    attributes(reg);
}

fn attributes(reg: &mut Registry) {
    let part = |f: fn(&Name) -> &String| {
        move |env: &Env, _: i64, list: AttributesPeer, i: i32| match list.get(i as usize) {
            Some(a) => shared(env, f(&a.name)),
            None => Ok(Ref::NULL),
        }
    };
    let find = |list: &AttributesPeer, uri: &str, local: &str| {
        index_of(list, 0..list.len(), |n| n.uri == uri && n.local == local)
    };
    let find_whole = |list: &AttributesPeer, whole: &str| index_of(list, 0..list.len(), |n| n.whole == whole);
    let value = |list: &AttributesPeer, i: i32| list.get(i as usize).map(|a| a.value.clone());
    reg.class("org/apache/harmony/xml/ExpatAttributes")
        .method("getURI", "(JJI)Ljava/lang/String;", part(|n| &n.uri))
        .method("getLocalName", "(JJI)Ljava/lang/String;", part(|n| &n.local))
        .method("getQName", "(JJI)Ljava/lang/String;", part(|n| &n.whole))
        .method("getValueByIndex", "(JI)Ljava/lang/String;", move |_: &Env, list: AttributesPeer, i: i32| {
            value(&list, i)
        })
        .method(
            "getIndex",
            "(JLjava/lang/String;Ljava/lang/String;)I",
            move |_: &Env, list: AttributesPeer, uri: String, local: String| find(&list, &uri, &local),
        )
        .method(
            "getIndexForQName",
            "(JLjava/lang/String;)I",
            move |_: &Env, list: AttributesPeer, whole: String| find_whole(&list, &whole),
        )
        .method(
            "getValue",
            "(JLjava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            move |_: &Env, list: AttributesPeer, uri: String, local: String| {
                value(&list, find(&list, &uri, &local))
            },
        )
        .method(
            "getValueForQName",
            "(JLjava/lang/String;)Ljava/lang/String;",
            move |_: &Env, list: AttributesPeer, whole: String| value(&list, find_whole(&list, &whole)),
        )
        .method("freeAttributes", "(J)V", |env: &Env, _: Ref, raw: i64| {
            env.free_peer(raw);
        });
}
