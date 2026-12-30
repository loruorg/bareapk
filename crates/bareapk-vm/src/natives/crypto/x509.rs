//! X.509 certificates.

use std::fmt::Write;
use std::ops::Range;
use std::sync::Arc;

use super::bio::Bio;
use super::hash::Md;
use super::keys::{PARSING, PKey, PKeyPeer};
use super::sign::{Padding, Salt, Use};
use super::{all, array, der, names, native, peer};
use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown, Value};

/// An extension of a certificate or of a list of revoked certificates.
#[derive(Clone, Debug)]
pub(super) struct Extension {
    pub oid: String,
    pub critical: bool,
    /// The octet string with the value, with its tag and length.
    pub value: Vec<u8>,
}

impl Extension {
    /// The element inside of the octet string.
    pub fn inner(&self) -> Option<der::Element<'_>> {
        der::Reader(der::Reader(&self.value).next()?.body).next()
    }
}

/// Extensions that the library checks itself or leaves to its caller on purpose.
pub(super) fn is_known(oid: &str) -> bool {
    matches!(
        oid,
        "2.16.840.1.113730.1.1"
            | "2.5.29.15"
            | "2.5.29.17"
            | "2.5.29.19"
            | "2.5.29.30"
            | "2.5.29.32"
            | "2.5.29.33"
            | "2.5.29.36"
            | "2.5.29.37"
            | "2.5.29.54"
    )
}

/// Reads a list of extensions, without the sequence around it.
pub(super) fn extensions(list: der::Reader<'_>) -> Option<Vec<Extension>> {
    list.map(|e| {
        let mut e = der::Reader(e.body);
        let oid = der::oid_text(e.want(der::OID)?.body)?;
        let critical = e.want(1).is_some_and(|b| b.body != [0]);
        Some(Extension { oid, critical, value: e.want(der::OCTET_STRING)?.whole.to_vec() })
    })
    .collect()
}

/// A signed structure: what is signed, with what, and the signature.
#[derive(Clone, Debug)]
pub(super) struct Signed {
    pub der: Vec<u8>,
    pub body: Range<usize>,
    /// The inside of the algorithm: its identifier and parameter.
    algorithm: Range<usize>,
    signature: Range<usize>,
}

impl Signed {
    pub fn new(data: &[u8]) -> Option<Signed> {
        let whole = der::Reader(data).next()?.whole;
        let mut outer = der::Reader(whole).sequence()?;
        let at = |part: &[u8]| {
            let start = part.as_ptr().addr() - whole.as_ptr().addr();
            start..start + part.len()
        };
        let body = outer.want(der::SEQUENCE)?.whole;
        let algorithm = outer.want(der::SEQUENCE)?.body;
        let signature = outer.want(der::BIT_STRING)?.body;
        let signature = if signature.is_empty() { signature } else { &signature[1..] };
        Some(Signed {
            body: at(body),
            algorithm: at(algorithm),
            signature: at(signature),
            der: whole.to_vec(),
        })
    }

