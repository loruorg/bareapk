//! Lists of revoked certificates.

use std::fmt::Write;
use std::sync::Arc;

use super::bio::Bio;
use super::keys::{PARSING, PKeyPeer};
use super::x509::{self, CertPeer, Extension, Signed};
use super::{all, array, der, names, native, peer};
use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown};

struct Revoked {
    der: Vec<u8>,
    serial: Vec<u8>,
    date: i64,
    extensions: Vec<Extension>,
}

pub(super) struct Crl {
    signed: Signed,
    version: i64,
    issuer: Vec<u8>,
    last: i64,
    next: Option<i64>,
    revoked: Vec<Arc<Revoked>>,
    extensions: Vec<Extension>,
}

type CrlPeer = Peer<Arc<Crl>>;
type RevokedPeer = Peer<Arc<Revoked>>;

impl Crl {
    fn new(data: &[u8]) -> Option<Crl> {
        let signed = Signed::new(data)?;
        let mut f = signed.fields();
        let version = f.unsigned().map_or(0, |v| v.iter().take(4).fold(0, |v, b| v << 8 | i64::from(*b)));
        f.want(der::SEQUENCE)?;
        let issuer = f.want(der::SEQUENCE)?.whole.to_vec();
        let last = der::time(&f.next()?)?;
        let next = match f.peek() {
            Some(der::UTC_TIME | der::GENERALIZED_TIME) => Some(der::time(&f.next()?)?),
            _ => None,
        };
        let mut revoked = Vec::new();
        for e in f.sequence().unwrap_or(der::Reader(&[])) {
            let mut r = der::Reader(e.body);
            revoked.push(Arc::new(Revoked {
                der: e.whole.to_vec(),
                serial: r.want(der::INTEGER)?.body.to_vec(),
                date: der::time(&r.next()?)?,
                extensions: r.sequence().map_or(Some(Vec::new()), x509::extensions)?,
            }));
        }
        let extensions = match f.want(0xa0) {
            Some(e) => x509::extensions(der::Reader(e.body).sequence()?)?,
            None => Vec::new(),
        };
        Some(Crl { version, issuer, last, next, revoked, extensions, signed })
    }

    fn describe(&self) -> String {
        let algorithm = self.signed.algorithm_oid().unwrap_or_default();
        let algorithm = x509::algorithm_name(&algorithm);
        let mut out = String::from("Certificate Revocation List (CRL):\n");
        let _ = writeln!(out, "        Version {} (0x{:x})", self.version + 1, self.version);
        let _ = writeln!(out, "    Signature Algorithm: {algorithm}");
        let _ = writeln!(out, "        Issuer: {}", names::one_line(&self.issuer));
        let _ = writeln!(out, "        Last Update: {}", x509::time_text(self.last));
        let next = self.next.map_or("NONE".to_owned(), x509::time_text);
        let _ = writeln!(out, "        Next Update: {next}");
        if !self.extensions.is_empty() {
            let _ = writeln!(out, "        CRL extensions:");
            x509::describe_extensions(&mut out, &self.extensions);
        }
        let title =
            if self.revoked.is_empty() { "No Revoked Certificates." } else { "Revoked Certificates:" };
        let _ = writeln!(out, "{title}");
        self.revoked.iter().for_each(|r| out.push_str(&r.describe()));
        out
    }

    fn find(&self, serial: &[u8]) -> Option<&Arc<Revoked>> {
        self.revoked.iter().find(|r| r.serial == serial)
    }
}

impl Revoked {
    fn describe(&self) -> String {
        let mut out = format!("    Serial Number: {}\n", x509::hex(&self.serial, "").to_uppercase());
        let _ = writeln!(out, "        Revocation Date: {}", x509::time_text(self.date));
        if !self.extensions.is_empty() {
            let _ = writeln!(out, "        CRL entry extensions:");
            x509::describe_extensions(&mut out, &self.extensions);
        }
        out
    }
}

pub(super) fn parse(env: &Env, data: &[u8]) -> Result<CrlPeer, Thrown> {
    let bad =
        || env.throw(PARSING, "error:0c000000:ASN.1 encoding routines:OPENSSL_internal:NESTED_ASN1_ERROR");
    Crl::new(data).map(|c| Peer::new(env, Arc::new(c))).ok_or_else(bad)
}

/// Java code gets an extension as a pointer that it only gives to `X509_supported_extension`: 2 for an extension that
/// is supported, 1 for any other, 0 for none.
fn extension_handle(list: &[Extension], oid: &str) -> i64 {
    list.iter().find(|e| e.oid == oid).map_or(0, |e| 1 + i64::from(x509::is_known(&e.oid)))
}

fn extension_value(env: &Env, list: &[Extension], oid: &str) -> Result<Ref, Thrown> {
    list.iter().find(|e| e.oid == oid).map_or(Ok(Ref::NULL), |e| array(env, &e.value))
}

/// A native that answers a question about a list.
fn ask<T>(f: impl Fn(&Env, &Crl) -> T) -> impl Fn(&Env, CrlPeer, Ref) -> T {
    move |env, crl, _| f(env, &crl)
}

fn entry(env: &Env, found: Option<&Arc<Revoked>>) -> i64 {
    found.map_or(0, |r| Peer::new(env, r.clone()).raw())
}

