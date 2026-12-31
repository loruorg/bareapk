//! The start of a connection: the engines of a client and of a server.

use std::sync::Arc;

use rustls::client::{ClientConfig, ClientConnection, Resumption, Tls12Resumption};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::ServerName;
use rustls::server::{Accepted, Acceptor, ServerConfig, ServerConnection};
use rustls::{CipherSuite, DistinguishedName, SupportedCipherSuite, SupportedProtocolVersion, version};

use super::super::super::hash::lock;
use super::super::parties::{Call, ClientCheck, ServerCertificates};
use super::super::suites;
use super::{HANDSHAKE_ERROR, PROTOCOL_ERROR, Ssl, throw_tls};
use crate::{Env, Thrown};

/// The option of a side that has nothing to do with tickets. Java code sets it, as long as an app does not ask for them.
const NO_TICKET: i64 = 0x4000;

/// The implementations of the suites, in the same order.
fn implementations(ids: &[CipherSuite]) -> Vec<SupportedCipherSuite> {
    let all = rustls_rustcrypto::provider().cipher_suites;
    ids.iter().filter_map(|id| all.iter().find(|s| s.suite() == *id).copied()).collect()
}

impl Ssl {
    /// The parts of the configuration that client and server have in common.
    fn common(
        &self,
        env: &Env,
    ) -> Result<(Arc<CryptoProvider>, Vec<&'static SupportedProtocolVersion>), Thrown> {
        let s = lock(&self.settings);
        let (least, most) = s.versions.unwrap_or((0x303, 0x304));
        let known = [&version::TLS13, &version::TLS12];
        let versions: Vec<_> =
            known.into_iter().filter(|v| (least..=most).contains(&u16::from(v.version))).collect();
        if versions.is_empty() {
            return Err(env.throw(
                HANDSHAKE_ERROR,
                "No supported protocol is enabled. TLSv1.2 and TLSv1.3 are supported",
            ));
        }
        let suites = if s.suites.is_empty() {
            suites::SUITES.iter().map(|s| s.id).collect()
        } else {
            s.suites.clone()
        };
        let provider =
            CryptoProvider { cipher_suites: implementations(&suites), ..rustls_rustcrypto::provider() };
        Ok((Arc::new(provider), versions))
    }