    /// The elements of the signed part.
    pub fn fields(&self) -> der::Reader<'_> {
        der::Reader(self.body()).sequence().unwrap_or(der::Reader(&[]))
    }

    pub fn body(&self) -> &[u8] {
        &self.der[self.body.clone()]
    }

    pub fn signature(&self) -> &[u8] {
        &self.der[self.signature.clone()]
    }

    fn algorithm(&self) -> der::Reader<'_> {
        der::Reader(&self.der[self.algorithm.clone()])
    }

    pub fn algorithm_oid(&self) -> Option<String> {
        der::oid_text(self.algorithm().want(der::OID)?.body)
    }

    pub fn algorithm_parameter(&self) -> Option<Vec<u8>> {
        self.algorithm().nth(1).map(|e| e.whole.to_vec())
    }

    pub fn verify(&self, env: &Env, key: &Arc<PKey>) -> Result<(), Thrown> {
        let fail = |class: &str, why: &str| Err(env.throw(class, &format!("X509_verify: {why}")));
        let Some(how) = self.method(key) else {
            return fail("java/security/NoSuchAlgorithmException", "UNSUPPORTED_ALGORITHM");
        };
        let is_ec = self.algorithm_oid().is_some_and(|o| o.starts_with("1.2.840.10045."));
        if is_ec != matches!(**key, PKey::Ec(_)) {
            return fail("java/security/InvalidKeyException", "WRONG_PUBLIC_KEY_TYPE");
        }
        let digest = how.md.hash(&[self.body()]);
        if how.verify(&digest, self.signature()) {
            Ok(())
        } else {
            fail("java/security/SignatureException", "BAD_SIGNATURE")
        }
    }

    /// How the signature was made.
    fn method(&self, key: &Arc<PKey>) -> Option<Use> {
        let md = match &*self.algorithm_oid()? {
            "1.2.840.113549.1.1.4" => Md::Md5,
            "1.2.840.113549.1.1.5" | "1.2.840.10045.4.1" => Md::Sha1,
            "1.2.840.113549.1.1.14" | "1.2.840.10045.4.3.1" => Md::Sha224,
            "1.2.840.113549.1.1.11" | "1.2.840.10045.4.3.2" => Md::Sha256,
            "1.2.840.113549.1.1.12" | "1.2.840.10045.4.3.3" => Md::Sha384,
            "1.2.840.113549.1.1.13" | "1.2.840.10045.4.3.4" => Md::Sha512,
            "1.2.840.113549.1.1.10" => return self.pss(key),
            _ => return None,
        };
        Some(Use::new(Arc::clone(key), md))
    }

    fn pss(&self, key: &Arc<PKey>) -> Option<Use> {
        let digest = |e: der::Element<'_>| {
            let oid = der::Reader(e.body).want(der::OID)?.body;
            Some(match &*der::oid_text(oid)? {
                "1.3.14.3.2.26" => Md::Sha1,
                "2.16.840.1.101.3.4.2.1" => Md::Sha256,
                "2.16.840.1.101.3.4.2.2" => Md::Sha384,
                "2.16.840.1.101.3.4.2.3" => Md::Sha512,
                _ => return None,
            })
        };
        let parameter = self.algorithm_parameter()?;
        let (mut md, mut mgf, mut salt) = (Md::Sha1, Md::Sha1, 20);
        for part in der::Reader(&parameter).sequence()? {
            let inner = der::Reader(part.body).next()?;
            match part.tag {
                0xa0 => md = digest(inner)?,
                0xa1 => mgf = digest(der::Reader(inner.body).nth(1)?)?,
                0xa2 => salt = inner.body.iter().take(4).fold(0, |v, b| v << 8 | usize::from(*b)),
                _ => {}
            }
        }
        let mut how = Use::new(Arc::clone(key), md);
        (how.padding, how.salt, how.mgf) = (Padding::Pss, Salt::Bytes(salt), Some(mgf));
        Some(how)
    }
}

pub(super) struct Cert {
    pub signed: Signed,
    version: i64,
    serial: Vec<u8>,
    pub issuer: Vec<u8>,
    not_before: i64,
    not_after: i64,
    pub subject: Vec<u8>,
    pub spki: Vec<u8>,
    issuer_id: Option<Vec<u8>>,
    subject_id: Option<Vec<u8>>,
    pub extensions: Vec<Extension>,
}

pub(super) type CertPeer = Peer<Arc<Cert>>;

