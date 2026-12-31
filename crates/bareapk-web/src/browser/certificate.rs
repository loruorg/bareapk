//! The certificates of servers. The browser tells one only after it has decided to trust it, so that of another server is read
//! here, for the decision of the embedder.

use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, Error, SignatureScheme};
use serde_json::json;

use super::Host;
use super::page::{Core, Place};
use crate::page::Event;
use crate::url::{host_and_port, is_loopback, origin, scheme};

impl Core {
    /// Tells what the server of a new document has shown.
    pub(super) fn tell_certificate(&self, place: &Place, url: &str) {
        if scheme(url).as_deref() != Some("https") {
            return self.emit(Event::Certificate(None));
        }
        let me = self.me.clone();
        // A document from memory has none.
        place.ask("Network.getCertificate", json!({ "origin": origin(url) }), move |outcome| {
            let first = outcome.ok().and_then(|o| BASE64_STANDARD.decode(o["tableNames"][0].as_str()?).ok());
            if let Some(me) = me.upgrade() {
                me.emit(Event::Certificate(first.filter(|der| !der.is_empty())));
            }
        });
    }
}

const PATIENCE: Duration = Duration::from_secs(4);

/// Asks the server of an address for its certificate, on the way that pages have. It waits, and sends nothing but the start of a
/// connection.
pub(super) fn read(owner: &Host, url: &str) -> Option<Vec<u8>> {
    let (host, port) = host_and_port(url)?;
    if owner.relay.device().is_some() && is_loopback(host) {
        return None;
    }
    owner.relay.with(host, port, |stream| shown_by(host, stream)).flatten()
}

fn shown_by(host: &str, mut stream: &TcpStream) -> Option<Vec<u8>> {
    let name = ServerName::try_from(host.trim_matches(['[', ']']).to_owned()).ok()?;
    let config = ClientConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
        .with_safe_default_protocol_versions()
        .ok()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Reader))
        .with_no_client_auth();
    let mut connection = ClientConnection::new(Arc::new(config), name).ok()?;
    stream.set_read_timeout(Some(PATIENCE)).ok()?;
    stream.set_write_timeout(Some(PATIENCE)).ok()?;
    while connection.peer_certificates().is_none() {
        connection.complete_io(&mut stream).ok()?;
    }
    connection.peer_certificates()?.first().map(|c| c.to_vec())
}

/// Lets every certificate pass, because it is only looked at.
#[derive(Debug)]
struct Reader;

impl ServerCertVerifier for Reader {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        use SignatureScheme as S;
        vec![
            S::ECDSA_NISTP256_SHA256,
            S::ECDSA_NISTP384_SHA384,
            S::ECDSA_NISTP521_SHA512,
            S::ED25519,
            S::RSA_PSS_SHA256,
            S::RSA_PSS_SHA384,
            S::RSA_PSS_SHA512,
            S::RSA_PKCS1_SHA256,
            S::RSA_PKCS1_SHA384,
            S::RSA_PKCS1_SHA512,
        ]
    }
}
