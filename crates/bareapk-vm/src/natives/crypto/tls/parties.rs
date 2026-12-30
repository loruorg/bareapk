//! What the TLS engine asks for during a handshake: certificates, signatures and old sessions.
//!
//! The engine calls these objects without a place for our own arguments. [`Call`] tells them which native call they
//! work for.

use std::cell::Cell;
use std::fmt;
use std::ptr;
use std::sync::{Arc, Mutex};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{
    ClientSessionStore, ResolvesClientCert, Tls12ClientSessionValue, Tls13ClientSessionValue,
};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::{CertifiedKey, Signer, SigningKey};
use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName, Error, NamedGroup, SignatureAlgorithm,
    SignatureScheme,
};

use super::super::ec::Curve;
use super::super::hash::{Md, lock};
use super::super::keys::PKey;
use super::super::sign::{Padding, Salt, Use};
use super::super::x509::Cert;
use super::connection::Ssl;
use crate::Env;
use crate::object::Ref;

thread_local! {
    static CURRENT: Cell<*const Call<'static>> = const { Cell::new(ptr::null()) };
}

/// The native call that drives the engine on this thread.
pub(super) struct Call<'a> {
    pub env: &'a Env,
    pub ssl: &'a Ssl,
    /// The object with the callbacks.
    pub java: Ref,
}

impl Call<'_> {
    /// Runs the engine. What it asks for finds this call.
    pub fn run<T>(&self, f: impl FnOnce() -> T) -> T {
        struct Back(*const Call<'static>);
        impl Drop for Back {
            fn drop(&mut self) {
                CURRENT.set(self.0);
            }
        }
        let _back = Back(CURRENT.replace(ptr::from_ref(self).cast()));
        f()
    }

    fn current<T>(f: impl FnOnce(&Call<'_>) -> T) -> Option<T> {
        // SAFETY: `run` sets the pointer for the time in which `self` is borrowed, and only on its own thread.
        unsafe { CURRENT.get().as_ref() }.map(f)
    }
}

/// Which digest, padding and curve a signature has.
fn scheme(s: SignatureScheme) -> Option<(Md, Padding)> {
    Some(match s {
        SignatureScheme::RSA_PKCS1_SHA1 => (Md::Sha1, Padding::Pkcs1),
        SignatureScheme::RSA_PKCS1_SHA256 => (Md::Sha256, Padding::Pkcs1),
        SignatureScheme::RSA_PKCS1_SHA384 => (Md::Sha384, Padding::Pkcs1),
        SignatureScheme::RSA_PKCS1_SHA512 => (Md::Sha512, Padding::Pkcs1),
        SignatureScheme::RSA_PSS_SHA256 => (Md::Sha256, Padding::Pss),
        SignatureScheme::RSA_PSS_SHA384 => (Md::Sha384, Padding::Pss),
        SignatureScheme::RSA_PSS_SHA512 => (Md::Sha512, Padding::Pss),
        // The padding means nothing for these.
        SignatureScheme::ECDSA_NISTP256_SHA256 => (Md::Sha256, Padding::None),
        SignatureScheme::ECDSA_NISTP384_SHA384 => (Md::Sha384, Padding::None),
        SignatureScheme::ECDSA_NISTP521_SHA512 => (Md::Sha512, Padding::None),
        _ => return None,
    })
}

/// The type of key that a scheme needs, by its number in OpenSSL.
pub(super) fn key_of(s: SignatureScheme) -> i32 {
    match (scheme(s), s) {
        (Some((_, Padding::None)), _) | (_, SignatureScheme::ECDSA_SHA1_Legacy) => 408,
        (Some(_), _) => 6,
        (_, SignatureScheme::ED25519) => 949,
        _ => 0,
    }
}

/// The schemes that a key can sign with, the best first.
fn schemes(key: &PKey) -> &'static [SignatureScheme] {
    match key {
        PKey::Rsa(_) => &[
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA512,
        ],
        PKey::Ec(k) => match k.curve {
            Curve::P224 => &[],
            Curve::P256 => &[SignatureScheme::ECDSA_NISTP256_SHA256],
            Curve::P384 => &[SignatureScheme::ECDSA_NISTP384_SHA384],
            Curve::P521 => &[SignatureScheme::ECDSA_NISTP521_SHA512],
        },
    }
}

fn how(key: &Arc<PKey>, s: SignatureScheme) -> Option<Use> {
    let (md, padding) = scheme(s)?;
    let mut how = Use::new(Arc::clone(key), md);
    how.padding = padding;
    how.salt = Salt::Digest;
    Some(how)
}

/// A key of the program in the form that the engine wants.
pub(super) struct Key(pub Arc<PKey>);

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key")
    }
}

impl SigningKey for Key {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        let scheme = *schemes(&self.0).iter().find(|s| offered.contains(s))?;
        Some(Box::new(KeyWithScheme { key: Arc::clone(&self.0), scheme }))
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        match *self.0 {
            PKey::Rsa(_) => SignatureAlgorithm::RSA,
            PKey::Ec(_) => SignatureAlgorithm::ECDSA,
        }
    }
}

struct KeyWithScheme {
    key: Arc<PKey>,
    scheme: SignatureScheme,
}

impl fmt::Debug for KeyWithScheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("KeyWithScheme").field(&self.scheme).finish()
    }
}

impl Signer for KeyWithScheme {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, Error> {
        let fail = || Error::General("the private key did not sign".into());
        let how = how(&self.key, self.scheme).ok_or_else(fail)?;
        let digest = how.md.hash(&[message]);
        // An exception of a key of another provider stays in the thread and goes to the caller of the handshake.
        Call::current(|c| how.sign(c.env, &digest).ok()).flatten().ok_or_else(fail)
    }