impl Cert {
    pub fn new(data: &[u8]) -> Option<Cert> {
        let signed = Signed::new(data)?;
        let mut f = signed.fields();
        let version = f.want(0xa0).and_then(|v| der::Reader(v.body).unsigned().map(<[u8]>::to_vec));
        let serial = f.want(der::INTEGER)?.body.to_vec();
        f.want(der::SEQUENCE)?;
        let issuer = f.want(der::SEQUENCE)?.whole.to_vec();
        let mut validity = f.sequence()?;
        let (not_before, not_after) = (der::time(&validity.next()?)?, der::time(&validity.next()?)?);
        let subject = f.want(der::SEQUENCE)?.whole.to_vec();
        let spki = f.want(der::SEQUENCE)?.whole.to_vec();
        let issuer_id = f.want(0x81).map(|e| e.body.to_vec());
        let subject_id = f.want(0x82).map(|e| e.body.to_vec());
        let extensions = match f.want(0xa3) {
            Some(e) => extensions(der::Reader(e.body).sequence()?)?,
            None => Vec::new(),
        };
        let version = version.map_or(0, |v| v.iter().take(4).fold(0, |v, b| v << 8 | i64::from(*b)));
        Some(Cert {
            version,
            serial,
            issuer,
            not_before,
            not_after,
            subject,
            spki,
            issuer_id,
            subject_id,
            extensions,
            signed,
        })
    }

    pub fn serial(&self) -> &[u8] {
        &self.serial
    }

    pub fn extension(&self, oid: &str) -> Option<&Extension> {
        self.extensions.iter().find(|e| e.oid == oid)
    }

    /// If it is an authority, and the length of the path below it.
    fn constraints(&self) -> (bool, Option<i32>) {
        let Some(value) = self.extension("2.5.29.19").and_then(Extension::inner) else {
            return (false, None);
        };
        let mut r = der::Reader(value.body);
        let ca = r.want(1).is_some_and(|b| b.body != [0]);
        let length = r.unsigned().filter(|n| n.len() <= 3);
        (ca, length.map(|n| n.iter().fold(0, |v, b| v << 8 | i32::from(*b))))
    }

    fn body_without(&self, oid: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for f in self.signed.fields() {
            let list = (f.tag == 0xa3).then(|| der::Reader(f.body).sequence()).flatten();
            let Some(list) = list else {
                out.extend_from_slice(f.whole);
                continue;
            };
            let is_other = |e: &der::Element<'_>| {
                der::Reader(e.body).want(der::OID).and_then(|o| der::oid_text(o.body)).as_deref() != Some(oid)
            };
            let kept: Vec<u8> = list.filter(is_other).flat_map(|e| e.whole.iter().copied()).collect();
            if !kept.is_empty() {
                out.extend(der::wrap(0xa3, &[&der::wrap(der::SEQUENCE, &[&kept])]));
            }
        }
        der::wrap(der::SEQUENCE, &[&out])
    }

    fn describe(&self) -> String {
        let mut out = String::from("Certificate:\n    Data:\n");
        let _ = writeln!(out, "        Version: {} (0x{:x})", self.version + 1, self.version);
        let _ = writeln!(out, "        Serial Number:\n            {}", hex(&self.serial, ":"));
        let algorithm = self.signed.algorithm_oid().unwrap_or_default();
        let _ = writeln!(out, "    Signature Algorithm: {}", algorithm_name(&algorithm));
        let _ = writeln!(out, "        Issuer: {}", names::one_line(&self.issuer));
        let _ = writeln!(out, "        Validity");
        let _ = writeln!(out, "            Not Before: {}", time_text(self.not_before));
        let _ = writeln!(out, "            Not After : {}", time_text(self.not_after));
        let _ = writeln!(out, "        Subject: {}", names::one_line(&self.subject));
        let _ = writeln!(out, "        Subject Public Key Info:");
        let key = der::Reader(&self.spki).sequence().and_then(|mut r| r.sequence()?.want(der::OID));
        let key = key.and_then(|o| der::oid_text(o.body)).unwrap_or_default();
        let _ = writeln!(out, "            Public Key Algorithm: {}", algorithm_name(&key));
        if !self.extensions.is_empty() {
            let _ = writeln!(out, "        X509v3 extensions:");
            describe_extensions(&mut out, &self.extensions);
        }
        let _ = writeln!(out, "    Signature Algorithm: {}", algorithm_name(&algorithm));
        for row in self.signed.signature().chunks(18) {
            let _ = writeln!(out, "         {}", hex(row, ":"));
        }
        out
    }
}