pub(super) fn register(reg: &mut Registry) {
    let mut c = native(reg);
    let bytes = sig!(CRL => "[B");
    let number = sig!(CRL => "J");
    c.method("d2i_X509_CRL_bio", "(J)J", |env: &Env, bio: Peer<Bio>| parse(env, &bio.read_element(env)?))
        .method("PEM_read_bio_X509_CRL", "(J)J", |env: &Env, bio: Peer<Bio>| {
            parse(env, &bio.read_pem(env, &["X509 CRL"])?.1)
        })
        .method("X509_CRL_free", sig!(CRL => "V"), |env: &Env, raw: i64, _: Ref| {
            env.free_peer(raw);
        })
        .method("i2d_X509_CRL", bytes, ask(|env, c| array(env, &c.signed.der)))
        .method("get_X509_CRL_crl_enc", bytes, ask(|env, c| array(env, c.signed.body())))
        .method("get_X509_CRL_signature", bytes, ask(|env, c| array(env, c.signed.signature())))
        .method("X509_CRL_get_issuer_name", bytes, ask(|env, c| array(env, &c.issuer)))
        .method(
            "get_X509_CRL_sig_alg_parameter",
            bytes,
            ask(|env, c| c.signed.algorithm_parameter().map_or(Ok(Ref::NULL), |p| array(env, &p))),
        )
        .method(
            "get_X509_CRL_sig_alg_oid",
            sig!(CRL => "Ljava/lang/String;"),
            ask(|_, c| c.signed.algorithm_oid()),
        )
        .method("X509_CRL_get_version", number, ask(|_, c| c.version))
        .method("X509_CRL_get_lastUpdate", number, ask(|_, c| x509::time_handle(c.last)))
        .method("X509_CRL_get_nextUpdate", number, ask(|_, c| c.next.map_or(0, x509::time_handle)))
        .method(
            "X509_CRL_get_REVOKED",
            sig!(CRL => "[J"),
            ask(|env, c| {
                if c.revoked.is_empty() {
                    return Ok(Ref::NULL);
                }
                let all: Vec<i64> = c.revoked.iter().map(|r| Peer::new(env, r.clone()).raw()).collect();
                env.new_array_from(&all)
            }),
        )
        .method(
            "get_X509_CRL_ext_oids",
            sig!(CRL "I" => "[Ljava/lang/String;"),
            |env: &Env, crl: CrlPeer, _: Ref, critical: i32| x509::oids(env, &crl.extensions, critical),
        )
        .method(
            "X509_CRL_get_ext",
            sig!(CRL "Ljava/lang/String;" => "J"),
            |_: &Env, crl: CrlPeer, _: Ref, oid: String| extension_handle(&crl.extensions, &oid),
        )
        .method(
            "X509_CRL_get_ext_oid",
            sig!(CRL "Ljava/lang/String;" => "[B"),
            |env: &Env, crl: CrlPeer, _: Ref, oid: String| extension_value(env, &crl.extensions, &oid),
        )
        .method(
            "X509_CRL_get0_by_cert",
            sig!(CRL CERT => "J"),
            |env: &Env, crl: CrlPeer, _: Ref, cert: CertPeer, _: Ref| {
                let found = if crl.issuer == cert.issuer { crl.find(cert.serial()) } else { None };
                entry(env, found)
            },
        )
        .method(
            "X509_CRL_get0_by_serial",
            sig!(CRL "[B" => "J"),
            |env: &Env, crl: CrlPeer, _: Ref, serial: Ref| {
                let serial = all(env, serial)?;
                Ok::<_, Thrown>(entry(env, crl.find(&serial)))
            },
        )
        .method("X509_CRL_verify", sig!(CRL KEY => "V"), |env: &Env, crl: CrlPeer, _: Ref, key: Ref| {
            let key: PKeyPeer = peer(env, key)?;
            crl.signed.verify(env, &key)
        })
        .method("X509_CRL_print", sig!("J" CRL => "V"), |env: &Env, out: Peer<Bio>, crl: CrlPeer, _: Ref| {
            out.write(env, crl.describe().as_bytes())
        })
        // The entries never change, so a copy is the same number.
        .method("X509_REVOKED_dup", "(J)J", |_: &Env, entry: RevokedPeer| entry)
        .method("X509_REVOKED_print", "(JJ)V", |env: &Env, out: Peer<Bio>, entry: RevokedPeer| {
            out.write(env, entry.describe().as_bytes())
        })
        .method("X509_REVOKED_get_serialNumber", "(J)[B", |env: &Env, entry: RevokedPeer| {
            array(env, &entry.serial)
        })
        .method("get_X509_REVOKED_revocationDate", "(J)J", |_: &Env, entry: RevokedPeer| {
            x509::time_handle(entry.date)
        })
        .method("i2d_X509_REVOKED", "(J)[B", |env: &Env, entry: RevokedPeer| array(env, &entry.der))
        .method(
            "get_X509_REVOKED_ext_oids",
            "(JI)[Ljava/lang/String;",
            |env: &Env, entry: RevokedPeer, critical: i32| x509::oids(env, &entry.extensions, critical),
        )
        .method(
            "X509_REVOKED_get_ext",
            "(JLjava/lang/String;)J",
            |_: &Env, entry: RevokedPeer, oid: String| extension_handle(&entry.extensions, &oid),
        )
        .method(
            "X509_REVOKED_get_ext_oid",
            "(JLjava/lang/String;)[B",
            |env: &Env, entry: RevokedPeer, oid: String| extension_value(env, &entry.extensions, &oid),
        );
}
