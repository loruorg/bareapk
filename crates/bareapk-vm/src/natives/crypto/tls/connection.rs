//! One TLS connection: the engine, its bytes, and the callbacks to Java.

use std::io::{ErrorKind, Read, Write};
use std::sync::{Arc, Mutex};

use rustls::client::{ClientConfig, ClientConnection, Resumption, Tls12Resumption};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::ServerName;
use rustls::server::{Accepted, Acceptor, ServerConfig, ServerSessionMemoryCache, StoresServerSessions};
use rustls::sign::CertifiedKey;
use rustls::{
    CipherSuite, Connection, DistinguishedName, HandshakeKind, ProtocolVersion, SignatureScheme,
    SupportedProtocolVersion, version,
};

use super::super::arrays;
use super::super::bio::Network;
use super::super::hash::lock;
use super::parties::{
    Call, ClientCertificates, ClientCheck, ServerCertificates, ServerCheck, Ticket, Tickets, key_of,
};
use super::{Session, suites};
use crate::object::Ref;
use crate::{Env, Peer, Thrown};

pub(super) const HANDSHAKE_ERROR: &str = "javax/net/ssl/SSLHandshakeException";
const PROTOCOL_ERROR: &str = "javax/net/ssl/SSLProtocolException";

/// Results of the engine by their number in OpenSSL.
pub(super) const WANT_READ: i32 = 2;
const CLOSED: i32 = 6;

pub(super) const CLOSED_BY_PEER: &str = "Connection closed by peer";

/// The option of a side that has nothing to do with tickets. Java code sets it, as long as an app does not ask for them.
const NO_TICKET: i64 = 0x4000;

const HANDSHAKE_START: i32 = 16;
const HANDSHAKE_DONE: i32 = 32;

/// What all connections of an `SSLContext` share.
pub(super) struct Context {
    server_check: Arc<ServerCheck>,
    client_certificates: Arc<ClientCertificates>,
    server_sessions: Arc<dyn StoresServerSessions>,
    pub timeout: Mutex<i64>,
}

impl Default for Context {
    fn default() -> Self {
        Context {
            server_check: Arc::default(),
            client_certificates: Arc::default(),
            server_sessions: ServerSessionMemoryCache::new(256),
            timeout: Mutex::new(8 * 3600),
        }
    }
}

/// What Java code chose before the handshake.
#[derive(Default)]
pub(super) struct Settings {
    pub is_client: bool,
    /// The name of the server to send, or none.
    pub host: Option<String>,
    pub versions: Option<(u16, u16)>,
    pub suites: Vec<CipherSuite>,
    pub protocols: Vec<Vec<u8>>,
    pub selects_protocol: bool,
    /// The bits of `SSL_set_verify`.
    pub verify: i32,
    pub authorities: Vec<Vec<u8>>,
    pub certificates: Vec<Arc<CertifiedKey>>,
    pub session: Option<Arc<Session>>,
    pub no_new_sessions: bool,
    pub mode: i64,
    pub options: i64,
    pub timeout: Option<i64>,
    pub ocsp: Vec<u8>,
}

/// What is known about the connection.
#[derive(Default)]
pub(super) struct Facts {
    pub version: Option<ProtocolVersion>,
    pub suite: Option<CipherSuite>,
    pub protocol: Option<Vec<u8>>,
    pub server_name: Option<String>,
    /// The suites that a client offered.
    pub offered: Vec<CipherSuite>,
    pub peer: Vec<Vec<u8>>,
    pub ocsp: Vec<u8>,
    pub resumed: bool,
    /// Decrypted bytes that Java code has not read.
    pub readable: usize,
    pub sent_close: bool,
    pub received_close: bool,
    /// The result of the last call, for `SSL_get_error`.
    pub last: i32,
}

enum Engine {
    New,
    /// A server that waits for the first message.
    Accepting(Box<Acceptor>),
    Running(Box<Connection>),
    Failed,
    /// Another call has the engine. A callback cannot use its own connection.
    Taken,
}

pub(super) struct Ssl {
    pub context: Arc<Context>,
    pub settings: Mutex<Settings>,
    pub facts: Mutex<Facts>,
    pub network: Arc<Mutex<Network>>,
    engine: Mutex<Engine>,
    tickets: Arc<Tickets>,
    /// If Java code accepted the certificates of the peer.
    trusted: Mutex<bool>,
    finished: Mutex<bool>,
    pub id: [u8; 32],
    /// When it was made, in seconds.
    pub time: i64,
    /// The socket of the last call, if Java code gives one.
    pub descriptor: std::sync::atomic::AtomicI32,
}