pub(super) fn describe_extensions(out: &mut String, list: &[Extension]) {
    for e in list {
        let critical = if e.critical { " critical" } else { "" };
        let value = der::Reader(&e.value).next().map_or(&[][..], |v| v.body);
        let _ = writeln!(out, "            {}:{critical}\n                {}", e.oid, hex(value, ":"));
    }
}

pub(super) fn hex(bytes: &[u8], separator: &str) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(separator)
}

pub(super) fn algorithm_name(oid: &str) -> &str {
    match oid {
        "1.2.840.113549.1.1.1" => "rsaEncryption",
        "1.2.840.113549.1.1.4" => "md5WithRSAEncryption",
        "1.2.840.113549.1.1.5" => "sha1WithRSAEncryption",
        "1.2.840.113549.1.1.10" => "rsassaPss",
        "1.2.840.113549.1.1.11" => "sha256WithRSAEncryption",
        "1.2.840.113549.1.1.12" => "sha384WithRSAEncryption",
        "1.2.840.113549.1.1.13" => "sha512WithRSAEncryption",
        "1.2.840.10045.2.1" => "id-ecPublicKey",
        "1.2.840.10045.4.1" => "ecdsa-with-SHA1",
        "1.2.840.10045.4.3.2" => "ecdsa-with-SHA256",
        "1.2.840.10045.4.3.3" => "ecdsa-with-SHA384",
        "1.2.840.10045.4.3.4" => "ecdsa-with-SHA512",
        other => other,
    }
}

/// `Jan  5 12:00:00 2024 GMT`.
pub(super) fn time_text(seconds: i64) -> String {
    const MONTHS: [&str; 12] =
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (year, month, day) = der::date(seconds.div_euclid(86_400));
    let s = seconds.rem_euclid(86_400);
    let month = MONTHS[(month - 1).clamp(0, 11) as usize];
    format!("{month} {day:2} {:02}:{:02}:{:02} {year} GMT", s / 3600, s / 60 % 60, s % 60)
}

/// Java code gets a time as a pointer that it only gives back to `ASN1_TIME_to_Calendar`. The number has the time
/// itself, with a bit that keeps it from being zero.
pub(super) fn time_handle(seconds: i64) -> i64 {
    seconds << 1 | 1
}

/// The bits of a bit string as `boolean[]`.
fn bits(env: &Env, body: &[u8]) -> Result<Ref, Thrown> {
    let Some((unused, bytes)) = body.split_first() else { return Ok(Ref::NULL) };
    let n = (bytes.len() * 8).saturating_sub(usize::from(*unused));
    let bits: Vec<bool> = (0..n).map(|i| bytes[i / 8] >> (7 - i % 8) & 1 != 0).collect();
    env.new_array_from(&bits)
}

pub(super) fn oids(env: &Env, list: &[Extension], critical: i32) -> Result<Ref, Thrown> {
    let found: Vec<&str> =
        list.iter().filter(|e| e.critical == (critical != 0)).map(|e| e.oid.as_str()).collect();
    if found.is_empty() { Ok(Ref::NULL) } else { env.new_string_array(&found) }
}

pub(super) fn parse(env: &Env, data: &[u8]) -> Result<CertPeer, Thrown> {
    let bad =
        || env.throw(PARSING, "error:0c000000:ASN.1 encoding routines:OPENSSL_internal:NESTED_ASN1_ERROR");
    Cert::new(data).map(|c| Peer::new(env, Arc::new(c))).ok_or_else(bad)
}