    fn scheme(&self) -> SignatureScheme {
        self.scheme
    }
}

/// Checks that the peer has the key of its certificate. If the certificate can be trusted is a question for Java code,
/// which gets it before anything of our side of the handshake goes out.
fn check(
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, Error> {
    let bad = |e| Error::InvalidCertificate(e);
    let cert = Cert::new(cert).ok_or(bad(CertificateError::BadEncoding))?;
    let key = PKey::from_spki(&cert.spki).map_err(|_| bad(CertificateError::BadEncoding))?;
    let is_ec = matches!(key, PKey::Ec(_));
    let how = how(&Arc::new(key), dss.scheme).filter(|h| is_ec == (h.padding == Padding::None));
    let good = how.is_some_and(|h| h.verify(&h.md.hash(&[message]), dss.signature()));
    if good { Ok(HandshakeSignatureValid::assertion()) } else { Err(bad(CertificateError::BadSignature)) }
}

const ACCEPTED: [SignatureScheme; 9] = [
    SignatureScheme::ECDSA_NISTP256_SHA256,
    SignatureScheme::RSA_PSS_SHA256,
    SignatureScheme::RSA_PKCS1_SHA256,
    SignatureScheme::ECDSA_NISTP384_SHA384,
    SignatureScheme::RSA_PSS_SHA384,
    SignatureScheme::RSA_PKCS1_SHA384,
    SignatureScheme::ECDSA_NISTP521_SHA512,
    SignatureScheme::RSA_PSS_SHA512,
    SignatureScheme::RSA_PKCS1_SHA512,
];

/// The server's certificate. One object serves a whole `SSLContext`: old sessions are only valid with the same one.
#[derive(Debug, Default)]
pub(super) struct ServerCheck;

impl ServerCertVerifier for ServerCheck {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        ocsp: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        Call::current(|c| lock(&c.ssl.facts).ocsp = ocsp.to_vec());
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        check(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        check(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        ACCEPTED.to_vec()
    }
}

/// The client's certificate, if the server asks for one.
#[derive(Debug)]
pub(super) struct ClientCheck {
    pub ask: bool,
    pub must: bool,
    pub authorities: Vec<DistinguishedName>,
}

impl ClientCertVerifier for ClientCheck {
    fn offer_client_auth(&self) -> bool {
        self.ask
    }

    fn client_auth_mandatory(&self) -> bool {
        self.must
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &self.authorities
    }

    fn verify_client_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        check(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        check(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        ACCEPTED.to_vec()
    }
}

/// Asks Java code for a certificate of the client when the server wants one.
#[derive(Debug, Default)]
pub(super) struct ClientCertificates;

impl ResolvesClientCert for ClientCertificates {
    fn resolve(&self, authorities: &[&[u8]], offered: &[SignatureScheme]) -> Option<Arc<CertifiedKey>> {
        Call::current(|c| {
            // An exception stays in the thread, and the handshake throws it.
            let asked = c.ssl.request_client_certificate(c, authorities, offered);
            asked.ok().and_then(|()| lock(&c.ssl.settings).certificates.last().cloned())
        })?
    }

    fn has_certs(&self) -> bool {
        true
    }
}

/// The certificates that Java code gave for a server, one for each type of key.
#[derive(Debug)]
pub(super) struct ServerCertificates(pub Vec<Arc<CertifiedKey>>);

impl ResolvesServerCert for ServerCertificates {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let fits = |c: &&Arc<CertifiedKey>| c.key.choose_scheme(hello.signature_schemes()).is_some();
        self.0.iter().find(fits).cloned()
    }
}

#[derive(Debug)]
pub(super) enum Ticket {
    V12(Tls12ClientSessionValue),
    V13(Tls13ClientSessionValue),
}

/// The sessions of one connection: the one that Java code wants to use again, and the new ones.
#[derive(Debug, Default)]
pub(super) struct Tickets {
    pub old: Mutex<Option<Ticket>>,
    pub new: Mutex<Vec<Ticket>>,
    group: Mutex<Option<NamedGroup>>,
}

impl ClientSessionStore for Tickets {
    fn set_kx_hint(&self, _: ServerName<'static>, group: NamedGroup) {
        *lock(&self.group) = Some(group);
    }

    fn kx_hint(&self, _: &ServerName<'_>) -> Option<NamedGroup> {
        *lock(&self.group)
    }

    fn set_tls12_session(&self, _: ServerName<'static>, value: Tls12ClientSessionValue) {
        lock(&self.new).push(Ticket::V12(value));
    }

    fn tls12_session(&self, _: &ServerName<'_>) -> Option<Tls12ClientSessionValue> {
        match &*lock(&self.old) {
            Some(Ticket::V12(v)) => Some(v.clone()),
            _ => None,
        }
    }

    fn remove_tls12_session(&self, _: &ServerName<'static>) {
        *lock(&self.old) = None;
    }

    fn insert_tls13_ticket(&self, _: ServerName<'static>, value: Tls13ClientSessionValue) {
        lock(&self.new).push(Ticket::V13(value));
    }

    fn take_tls13_ticket(&self, _: &ServerName<'static>) -> Option<Tls13ClientSessionValue> {
        let mut old = lock(&self.old);
        match old.take() {
            Some(Ticket::V13(v)) => Some(v),
            other => {
                *old = other;
                None
            }
        }
    }
}