    pub(super) fn client(&self, env: &Env) -> Result<ClientConnection, Thrown> {
        let fail = |e: rustls::Error| throw_tls(env, HANDSHAKE_ERROR, &e);
        let (provider, versions) = self.common(env)?;
        let s = lock(&self.settings);
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&versions)
            .map_err(fail)?
            .dangerous()
            .with_custom_certificate_verifier(self.context.server_check.clone())
            .with_client_cert_resolver(self.context.client_certificates.clone());
        config.alpn_protocols = s.protocols.clone();
        let has_tickets = s.options & NO_TICKET == 0;
        let old =
            if has_tickets { Tls12Resumption::SessionIdOrTickets } else { Tls12Resumption::SessionIdOnly };
        config.resumption = Resumption::store(self.tickets.clone()).tls12_resumption(old);
        if let Some(old) = &s.session {
            *lock(&self.tickets.old) = old.ticket();
        } else if s.no_new_sessions {
            return Err(env.throw(HANDSHAKE_ERROR, "A new session is not allowed"));
        }
        let name = s.host.as_ref().and_then(|h| ServerName::try_from(h.clone()).ok());
        config.enable_sni = name.is_some();
        // Without a name to send, the engine still wants one. It only uses it as a key.
        let name = name.unwrap_or(ServerName::IpAddress(std::net::Ipv4Addr::LOCALHOST.into()));
        drop(s);
        let mut c = ClientConnection::new(Arc::new(config), name).map_err(fail)?;
        c.set_buffer_limit(None);
        Ok(c)
    }

    /// The engine for a client that has sent its first message. None as long as a part of that is missing.
    pub(super) fn greet(
        &self,
        call: &Call<'_>,
        acceptor: &mut Acceptor,
    ) -> Result<Option<ServerConnection>, Thrown> {
        match self.accept(call.env, acceptor)? {
            Some(accepted) => self.server(call, accepted).map(Some),
            None => Ok(None),
        }
    }

    /// Reads the first message of a client.
    fn accept(&self, env: &Env, acceptor: &mut Acceptor) -> Result<Option<Accepted>, Thrown> {
        loop {
            let mut n = lock(&self.network);
            if n.input.is_empty() {
                return Ok(None);
            }
            let used = acceptor
                .read_tls(&mut &n.input[..])
                .map_err(|e| env.throw(PROTOCOL_ERROR, &e.to_string()))?;
            n.input.drain(..used);
            match acceptor.accept() {
                Ok(Some(a)) => return Ok(Some(a)),
                Ok(None) => {}
                Err((e, mut alert)) => {
                    // Writing to memory does not fail.
                    let _ = alert.write_all(&mut n.output);
                    drop(n);
                    return Err(throw_tls(env, HANDSHAKE_ERROR, &e));
                }
            }
        }
    }

    fn server(&self, call: &Call<'_>, accepted: Accepted) -> Result<ServerConnection, Thrown> {
        let env = call.env;
        let fail = |e: rustls::Error| throw_tls(env, HANDSHAKE_ERROR, &e);
        let hello = accepted.client_hello();
        {
            let mut f = lock(&self.facts);
            f.server_name = hello.server_name().map(str::to_owned);
            f.offered =
                hello.cipher_suites().iter().copied().filter(|s| suites::find(*s).is_some()).collect();
        }
        // Java code chooses the certificate now, because it knows what the client can do.
        env.call::<()>(call.java, "serverCertificateRequested", "()V", ())?;
        let offered: Vec<Vec<u8>> = hello.alpn().map_or(Vec::new(), |p| p.map(<[u8]>::to_vec).collect());
        let protocol = self.choose_protocol(call, &offered)?;
        let (provider, versions) = self.common(env)?;
        let s = lock(&self.settings);
        if s.certificates.is_empty() {
            return Err(
                env.throw(HANDSHAKE_ERROR, "error:100000ae:SSL routines:OPENSSL_internal:NO_CERTIFICATE_SET")
            );
        }
        let check = ClientCheck {
            ask: s.verify & 1 != 0,
            must: s.verify & 2 != 0,
            authorities: s.authorities.iter().map(|a| DistinguishedName::from(a.clone())).collect(),
        };
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&versions)
            .map_err(fail)?
            .with_client_cert_verifier(Arc::new(check))
            .with_cert_resolver(Arc::new(ServerCertificates(s.certificates.clone())));
        config.alpn_protocols = protocol.into_iter().collect();
        config.ignore_client_order = true;
        config.session_storage = self.context.server_sessions.clone();
        if s.options & NO_TICKET != 0 {
            config.send_tls13_tickets = 0;
        }
        drop(s);
        match call.run(|| accepted.into_connection(Arc::new(config))) {
            Ok(mut c) => {
                c.set_buffer_limit(None);
                Ok(c)
            }
            Err((e, mut alert)) => {
                // Writing to memory does not fail.
                let _ = alert.write_all(&mut lock(&self.network).output);
                env.checked(())?;
                Err(throw_tls(env, HANDSHAKE_ERROR, &e))
            }
        }
    }

    /// The protocol for the application that both sides have. A server without one goes on without it.
    fn choose_protocol(&self, call: &Call<'_>, offered: &[Vec<u8>]) -> Result<Option<Vec<u8>>, Thrown> {
        let (selects, ours) = {
            let s = lock(&self.settings);
            (s.selects_protocol, s.protocols.clone())
        };
        if offered.is_empty() {
            return Ok(None);
        }
        if !selects {
            return Ok(ours.into_iter().find(|p| offered.contains(p)));
        }
        let list: Vec<u8> = offered.iter().flat_map(|p| [&[p.len() as u8], &p[..]].concat()).collect();
        let list = super::super::array(call.env, &list)?;
        let at: i32 = call.env.call(call.java, "selectApplicationProtocol", "([B)I", (list,))?;
        // The answer is where the protocol starts in the list.
        let starts = offered.iter().scan(0, |at, p| {
            let start = *at;
            *at += p.len() as i32 + 1;
            Some((start, p))
        });
        Ok(starts.into_iter().find(|(s, _)| *s == at).map(|(_, p)| p.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_suite_has_an_implementation() {
        let ids: Vec<CipherSuite> = suites::SUITES.iter().map(|s| s.id).collect();
        assert_eq!(implementations(&ids).len(), suites::SUITES.len());
    }
}