/// `Object[][]` with the kind and value of each name.
fn general_names(env: &Env, cert: &Cert, which: i32) -> Result<Ref, Thrown> {
    let oid = match which {
        1 => "2.5.29.17",
        2 => "2.5.29.18",
        _ => return Ok(Ref::NULL),
    };
    let Some(list) = cert.extension(oid).and_then(Extension::inner) else { return Ok(Ref::NULL) };
    let object = env.find_class("java/lang/Object")?;
    let rows = env.ref_vec();
    for (kind, value) in der::Reader(list.body).filter_map(|e| names::general(&e)) {
        let row = env.ref_vec();
        row.push(env.box_value(Value::Int(kind))?);
        row.push(match value {
            names::General::Text(t) => env.new_string(&t)?,
            names::General::Bytes(b) => array(env, &b)?,
        });
        rows.push(row.to_array(object)?);
    }
    if rows.is_empty() { Ok(Ref::NULL) } else { rows.to_array(env.find_class("[Ljava/lang/Object;")?) }
}

/// The extension of an OCSP answer for one certificate. The only one in use has timestamps of transparency logs.
fn ocsp_extension(answer: &[u8], oid: &str, serial: &[u8]) -> Option<Vec<u8>> {
    let mut r = der::Reader(answer).sequence()?;
    r.next()?;
    let mut bytes = der::Reader(r.want(0xa0)?.body).sequence()?;
    bytes.want(der::OID)?;
    let mut basic = der::Reader(bytes.want(der::OCTET_STRING)?.body).sequence()?;
    let mut data = basic.sequence()?;
    let answers = data.find(|e| e.tag == der::SEQUENCE)?;
    for one in der::Reader(answers.body) {
        let mut one = der::Reader(one.body);
        let id = one.sequence()?;
        if id.last().is_none_or(|e| e.body != serial) {
            continue;
        }
        let list = one.find(|e| e.tag == 0xa1)?;
        let found = extensions(der::Reader(list.body).sequence()?)?;
        return found.into_iter().find(|e| e.oid == oid).map(|e| e.value);
    }
    None
}

/// A native that answers a question about a certificate.
fn ask<T>(f: impl Fn(&Env, &Cert) -> T) -> impl Fn(&Env, CertPeer, Ref) -> T {
    move |env, cert, _| f(env, &cert)
}

pub(super) fn register(reg: &mut Registry) {
    let mut c = native(reg);
    c.method("d2i_X509", "([B)J", |env: &Env, data: Ref| parse(env, &all(env, data)?))
        .method("d2i_X509_bio", "(J)J", |env: &Env, bio: Peer<Bio>| parse(env, &bio.read_element(env)?))
        .method("PEM_read_bio_X509", "(J)J", |env: &Env, bio: Peer<Bio>| {
            let labels = ["CERTIFICATE", "X509 CERTIFICATE", "TRUSTED CERTIFICATE"];
            parse(env, &bio.read_pem(env, &labels)?.1)
        })
        .method("X509_free", sig!(CERT => "V"), |env: &Env, raw: i64, _: Ref| {
            env.free_peer(raw);
        })
        .method("X509_cmp", sig!(CERT CERT => "I"), |_: &Env, a: CertPeer, _: Ref, b: CertPeer, _: Ref| {
            a.signed.der.cmp(&b.signed.der) as i32
        })
        .method(
            "X509_check_issued",
            sig!(CERT CERT => "I"),
            |_: &Env, issuer: CertPeer, _: Ref, cert: CertPeer, _: Ref| {
                // 29 is X509_V_ERR_SUBJECT_ISSUER_MISMATCH.
                if issuer.subject == cert.issuer { 0 } else { 29 }
            },
        )
        .method("X509_verify", sig!(CERT KEY => "V"), |env: &Env, cert: CertPeer, _: Ref, key: Ref| {
            let key: PKeyPeer = peer(env, key)?;
            cert.signed.verify(env, &key)
        })
        .method("X509_supported_extension", "(J)I", |_: &Env, extension: i64| i32::from(extension == 2))
        .method(
            "ASN1_TIME_to_Calendar",
            "(JLjava/util/Calendar;)V",
            |env: &Env, time: i64, calendar: Ref| {
                if time == 0 {
                    return Err(env.throw_null("asn1Time == null"));
                }
                let seconds = time >> 1;
                let (year, month, day) = der::date(seconds.div_euclid(86_400));
                let s = seconds.rem_euclid(86_400);
                let parts = [year, month - 1, day, s / 3600, s / 60 % 60, s % 60].map(|v| v as i32);
                let [a, b, c, d, e, f] = parts;
                env.call::<()>(calendar, "set", "(IIIIII)V", (a, b, c, d, e, f))
            },
        );
    register_fields(reg);
}

