//! The certificate of a server that the browser does not trust. The browser itself tells it only after the decision, for
//! which the embedder wants to see it.

use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, Error, SignatureScheme};

const PATIENCE: Duration = Duration::from_secs(4);

/// Asks the server of an address for its certificate. It waits, and sends nothing but the start of a connection.
pub(super) fn read(url: &str) -> Option<Vec<u8>> {
    let (host, port) = host_and_port(url)?;
    let name = ServerName::try_from(host.trim_matches(['[', ']']).to_owned()).ok()?;
    let config = ClientConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
        .with_safe_default_protocol_versions()
        .ok()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Reader))
        .with_no_client_auth();
    let mut connection = ClientConnection::new(Arc::new(config), name).ok()?;
    // A name can have addresses that do not answer.
    let mut addresses = (host.trim_matches(['[', ']']), port).to_socket_addrs().ok()?;
    let mut stream = addresses.find_map(|a| TcpStream::connect_timeout(&a, PATIENCE).ok())?;
    stream.set_read_timeout(Some(PATIENCE)).ok()?;
    stream.set_write_timeout(Some(PATIENCE)).ok()?;
    while connection.peer_certificates().is_none() {
        connection.complete_io(&mut stream).ok()?;
    }
    connection.peer_certificates()?.first().map(|c| c.to_vec())
}

fn host_and_port(url: &str) -> Option<(&str, u16)> {
    let rest = url.strip_prefix("https://").or(url.strip_prefix("wss://"))?;
    let rest = rest.split(['/', '?', '#']).next()?;
    let rest = rest.rsplit('@').next()?;
    match rest.rsplit_once(':') {
        Some((host, port)) if !port.ends_with(']') => Some((host, port.parse().ok()?)),
        _ => Some((rest, 443)),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_have_a_host() {
        assert_eq!(host_and_port("https://own.test/a:b"), Some(("own.test", 443)));
        assert_eq!(host_and_port("https://me:word@own.test:8443?x"), Some(("own.test", 8443)));
        assert_eq!(host_and_port("https://[::1]:99/"), Some(("[::1]", 99)));
        assert_eq!(host_and_port("https://[::1]"), Some(("[::1]", 443)));
        assert_eq!(host_and_port("http://own.test/"), None);
    }
}
