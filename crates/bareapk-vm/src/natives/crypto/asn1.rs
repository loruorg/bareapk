//! The small ASN.1 reader and writer that Java code drives step by step.

use std::sync::{Arc, Mutex};

use super::hash::lock;
use super::{all, array, der, native};
use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown};

/// The part of the data that a reader has not read yet.
struct Reading {
    data: Arc<[u8]>,
    rest: Mutex<std::ops::Range<usize>>,
}

/// An open element of a writer: its tag and what it has so far.
#[derive(Default)]
struct Level {
    tag: Option<u8>,
    data: Vec<u8>,
}

/// Elements that are open, the outermost first. All writers of one structure share them.
type Levels = Arc<Mutex<Vec<Level>>>;

struct Writing {
    levels: Levels,
    /// The place of this writer in the levels. What was open below it closes when it writes.
    depth: usize,
}

fn bad(env: &Env) -> Thrown {
    env.throw_io("Error reading ASN.1 encoding")
}

/// Reads one element and says what became of it.
fn step<T>(
    env: &Env,
    from: &Reading,
    f: impl FnOnce(&mut der::Reader<'_>) -> Option<T>,
) -> Result<T, Thrown> {
    let mut rest = lock(&from.rest);
    let mut r = der::Reader(&from.data[rest.clone()]);
    let out = f(&mut r).ok_or_else(|| bad(env))?;
    rest.start = rest.end - r.0.len();
    Ok(out)
}

/// A reader for the inside of the next element.
fn enter(env: &Env, from: &Reading, accept: impl Fn(u8) -> bool) -> Result<Peer<Reading>, Thrown> {
    let inside = step(env, from, |r| r.next().filter(|e| accept(e.tag)).map(|e| e.body.len()))?;
    let end = lock(&from.rest).start;
    let rest = Mutex::new(end - inside..end);
    Ok(Peer::new(env, Reading { data: from.data.clone(), rest }))
}

/// Closes the elements that are open inside of level `depth`.
fn close(levels: &mut Vec<Level>, depth: usize) {
    while levels.len() > depth + 1 {
        let Some(done) = levels.pop() else { return };
        if let (Some(tag), Some(outer)) = (done.tag, levels.last_mut()) {
            outer.data.extend(der::wrap(tag, &[&done.data]));
        }
    }
}

impl Writing {
    fn put(&self, element: &[u8]) {
        let mut levels = lock(&self.levels);
        close(&mut levels, self.depth);
        if let Some(l) = levels.last_mut() {
            l.data.extend_from_slice(element);
        }
    }

    fn open(&self, tag: u8) -> Writing {
        let mut levels = lock(&self.levels);
        close(&mut levels, self.depth);
        levels.push(Level { tag: Some(tag), data: Vec::new() });
        Writing { levels: self.levels.clone(), depth: self.depth + 1 }
    }
}

pub(super) fn register(reg: &mut Registry) {
    let mut c = native(reg);
    c.method("asn1_read_init", "([B)J", |env: &Env, data: Ref| {
        let data: Arc<[u8]> = all(env, data)?.into();
        let rest = Mutex::new(0..data.len());
        Ok::<_, Thrown>(Peer::new(env, Reading { data, rest }))
    })
    .method("asn1_read_sequence", "(J)J", |env: &Env, r: Peer<Reading>| {
        enter(env, &r, |t| t == der::SEQUENCE)
    })
    .method("asn1_read_tagged", "(J)J", |env: &Env, r: Peer<Reading>| enter(env, &r, |_| true))
    .method("asn1_read_next_tag_is", "(JI)Z", |_: &Env, r: Peer<Reading>, tag: i32| {
        let rest = lock(&r.rest).clone();
        r.data[rest].first() == Some(&(0xa0 | tag as u8 & 0x1f))
    })
    .method("asn1_read_octetstring", "(J)[B", |env: &Env, r: Peer<Reading>| {
        let bytes = step(env, &r, |r| r.want(der::OCTET_STRING).map(|e| e.body.to_vec()))?;
        array(env, &bytes)
    })
    .method("asn1_read_uint64", "(J)J", |env: &Env, r: Peer<Reading>| {
        step(env, &r, |r| {
            let n = r.unsigned().filter(|n| n.len() <= 8)?;
            Some(n.iter().fold(0u64, |v, b| v << 8 | u64::from(*b)) as i64)
        })
    })
    .method("asn1_read_null", "(J)V", |env: &Env, r: Peer<Reading>| {
        step(env, &r, |r| r.want(der::NULL).filter(|e| e.body.is_empty()).map(|_| ()))
    })
    .method("asn1_read_oid", "(J)Ljava/lang/String;", |env: &Env, r: Peer<Reading>| {
        step(env, &r, |r| der::oid_text(r.want(der::OID)?.body))
    })
    .method("asn1_read_is_empty", "(J)Z", |_: &Env, r: Peer<Reading>| lock(&r.rest).is_empty());
    for name in ["asn1_read_free", "asn1_write_free"] {
        c.method(name, "(J)V", |env: &Env, raw: i64| {
            env.free_peer(raw);
        });
    }
    c.method("asn1_write_init", "()J", |env: &Env| {
        Peer::new(env, Writing { levels: Arc::new(Mutex::new(vec![Level::default()])), depth: 0 })
    })
    .method("asn1_write_sequence", "(J)J", |env: &Env, w: Peer<Writing>| {
        Peer::new(env, w.open(der::SEQUENCE))
    })
    .method("asn1_write_tag", "(JI)J", |env: &Env, w: Peer<Writing>, tag: i32| {
        Peer::new(env, w.open(0xa0 | tag as u8 & 0x1f))
    })
    .method("asn1_write_octetstring", "(J[B)V", |env: &Env, w: Peer<Writing>, data: Ref| {
        w.put(&der::wrap(der::OCTET_STRING, &[&all(env, data)?]));
        Ok::<_, Thrown>(())
    })
    .method("asn1_write_uint64", "(JJ)V", |_: &Env, w: Peer<Writing>, value: i64| {
        w.put(&der::integer(&value.to_be_bytes()));
    })
    .method("asn1_write_null", "(J)V", |_: &Env, w: Peer<Writing>| w.put(&[der::NULL, 0]))
    .method("asn1_write_oid", "(JLjava/lang/String;)V", |env: &Env, w: Peer<Writing>, oid: String| {
        let Some(oid) = der::oid_bytes(&oid) else {
            return Err(env.throw_io("Error writing ASN.1 encoding"));
        };
        w.put(&der::wrap(der::OID, &[&oid]));
        Ok(())
    })
    .method("asn1_write_flush", "(J)V", |_: &Env, w: Peer<Writing>| close(&mut lock(&w.levels), w.depth))
    .method("asn1_write_cleanup", "(J)V", |_: &Env, w: Peer<Writing>| {
        *lock(&w.levels) = vec![Level::default()];
    })
    .method("asn1_write_finish", "(J)[B", |env: &Env, w: Peer<Writing>| {
        let mut levels = lock(&w.levels);
        close(&mut levels, 0);
        let data = levels.first_mut().map(|l| std::mem::take(&mut l.data)).unwrap_or_default();
        drop(levels);
        array(env, &data)
    });
}