fn register_fields(reg: &mut Registry) {
    let mut c = native(reg);
    let bytes = sig!(CERT => "[B");
    c.method("i2d_X509", bytes, ask(|env, c| array(env, &c.signed.der)))
        .method("i2d_X509_PUBKEY", bytes, ask(|env, c| array(env, &c.spki)))
        .method("X509_get_serialNumber", bytes, ask(|env, c| array(env, &c.serial)))
        .method("X509_get_issuer_name", bytes, ask(|env, c| array(env, &c.issuer)))
        .method("X509_get_subject_name", bytes, ask(|env, c| array(env, &c.subject)))
        .method("get_X509_signature", bytes, ask(|env, c| array(env, c.signed.signature())))
        .method("get_X509_tbs_cert", bytes, ask(|env, c| array(env, c.signed.body())))
        .method(
            "get_X509_sig_alg_parameter",
            bytes,
            ask(|env, c| c.signed.algorithm_parameter().map_or(Ok(Ref::NULL), |p| array(env, &p))),
        )
        .method(
            "get_X509_sig_alg_oid",
            sig!(CERT => "Ljava/lang/String;"),
            ask(|_, c| c.signed.algorithm_oid()),
        )
        .method(
            "get_X509_pubkey_oid",
            sig!(CERT => "Ljava/lang/String;"),
            ask(|_, c| {
                let oid = der::Reader(&c.spki).sequence().and_then(|mut r| r.sequence()?.want(der::OID));
                oid.and_then(|o| der::oid_text(o.body))
            }),
        )
        .method("X509_get_version", sig!(CERT => "J"), ask(|_, c| c.version))
        .method("X509_get_notBefore", sig!(CERT => "J"), ask(|_, c| time_handle(c.not_before)))
        .method("X509_get_notAfter", sig!(CERT => "J"), ask(|_, c| time_handle(c.not_after)))
        .method(
            "X509_get_pubkey",
            sig!(CERT => "J"),
            ask(|env, c| match PKey::from_spki(&c.spki) {
                Ok(k) => Ok(k.into_peer(env)),
                Err("UNSUPPORTED_ALGORITHM") => {
                    Err(env.throw("java/security/NoSuchAlgorithmException", "UNSUPPORTED_ALGORITHM"))
                }
                Err(why) => Err(env.throw("java/security/InvalidKeyException", why)),
            }),
        )
        .method(
            "get_X509_ex_flags",
            sig!(CERT => "I"),
            ask(|_, c| {
                let ca = if c.constraints().0 { 0x10 } else { 0 };
                let unknown = c.extensions.iter().any(|e| e.critical && !is_known(&e.oid));
                ca | if unknown { 0x200 } else { 0 }
            }),
        )
        .method("get_X509_ex_pathlen", sig!(CERT => "I"), ask(|_, c| c.constraints().1.unwrap_or(-1)))
        .method(
            "get_X509_ex_kusage",
            sig!(CERT => "[Z"),
            ask(|env, c| match c.extension("2.5.29.15").and_then(Extension::inner) {
                Some(e) if e.tag == der::BIT_STRING => bits(env, e.body),
                _ => Ok(Ref::NULL),
            }),
        )
        .method(
            "get_X509_ex_xkusage",
            sig!(CERT => "[Ljava/lang/String;"),
            ask(|env, c| match c.extension("2.5.29.37").and_then(Extension::inner) {
                Some(e) => {
                    let oids: Vec<String> =
                        der::Reader(e.body).filter_map(|o| der::oid_text(o.body)).collect();
                    env.new_string_array(&oids)
                }
                None => Ok(Ref::NULL),
            }),
        )
        .method(
            "get_X509_issuerUID",
            sig!(CERT => "[Z"),
            ask(|env, c| c.issuer_id.as_ref().map_or(Ok(Ref::NULL), |b| bits(env, b))),
        )
        .method(
            "get_X509_subjectUID",
            sig!(CERT => "[Z"),
            ask(|env, c| c.subject_id.as_ref().map_or(Ok(Ref::NULL), |b| bits(env, b))),
        )
        .method(
            "get_X509_ext_oids",
            sig!(CERT "I" => "[Ljava/lang/String;"),
            |env: &Env, cert: CertPeer, _: Ref, critical: i32| oids(env, &cert.extensions, critical),
        )
        .method(
            "X509_get_ext_oid",
            sig!(CERT "Ljava/lang/String;" => "[B"),
            |env: &Env, cert: CertPeer, _: Ref, oid: String| {
                cert.extension(&oid).map_or(Ok(Ref::NULL), |e| array(env, &e.value))
            },
        )
        .method(
            "get_X509_tbs_cert_without_ext",
            sig!(CERT "Ljava/lang/String;" => "[B"),
            |env: &Env, cert: CertPeer, _: Ref, oid: String| array(env, &cert.body_without(&oid)),
        )
        .method(
            "get_X509_GENERAL_NAME_stack",
            sig!(CERT "I" => "[[Ljava/lang/Object;"),
            |env: &Env, cert: CertPeer, _: Ref, which: i32| general_names(env, &cert, which),
        )
        .method(
            "get_ocsp_single_extension",
            sig!("[BLjava/lang/String;" CERT CERT => "[B"),
            |env: &Env, answer: Ref, oid: String, cert: CertPeer, _: Ref, _: CertPeer, _: Ref| {
                let answer = all(env, answer)?;
                ocsp_extension(&answer, &oid, cert.serial()).map_or(Ok(Ref::NULL), |v| array(env, &v))
            },
        )
        .method(
            "X509_print_ex",
            sig!("J" CERT "JJ" => "V"),
            |env: &Env, out: Peer<Bio>, cert: CertPeer, _: Ref, _: i64, _: i64| {
                out.write(env, cert.describe().as_bytes())
            },
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_for_people() {
        assert_eq!(time_text(0), "Jan  1 00:00:00 1970 GMT");
        assert_eq!(time_text(1_709_208_000), "Feb 29 12:00:00 2024 GMT");
    }

    #[test]
    fn damaged_certificates_are_refused() {
        // A structure with the right shape, cut at each place.
        let int = der::integer(&[5]);
        let alg = der::wrap(der::SEQUENCE, &[&der::wrap(der::OID, &[&[0x2a, 3]])]);
        let name = der::wrap(der::SEQUENCE, &[]);
        let time = der::wrap(der::UTC_TIME, &[b"240101000000Z"]);
        let validity = der::wrap(der::SEQUENCE, &[&time, &time]);
        let body = der::wrap(der::SEQUENCE, &[&int, &alg, &name, &validity, &name, &alg]);
        let whole = der::wrap(der::SEQUENCE, &[&body, &alg, &der::wrap(der::BIT_STRING, &[&[0, 1, 2]])]);
        let cert = Cert::new(&whole).unwrap();
        assert_eq!((cert.version, cert.serial(), cert.signed.signature()), (0, &[5][..], &[1, 2][..]));
        for n in 0..whole.len() {
            assert!(Cert::new(&whole[..n]).is_none());
        }
        for i in 0..whole.len() {
            let mut bad = whole.clone();
            bad[i] ^= 0xff;
            let _ = Cert::new(&bad);
        }
    }
}