/// The engine while a call works with it. It goes back at the end.
struct Taken<'a> {
    ssl: &'a Ssl,
    engine: Engine,
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        *lock(&self.ssl.engine) = std::mem::replace(&mut self.engine, Engine::Failed);
    }
}

impl Ssl {
    pub fn new(env: &Env, context: Arc<Context>) -> Ssl {
        let mut id = [0; 32];
        env.vm().os().getrandom(&mut id);
        Ssl {
            context,
            settings: Mutex::default(),
            facts: Mutex::default(),
            network: Arc::default(),
            engine: Mutex::new(Engine::New),
            tickets: Arc::default(),
            trusted: Mutex::default(),
            finished: Mutex::default(),
            id,
            time: super::seconds(),
            descriptor: (-1).into(),
        }
    }

    fn take(&self, env: &Env) -> Result<Taken<'_>, Thrown> {
        match std::mem::replace(&mut *lock(&self.engine), Engine::Taken) {
            Engine::Taken => Err(env.throw_state("the connection is in use")),
            engine => Ok(Taken { ssl: self, engine }),
        }
    }

    /// Moves the handshake on. Gives 0 when it is done, or what it waits for.
    pub fn handshake(&self, call: &Call<'_>) -> Result<i32, Thrown> {
        let mut taken = self.take(call.env)?;
        let done = self.advance(call, &mut taken.engine);
        if done.is_err() {
            taken.engine = Engine::Failed;
        }
        drop(taken);
        let result = done?;
        lock(&self.facts).last = result;
        Ok(result)
    }

    fn advance(&self, call: &Call<'_>, engine: &mut Engine) -> Result<i32, Thrown> {
        let env = call.env;
        if matches!(engine, Engine::New) {
            state_change(call, HANDSHAKE_START, 1)?;
            let is_client = lock(&self.settings).is_client;
            *engine = if is_client {
                Engine::Running(Box::new(Connection::Client(self.client(env)?)))
            } else {
                Engine::Accepting(Box::default())
            };
        }
        if let Engine::Accepting(acceptor) = engine {
            let Some(accepted) = self.accept(env, acceptor)? else { return Ok(WANT_READ) };
            *engine = Engine::Running(Box::new(Connection::Server(self.server(call, accepted)?)));
        }
        let Engine::Running(c) = engine else {
            return Err(env.throw(HANDSHAKE_ERROR, "the connection has failed"));
        };
        self.pump(call, c)?;
        if c.is_handshaking() {
            // The other side sends nothing more, although its socket can stay open.
            if lock(&self.facts).received_close {
                return Err(env.throw(HANDSHAKE_ERROR, CLOSED_BY_PEER));
            }
            return Ok(WANT_READ);
        }
        if !std::mem::replace(&mut *lock(&self.finished), true) {
            state_change(call, HANDSHAKE_DONE, 1)?;
        }
        Ok(0)
    }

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
        let provider = CryptoProvider {
            cipher_suites: suites::implementations(&suites),
            ..rustls_rustcrypto::provider()
        };
        Ok((Arc::new(provider), versions))
    }

    fn client(&self, env: &Env) -> Result<ClientConnection, Thrown> {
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

    fn server(&self, call: &Call<'_>, accepted: Accepted) -> Result<rustls::ServerConnection, Thrown> {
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

    /// Gives the engine what came from the network, and takes what it wants to send.
    fn pump(&self, call: &Call<'_>, c: &mut Connection) -> Result<(), Thrown> {
        let env = call.env;
        loop {
            self.flush(c);
            let mut n = lock(&self.network);
            if n.input.is_empty() || !c.wants_read() {
                return Ok(());
            }
            // The engine leaves out an end that comes in clear text, because anybody can send it. Then nothing more comes, and
            // the handshake must not wait for it.
            let ends = c.is_handshaking() && matches!(n.input[..], [.., 21, 3, _, 0, 2, 1, 0]);
            let used =
                c.read_tls(&mut &n.input[..]).map_err(|e| env.throw(PROTOCOL_ERROR, &e.to_string()))?;
            n.input.drain(..used);
            drop(n);
            lock(&self.facts).received_close |= ends;
            let result = call.run(|| c.process_new_packets());
            self.learn(c);
            // An exception of a callback says more than the error of the engine that it caused.
            env.checked(())?;
            if let Err(e) = result {
                self.release_tickets(c);
                self.flush(c);
                let class = if c.is_handshaking() { HANDSHAKE_ERROR } else { PROTOCOL_ERROR };
                return Err(throw_tls(env, class, &e));
            }
            self.ask_for_trust(call, c)?;
            self.hand_out_sessions(call)?;
            if used == 0 {
                return Ok(());
            }
        }
    }

    /// Takes what the engine wants to send. A server of TLS 1.3 has tickets for later sessions after the handshake. On a phone
    /// they wait until the server writes something, because a client that only sends would never read them.
    fn flush(&self, c: &mut Connection) {
        let tickets = matches!(c, Connection::Server(_))
            && !c.is_handshaking()
            && c.protocol_version() == Some(ProtocolVersion::TLSv1_3);
        let mut n = lock(&self.network);
        let n = &mut *n;
        let to = if tickets && !n.has_written { &mut n.tickets } else { &mut n.output };
        while c.wants_write() {
            // Writing to memory does not fail.
            if !matches!(c.write_tls(to), Ok(1..)) {
                break;
            }
        }
    }

    /// Lets everything go out from now on, the tickets first.
    fn release_tickets(&self, c: &mut Connection) {
        self.flush(c);
        let mut n = lock(&self.network);
        let tickets = std::mem::take(&mut n.tickets);
        n.output.extend(tickets);
        n.has_written = !c.is_handshaking();
    }

    /// Takes over what the engine knows.
    fn learn(&self, c: &mut Connection) {
        let mut f = lock(&self.facts);
        f.version = c.protocol_version();
        f.suite = c.negotiated_cipher_suite().map(|s| s.suite());
        f.protocol = c.alpn_protocol().map(<[u8]>::to_vec);
        f.resumed = c.handshake_kind() == Some(HandshakeKind::Resumed);
        if f.peer.is_empty()
            && let Some(peer) = c.peer_certificates()
        {
            f.peer = peer.iter().map(|p| p.to_vec()).collect();
        }
        // Without new input this only tells the state.
        if let Ok(state) = c.process_new_packets() {
            f.readable = state.plaintext_bytes_to_read();
            f.received_close |= state.peer_has_closed();
        }
    }

    /// Shows a new chain of certificates to Java code, which throws if it does not trust it. Our answer to the peer is
    /// still in the engine at this time.
    fn ask_for_trust(&self, call: &Call<'_>, c: &Connection) -> Result<(), Thrown> {
        if c.peer_certificates().is_none() || std::mem::replace(&mut *lock(&self.trusted), true) {
            return Ok(());
        }
        let (chain, suite, resumed) = {
            let f = lock(&self.facts);
            (f.peer.clone(), f.suite, f.resumed)
        };
        // The certificates of an old session were accepted when it was new.
        if resumed {
            return Ok(());
        }
        let env = call.env;
        let how = suite.and_then(suites::find).map_or("UNKNOWN", |s| s.exchange);
        let args = (arrays(env, &chain)?, env.new_string(how)?);
        env.call::<()>(call.java, "verifyCertificateChain", "([[BLjava/lang/String;)V", args)
    }

    fn hand_out_sessions(&self, call: &Call<'_>) -> Result<(), Thrown> {
        let new = std::mem::take(&mut *lock(&self.tickets.new));
        if lock(&self.settings).no_new_sessions {
            return Ok(());
        }
        for ticket in new {
            let session = Peer::new(call.env, Arc::new(self.session(call.env, Some(ticket))));
            call.env.call::<()>(call.java, "onNewSessionEstablished", "(J)V", (session.raw(),))?;
        }
        Ok(())
    }

    /// The session of this connection as an object for Java code.
    pub fn session(&self, env: &Env, ticket: Option<Ticket>) -> Session {
        let f = lock(&self.facts);
        let timeout = lock(&self.settings).timeout.unwrap_or(*lock(&self.context.timeout));
        Session::new(env, f.version, f.suite, timeout, ticket)
    }

    /// Reads decrypted bytes. Gives their number, or what the engine waits for as a negative number.
    pub fn read(&self, call: &Call<'_>, out: &mut [u8]) -> Result<i32, Thrown> {
        let waits = self.handshake(call)?;
        if waits != 0 {
            return Ok(-waits);
        }
        let mut taken = self.take(call.env)?;
        let Engine::Running(c) = &mut taken.engine else {
            return Err(call.env.throw(PROTOCOL_ERROR, "the connection has failed"));
        };
        let result = loop {
            match c.reader().read(out) {
                Ok(0) if !out.is_empty() => break -CLOSED,
                Ok(n) => break n as i32,
                Err(e) if e.kind() != ErrorKind::WouldBlock => {
                    return Err(call.env.throw(PROTOCOL_ERROR, &e.to_string()));
                }
                Err(_) if lock(&self.network).input.is_empty() => break -WANT_READ,
                Err(_) => {}
            }
            let before = lock(&self.network).input.len();
            self.pump(call, c)?;
            if lock(&self.network).input.len() == before {
                break -WANT_READ;
            }
        };
        self.learn(c);
        lock(&self.facts).last = (-result).max(0);
        Ok(result)
    }

    /// Encrypts bytes. Gives their number, or -1 if the engine is not ready.
    pub fn write(&self, call: &Call<'_>, data: &[u8]) -> Result<i32, Thrown> {
        if self.handshake(call)? != 0 {
            return Ok(-1);
        }
        let mut taken = self.take(call.env)?;
        let Engine::Running(c) = &mut taken.engine else {
            return Err(call.env.throw(PROTOCOL_ERROR, "the connection has failed"));
        };
        if lock(&self.facts).sent_close {
            lock(&self.facts).last = CLOSED;
            return Ok(-1);
        }
        if !data.is_empty() {
            self.release_tickets(c);
        }
        let n = c.writer().write(data).map_err(|e| call.env.throw(PROTOCOL_ERROR, &e.to_string()))?;
        self.flush(c);
        Ok(n as i32)
    }

    /// Tells the peer that nothing more comes.
    pub fn close(&self, env: &Env) -> Result<(), Thrown> {
        let mut taken = self.take(env)?;
        if let Engine::Running(c) = &mut taken.engine
            && !std::mem::replace(&mut lock(&self.facts).sent_close, true)
        {
            self.release_tickets(c);
            c.send_close_notify();
            self.flush(c);
        }
        Ok(())
    }

    /// Key material that only the two sides of the connection can compute.
    pub fn export(
        &self,
        env: &Env,
        label: &[u8],
        context: Option<&[u8]>,
        n: usize,
    ) -> Result<Vec<u8>, Thrown> {
        let taken = self.take(env)?;
        let made = match &taken.engine {
            Engine::Running(c) => c.export_keying_material(vec![0; n], label, context),
            _ => Err(rustls::Error::HandshakeNotComplete),
        };
        made.map_err(|e| throw_tls(env, "javax/net/ssl/SSLException", &e))
    }

    /// Lets Java code choose a certificate for the client, which it puts in the settings.
    pub fn request_client_certificate(
        &self,
        call: &Call<'_>,
        authorities: &[&[u8]],
        offered: &[SignatureScheme],
    ) -> Result<(), Thrown> {
        let env = call.env;
        let mut kinds: Vec<i8> = Vec::new();
        for (key, kind) in [(6, 1), (408, 64)] {
            if offered.iter().any(|s| key_of(*s) == key) {
                kinds.push(kind);
            }
        }
        let schemes: Vec<i32> = offered.iter().map(|s| i32::from(u16::from(*s))).collect();
        let args = (env.new_array_from(&kinds)?, env.new_array_from(&schemes)?, arrays(env, authorities)?);
        env.call::<()>(call.java, "clientCertificateRequested", "([B[I[[B)V", args)
    }
}

fn state_change(call: &Call<'_>, what: i32, value: i32) -> Result<(), Thrown> {
    call.env.call::<()>(call.java, "onSSLStateChange", "(II)V", (what, value))
}

pub(super) fn throw_tls(env: &Env, class: &str, e: &rustls::Error) -> Thrown {
    env.throw(class, &format!("Failure in SSL library, usually a protocol error: {e}"))
}

/// A callback of a native call. Java gives it with each call.
pub(super) fn call<'a>(env: &'a Env, ssl: &'a Ssl, java: Ref) -> Result<Call<'a>, Thrown> {
    if java.is_null() {
        Err(env.throw_null("sslHandshakeCallbacks == null"))
    } else {
        Ok(Call { env, ssl, java })
    }
}
