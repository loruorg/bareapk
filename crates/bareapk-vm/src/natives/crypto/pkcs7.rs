//! Collections of certificates: PKCS #7 and `PkiPath`.

use super::bio::Bio;
use super::keys::PARSING;
use super::x509::{self, CertPeer};
use super::{array, crl, der, named, native};
use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown};

const DATA: &str = "1.2.840.113549.1.7.1";
const SIGNED: &str = "1.2.840.113549.1.7.2";

/// Which part Java wants.
const CERTIFICATES: i32 = 1;

/// Writes elements without a length in the form with a length. Files from some tools have them.
fn with_lengths(data: &[u8], depth: usize) -> Option<(Vec<u8>, usize)> {
    let (tag, first) = (*data.first()?, *data.get(1)?);
    if first != 0x80 {
        let whole = der::Reader(data).next()?.whole;
        if tag & 0x20 == 0 {
            return Some((whole.to_vec(), whole.len()));
        }
        let mut inside = der::Reader(whole).next()?.body;
        let mut body = Vec::new();
        while !inside.is_empty() {
            let (part, n) = with_lengths(inside, depth.checked_sub(1)?)?;
            body.extend(part);
            inside = inside.get(n..)?;
        }
        return Some((der::wrap(tag, &[&body]), whole.len()));
    }
    let mut at = 2;
    let mut body = Vec::new();
    while data.get(at..at + 2)? != [0, 0] {
        let (part, n) = with_lengths(&data[at..], depth.checked_sub(1)?)?;
        // The parts of a long string are strings themselves.
        body.extend(if tag == 0x24 { der::Reader(&part).next()?.body.to_vec() } else { part });
        at += n;
    }
    Some((der::wrap(if tag == 0x24 { der::OCTET_STRING } else { tag }, &[&body]), at + 2))
}

/// The certificates or the lists of revoked certificates of a signed message.
fn items(data: &[u8], which: i32) -> Option<Vec<Vec<u8>>> {
    let data = with_lengths(data, 32)?.0;
    let mut info = der::Reader(&data).sequence()?;
    if der::oid_text(info.want(der::OID)?.body)? != SIGNED {
        return None;
    }
    let mut signed = der::Reader(info.want(0xa0)?.body).sequence()?;
    signed.unsigned()?;
    signed.want(der::SET)?;
    signed.want(der::SEQUENCE)?;
    let certificates = signed.want(0xa0);
    let lists = signed.want(0xa1);
    let found = if which == CERTIFICATES { certificates } else { lists };
    Some(found.map_or(Vec::new(), |f| der::Reader(f.body).map(|e| e.whole.to_vec()).collect()))
}

fn handles(env: &Env, data: &[u8], which: i32) -> Result<Ref, Thrown> {
    let items = items(data, which).ok_or_else(|| {
        env.throw(PARSING, "error:10000000:PKCS7 routines:OPENSSL_internal:NOT_PKCS7_SIGNED_DATA")
    })?;
    let mut out: Vec<i64> = Vec::new();
    for i in items {
        out.push(if which == CERTIFICATES {
            x509::parse(env, &i)?.raw()
        } else {
            crl::parse(env, &i)?.raw()
        });
    }
    env.new_array_from(&out)
}

/// The certificates with these numbers, one after the other.
fn joined(env: &Env, certs: Ref) -> Result<Vec<u8>, Thrown> {
    let mut out = Vec::new();
    for raw in env.read_array::<i64>(certs)? {
        let cert: CertPeer = named(env, raw)?;
        out.extend_from_slice(&cert.signed.der);
    }
    Ok(out)
}

fn signed(certs: &[u8]) -> Vec<u8> {
    let oid = |t: &str| der::wrap(der::OID, &[&der::oid_bytes(t).unwrap_or_default()]);
    let content = der::wrap(der::SEQUENCE, &[&oid(DATA)]);
    let empty = der::wrap(der::SET, &[]);
    let body = [&der::integer(&[1])[..], &empty, &content, &der::wrap(0xa0, &[certs]), &empty];
    let body = der::wrap(der::SEQUENCE, &body);
    der::wrap(der::SEQUENCE, &[&oid(SIGNED), &der::wrap(0xa0, &[&body])])
}

pub(super) fn register(reg: &mut Registry) {
    native(reg)
        .method("d2i_PKCS7_bio", "(JI)[J", |env: &Env, bio: Peer<Bio>, which: i32| {
            handles(env, &bio.read_all(env)?, which)
        })
        .method("PEM_read_bio_PKCS7", "(JI)[J", |env: &Env, bio: Peer<Bio>, which: i32| {
            let labels = ["PKCS7", "PKCS #7 SIGNED DATA", "CERTIFICATE"];
            handles(env, &bio.read_pem(env, &labels)?.1, which)
        })
        .method("i2d_PKCS7", "([J)[B", |env: &Env, certs: Ref| array(env, &signed(&joined(env, certs)?)))
        .method("ASN1_seq_pack_X509", "([J)[B", |env: &Env, certs: Ref| {
            array(env, &der::wrap(der::SEQUENCE, &[&joined(env, certs)?]))
        })
        .method("ASN1_seq_unpack_X509_bio", "(J)[J", |env: &Env, bio: Peer<Bio>| {
            let data = bio.read_element(env)?;
            let list = der::Reader(&data).sequence();
            let list = list.ok_or_else(|| env.throw(PARSING, "Error reading X509 path"))?;
            let mut out: Vec<i64> = Vec::new();
            for e in list {
                out.push(x509::parse(env, e.whole)?.raw());
            }
            env.new_array_from(&out)
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_with_and_without_lengths() {
        let one = der::wrap(der::SEQUENCE, &[&der::integer(&[1])]);
        let two = der::wrap(der::SEQUENCE, &[&der::integer(&[2])]);
        let message = signed(&[&one[..], &two].concat());
        assert_eq!(items(&message, CERTIFICATES).unwrap(), [one, two]);
        assert!(items(&message, 2).unwrap().is_empty());
        // The outermost element without a length.
        let mut open = vec![0x30, 0x80];
        open.extend_from_slice(der::Reader(&message).next().unwrap().body);
        open.extend([0, 0]);
        assert_eq!(items(&open, CERTIFICATES).unwrap().len(), 2);
        let deep = [0x30, 0x80].repeat(100);
        assert!(with_lengths(&deep, 32).is_none());
        for n in 0..message.len() {
            assert!(items(&message[..n], CERTIFICATES).is_none());
        }
    }
}
