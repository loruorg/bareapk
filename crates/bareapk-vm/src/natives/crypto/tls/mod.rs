//! TLS for `SSLEngine`, and through it for `SSLSocket` and `HttpsURLConnection`.
//!
//! The library is rustls with pure Rust cryptography. It has TLS 1.2 and 1.3 and only suites with forward secrecy, so
//! older protocols and the suites with CBC, RC4 or static RSA are not offered.

mod connection;
mod descriptor;
mod parties;
mod suites;

use std::sync::{Arc, Mutex};

use rustls::pki_types::CertificateDer;
use rustls::sign::CertifiedKey;
use rustls::{CipherSuite, ProtocolVersion, SignatureScheme};

use self::connection::{Context, Facts, Settings, Ssl, call};
use self::parties::{Key, Ticket, key_of};
use super::bio::Bio;
use super::hash::lock;
use super::keys::PKeyPeer;
use super::{all, array, arrays, direct, native, optional, peer};
use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown};

type SslPeer = Peer<Ssl>;
type ContextPeer = Peer<Arc<Context>>;
type SessionPeer = Peer<Arc<Session>>;

/// A session that a client can use again.
struct Session {
    /// Java code keeps sessions by this name. TLS 1.3 has none, so it is a random one.
    id: [u8; 32],
    version: Option<ProtocolVersion>,
    suite: Option<CipherSuite>,
    /// When it was made, in seconds.
    time: i64,
    timeout: i64,
    ticket: Mutex<Option<Ticket>>,
}

impl Session {
    fn new(
        env: &Env,
        version: Option<ProtocolVersion>,
        suite: Option<CipherSuite>,
        timeout: i64,
        ticket: Option<Ticket>,
    ) -> Session {
        let mut id = [0; 32];
        env.vm().os().getrandom(&mut id);
        Session { id, version, suite, time: seconds(), timeout, ticket: Mutex::new(ticket) }
    }

    /// The ticket for a new connection. One of TLS 1.3 is good for one time.
    fn ticket(&self) -> Option<Ticket> {
        let mut t = lock(&self.ticket);
        match &*t {
            Some(Ticket::V12(v)) => Some(Ticket::V12(v.clone())),
            _ => t.take(),
        }
    }
}

fn seconds() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |d| d.as_secs() as i64)
}

fn version_name(v: Option<ProtocolVersion>) -> &'static str {
    match v {
        Some(ProtocolVersion::TLSv1_2) => "TLSv1.2",
        Some(ProtocolVersion::TLSv1_3) => "TLSv1.3",
        _ => "unknown",
    }
}

fn suite_name(s: Option<CipherSuite>) -> Option<&'static str> {
    s.and_then(suites::find).map(|s| s.name)
}

/// The number of a suite for Java code.
fn suite_handle(id: CipherSuite) -> Option<i64> {
    suites::SUITES.iter().position(|s| s.id == id).map(|i| i as i64 + 1)
}

/// Protocol names, each behind its length.
fn split(list: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = list;
    while let Some((n, more)) = rest.split_first() {
        let n = usize::from(*n).min(more.len());
        out.push(more[..n].to_vec());
        rest = &more[n..];
    }
    out
}

/// An array of byte arrays as Rust values. Null is empty.
fn read_arrays(env: &Env, list: Ref) -> Result<Vec<Vec<u8>>, Thrown> {
    match list.non_null() {
        Some(l) => env.elements::<Ref>(l)?.to_vec().into_iter().map(|r| all(env, r)).collect(),
        None => Ok(Vec::new()),
    }
}

/// A native that changes a choice.
fn choose<A: crate::registry::Arg>(f: impl Fn(&mut Settings, A)) -> impl Fn(&Env, SslPeer, Ref, A) {
    move |_, ssl, _, value| f(&mut lock(&ssl.settings), value)
}

/// A native that answers from what is known.
fn tell<T>(f: impl Fn(&Facts) -> T) -> impl Fn(&Env, SslPeer, Ref) -> T {
    move |_, ssl, _| f(&lock(&ssl.facts))
}

/// Changes the bits of a choice and gives the new value.
fn bits(
    place: fn(&mut Settings) -> &mut i64,
    change: fn(i64, i64) -> i64,
) -> impl Fn(&Env, SslPeer, Ref, i64) -> i64 {
    move |_, ssl, _, value| {
        let mut s = lock(&ssl.settings);
        let place = place(&mut s);
        *place = change(*place, value);
        *place
    }
}

fn unsupported(env: &Env, what: &str) -> Thrown {
    env.throw("java/lang/UnsupportedOperationException", &format!("{what} is not supported"))
}

pub(super) fn register(reg: &mut Registry) {
    let mut c = native(reg);
    c.method("get_cipher_names", "(Ljava/lang/String;)[Ljava/lang/String;", |env: &Env, _: Ref| {
        env.new_string_array(&suites::names())
    })
    .method("SSL_CIPHER_get_kx_name", "(J)Ljava/lang/String;", |env: &Env, suite: i64| {
        let found = usize::try_from(suite - 1).ok().and_then(|i| suites::SUITES.get(i));
        found.map(|s| s.exchange).ok_or_else(|| env.throw_argument("no such cipher suite"))
    })
    .method("SSL_get_signature_algorithm_key_type", "(I)I", |_: &Env, scheme: i32| {
        key_of(SignatureScheme::from(scheme as u16))
    })
    // Errors are exceptions here, so there is no queue of them to clear.
    .method("SSL_clear_error", "()V", |_: &Env| {})
    .method("SSL_CTX_new", "()J", |env: &Env| Peer::new(env, Arc::new(Context::default())))
    .method("SSL_CTX_free", sig!(SSL_CTX => "V"), |env: &Env, raw: i64, _: Ref| {
        env.free_peer(raw);
    })
    .method(
        "SSL_CTX_set_timeout",
        sig!(SSL_CTX "J" => "J"),
        |_: &Env, ctx: ContextPeer, _: Ref, seconds: i64| {
            std::mem::replace(&mut *lock(&ctx.timeout), seconds)
        },
    )
    // The engine keeps the sessions of each context apart by itself.
    .method(
        "SSL_CTX_set_session_id_context",
        sig!(SSL_CTX "[B" => "V"),
        |_: &Env, _: ContextPeer, _: Ref, _: Ref| {},
    )
    .method("SSL_new", sig!(SSL_CTX => "J"), |env: &Env, ctx: ContextPeer, _: Ref| {
        Peer::new(env, Ssl::new(env, Arc::clone(&ctx)))
    })
    .method("SSL_free", sig!(SSL => "V"), |env: &Env, raw: i64, _: Ref| {
        env.free_peer(raw);
    })
    .method("SSL_BIO_new", sig!(SSL => "J"), |env: &Env, ssl: SslPeer, _: Ref| {
        Peer::new(env, Bio::Network(ssl.network.clone()))
    });
    choices(reg);
    facts(reg);
    sessions(reg);
    engine(reg);
    descriptor::register(reg);
}

fn choices(reg: &mut Registry) {
    let mut c = native(reg);
    let nothing = sig!(SSL => "V");
    c.method("SSL_set_connect_state", nothing, |_: &Env, ssl: SslPeer, _: Ref| {
        lock(&ssl.settings).is_client = true
    })
    .method("SSL_set_accept_state", nothing, |_: &Env, ssl: SslPeer, _: Ref| {
        lock(&ssl.settings).is_client = false
    })
    // TLS 1.3 has no renegotiation, and the engine refuses the one of TLS 1.2.
    .method("SSL_accept_renegotiations", nothing, |_: &Env, _: SslPeer, _: Ref| {})
    // The engine always asks for the state of the certificate and shows what it gets.
    .method("SSL_enable_ocsp_stapling", nothing, |_: &Env, _: SslPeer, _: Ref| {})
    .method("SSL_enable_signed_cert_timestamps", nothing, |env: &Env, _: SslPeer, _: Ref| {
        env.vm().note_missing("TLS extension signed_certificate_timestamp");
    })
    .method("SSL_enable_tls_channel_id", nothing, |env: &Env, _: SslPeer, _: Ref| {
        Err::<(), _>(unsupported(env, "TLS channel ID"))
    })
    .method("SSL_set1_tls_channel_id", sig!(SSL KEY => "V"), |env: &Env, _: SslPeer, _: Ref, _: Ref| {
        Err::<(), _>(unsupported(env, "TLS channel ID"))
    })
    .method(
        "SSL_use_psk_identity_hint",
        sig!(SSL "Ljava/lang/String;" => "V"),
        |env: &Env, _: SslPeer, _: Ref, _: Ref| Err::<(), _>(unsupported(env, "TLS with a shared key")),
    );
    for name in ["set_SSL_psk_client_callback_enabled", "set_SSL_psk_server_callback_enabled"] {
        c.method(name, sig!(SSL "Z" => "V"), |env: &Env, _: SslPeer, _: Ref, on: bool| {
            if on { Err(unsupported(env, "TLS with a shared key")) } else { Ok(()) }
        });
    }
    c.method("SSL_set_verify", sig!(SSL "I" => "V"), choose(|s, mode: i32| s.verify = mode))
        .method(
            "SSL_set_session_creation_enabled",
            sig!(SSL "Z" => "V"),
            choose(|s, on: bool| s.no_new_sessions = !on),
        )
        .method(
            "setHasApplicationProtocolSelector",
            sig!(SSL "Z" => "V"),
            choose(|s, on: bool| s.selects_protocol = on),
        )
        .method(
            "SSL_set_tlsext_host_name",
            sig!(SSL "Ljava/lang/String;" => "V"),
            choose(|s, host: String| s.host = Some(host)),
        )
        .method(
            "SSL_set_protocol_versions",
            sig!(SSL "II" => "I"),
            |_: &Env, ssl: SslPeer, _: Ref, low: i32, high: i32| {
                lock(&ssl.settings).versions = Some((low as u16, high as u16));
                1
            },
        )
        .method(
            "SSL_set_cipher_lists",
            sig!(SSL "[Ljava/lang/String;" => "V"),
            |env: &Env, ssl: SslPeer, _: Ref, names: Ref| {
                let names = env.elements::<Ref>(names)?.to_vec();
                let names = names.into_iter().map(|n| env.string(n)).collect::<Result<Vec<_>, _>>()?;
                lock(&ssl.settings).suites = suites::chosen(&names);
                Ok::<_, Thrown>(())
            },
        )
        .method(
            "setApplicationProtocols",
            sig!(SSL "Z[B" => "V"),
            |env: &Env, ssl: SslPeer, _: Ref, _: bool, list: Ref| {
                lock(&ssl.settings).protocols = split(&optional(env, list)?.unwrap_or_default());
                Ok::<_, Thrown>(())
            },
        )
        .method(
            "SSL_set_client_CA_list",
            sig!(SSL "[[B" => "V"),
            |env: &Env, ssl: SslPeer, _: Ref, names: Ref| {
                lock(&ssl.settings).authorities = read_arrays(env, names)?;
                Ok::<_, Thrown>(())
            },
        )
        .method(
            "setLocalCertsAndPrivateKey",
            sig!(SSL "[[B" KEY => "V"),
            |env: &Env, ssl: SslPeer, _: Ref, chain: Ref, key: Ref| {
                let chain = read_arrays(env, chain)?;
                let key: PKeyPeer = peer(env, key)?;
                let chain = chain.into_iter().map(CertificateDer::from).collect();
                let mut certified = CertifiedKey::new(chain, Arc::new(Key(Arc::clone(&key))));
                let mut s = lock(&ssl.settings);
                certified.ocsp = (!s.ocsp.is_empty()).then(|| s.ocsp.clone());
                s.certificates.push(Arc::new(certified));
                Ok::<_, Thrown>(())
            },
        )
        .method(
            "SSL_set_ocsp_response",
            sig!(SSL "[B" => "V"),
            |env: &Env, ssl: SslPeer, _: Ref, data: Ref| {
                lock(&ssl.settings).ocsp = all(env, data)?;
                Ok::<_, Thrown>(())
            },
        )
        .method(
            "SSL_set_signed_cert_timestamp_list",
            sig!(SSL "[B" => "V"),
            |env: &Env, _: SslPeer, _: Ref, _: Ref| {
                env.vm().note_missing("TLS extension signed_certificate_timestamp");
            },
        )
        .method("SSL_set_timeout", sig!(SSL "J" => "J"), |_: &Env, ssl: SslPeer, _: Ref, ms: i64| {
            lock(&ssl.settings).timeout.replace(ms / 1000).unwrap_or(*lock(&ssl.context.timeout))
        })
        .method("SSL_set_mode", sig!(SSL "J" => "J"), bits(|s| &mut s.mode, |old, new| old | new))
        .method("SSL_clear_mode", sig!(SSL "J" => "J"), bits(|s| &mut s.mode, |old, new| old & !new))
        .method("SSL_set_options", sig!(SSL "J" => "J"), bits(|s| &mut s.options, |old, new| old | new))
        .method("SSL_clear_options", sig!(SSL "J" => "J"), bits(|s| &mut s.options, |old, new| old & !new))
        .method("SSL_get_mode", sig!(SSL => "J"), |_: &Env, ssl: SslPeer, _: Ref| lock(&ssl.settings).mode)
        .method("SSL_get_options", sig!(SSL => "J"), |_: &Env, ssl: SslPeer, _: Ref| {
            lock(&ssl.settings).options
        });
}

fn facts(reg: &mut Registry) {
    let text = sig!(SSL => "Ljava/lang/String;");
    native(reg)
        .method("SSL_get_version", text, tell(|f| version_name(f.version)))
        .method("SSL_get_current_cipher", text, tell(|f| suite_name(f.suite).map(str::to_owned)))
        .method("SSL_get_servername", text, tell(|f| f.server_name.clone()))
        .method("getApplicationProtocol", sig!(SSL => "[B"), |env: &Env, ssl: SslPeer, _: Ref| {
            let p = lock(&ssl.facts).protocol.clone();
            p.map_or(Ok(Ref::NULL), |p| array(env, &p))
        })
        .method("SSL_get0_peer_certificates", sig!(SSL => "[[B"), |env: &Env, ssl: SslPeer, _: Ref| {
            let chain = lock(&ssl.facts).peer.clone();
            if chain.is_empty() { Ok(Ref::NULL) } else { arrays(env, &chain) }
        })
        .method("SSL_get_ocsp_response", sig!(SSL => "[B"), |env: &Env, ssl: SslPeer, _: Ref| {
            let data = lock(&ssl.facts).ocsp.clone();
            if data.is_empty() { Ok(Ref::NULL) } else { array(env, &data) }
        })
        // These belong to extensions that the engine does not have, so the peer sent nothing.
        .method("SSL_get_signed_cert_timestamp_list", sig!(SSL => "[B"), |_: &Env, _: SslPeer, _: Ref| {
            Ref::NULL
        })
        .method("SSL_get_tls_channel_id", sig!(SSL => "[B"), |_: &Env, _: SslPeer, _: Ref| Ref::NULL)
        .method("SSL_get_tls_unique", sig!(SSL => "[B"), |_: &Env, _: SslPeer, _: Ref| Ref::NULL)
        .method("SSL_get_ciphers", sig!(SSL => "[J"), |env: &Env, ssl: SslPeer, _: Ref| {
            let enabled = lock(&ssl.settings).suites.clone();
            let offered = lock(&ssl.facts).offered.clone();
            let both = enabled.iter().filter(|s| offered.is_empty() || offered.contains(s));
            let mut handles: Vec<i64> = both.filter_map(|s| suite_handle(*s)).collect();
            // The name of a suite of TLS 1.3 does not tell the type of the key, and it takes each type.
            if offered.iter().any(|s| suites::find(*s).is_some_and(|s| s.exchange == "GENERIC")) {
                let one_of = |e: &str| {
                    suites::SUITES.iter().find(|s| s.exchange == e).and_then(|s| suite_handle(s.id))
                };
                handles.extend(["ECDHE_ECDSA", "ECDHE_RSA"].into_iter().filter_map(one_of));
            }
            env.new_array_from(&handles)
        })
        .method("SSL_session_reused", sig!(SSL => "Z"), tell(|f| f.resumed))
        .method("SSL_session_id", sig!(SSL => "[B"), |env: &Env, ssl: SslPeer, _: Ref| array(env, &ssl.id))
        // The engine counts in seconds and Java code in milliseconds.
        .method("SSL_get_time", sig!(SSL => "J"), |env: &Env, ssl: SslPeer, _: Ref| {
            ssl.time * 1000 + env.vm().os().clock_offset()
        })
        .method("SSL_get_timeout", sig!(SSL => "J"), |_: &Env, ssl: SslPeer, _: Ref| {
            let own = lock(&ssl.settings).timeout;
            own.unwrap_or(*lock(&ssl.context.timeout)) * 1000
        })
        .method(
            "SSL_get_shutdown",
            sig!(SSL => "I"),
            tell(|f| i32::from(f.sent_close) | i32::from(f.received_close) << 1),
        )
        .method(
            "SSL_get_error",
            sig!(SSL "I" => "I"),
            |_: &Env, ssl: SslPeer, _: Ref, result: i32| {
                if result > 0 { 0 } else { lock(&ssl.facts).last }
            },
        )
        .method("SSL_pending_readable_bytes", sig!(SSL => "I"), tell(|f| f.readable as i32))
        // A header of 5 bytes, 8 bytes of nonce, 16 of tag and one for the type, with room to spare.
        .method("SSL_max_seal_overhead", sig!(SSL => "I"), |_: &Env, _: SslPeer, _: Ref| 85)
        .method(
            "SSL_export_keying_material",
            sig!(SSL "[B[BI" => "[B"),
            |env: &Env, ssl: SslPeer, _: Ref, label: Ref, context: Ref, n: i32| {
                let (label, context) = (all(env, label)?, optional(env, context)?);
                array(env, &ssl.export(env, &label, context.as_deref(), n.max(0) as usize)?)
            },
        );
}

fn sessions(reg: &mut Registry) {
    let mut c = native(reg);
    c.method("SSL_set_session", sig!(SSL "J" => "V"), |env: &Env, ssl: SslPeer, _: Ref, session: i64| {
        let session = Peer::<Arc<Session>>::from_raw(env, session).map(|s| Arc::clone(&s));
        lock(&ssl.settings).session = session;
    })
    .method("SSL_get1_session", sig!(SSL => "J"), |env: &Env, ssl: SslPeer, _: Ref| {
        Peer::new(env, Arc::new(ssl.session(env, None)))
    })
    // Java code gets a session with one use of it, takes another one and never gives the first one back.
    .method("SSL_SESSION_up_ref", "(J)V", |_: &Env, _: SessionPeer| {})
    .method("SSL_SESSION_free", "(J)V", |env: &Env, raw: i64| {
        env.free_peer(raw);
    })
    .method("SSL_SESSION_session_id", "(J)[B", |env: &Env, s: SessionPeer| array(env, &s.id))
    .method("SSL_SESSION_get_time", "(J)J", |env: &Env, s: SessionPeer| {
        s.time * 1000 + env.vm().os().clock_offset()
    })
    .method("SSL_SESSION_get_timeout", "(J)J", |_: &Env, s: SessionPeer| s.timeout * 1000)
    .method("SSL_SESSION_get_version", "(J)Ljava/lang/String;", |_: &Env, s: SessionPeer| {
        version_name(s.version)
    })
    .method("SSL_SESSION_cipher", "(J)Ljava/lang/String;", |_: &Env, s: SessionPeer| {
        suite_name(s.suite).map(str::to_owned)
    })
    .method("SSL_SESSION_should_be_single_use", "(J)Z", |_: &Env, s: SessionPeer| {
        s.version == Some(ProtocolVersion::TLSv1_3)
    })
    // The engine cannot write a session to a file. Java code goes on without the copy after this exception.
    .method("i2d_SSL_SESSION", "(J)[B", |env: &Env, _: SessionPeer| {
        Err::<Ref, _>(env.throw_io("TLS sessions cannot be stored"))
    })
    .method("d2i_SSL_SESSION", "([B)J", |env: &Env, _: Ref| {
        Err::<i64, _>(env.throw_io("TLS sessions cannot be stored"))
    });
}

fn engine(reg: &mut Registry) {
    let mut c = native(reg);
    c.method(
        "ENGINE_SSL_do_handshake",
        sig!(SSL CALLBACKS => "I"),
        |env: &Env, ssl: SslPeer, _: Ref, java: Ref| ssl.handshake(&call(env, &ssl, java)?),
    )
    .method(
        "ENGINE_SSL_read_direct",
        sig!(SSL "JI" CALLBACKS => "I"),
        |env: &Env, ssl: SslPeer, _: Ref, at: i64, n: i32, java: Ref| {
            ssl.read(&call(env, &ssl, java)?, direct(at, n))
        },
    )
    .method(
        "ENGINE_SSL_write_direct",
        sig!(SSL "JI" CALLBACKS => "I"),
        |env: &Env, ssl: SslPeer, _: Ref, at: i64, n: i32, java: Ref| {
            ssl.write(&call(env, &ssl, java)?, direct(at, n))
        },
    )
    .method(
        "ENGINE_SSL_force_read",
        sig!(SSL CALLBACKS => "V"),
        |env: &Env, ssl: SslPeer, _: Ref, java: Ref| {
            // An empty read takes in messages of the protocol and leaves the data.
            ssl.read(&call(env, &ssl, java)?, &mut []).map(|_| ())
        },
    )
    .method("ENGINE_SSL_shutdown", sig!(SSL CALLBACKS => "V"), |env: &Env, ssl: SslPeer, _: Ref, _: Ref| {
        ssl.close(env)
    })
    .method(
        "ENGINE_SSL_write_BIO_direct",
        sig!(SSL "JJI" CALLBACKS => "I"),
        |_: &Env, ssl: SslPeer, _: Ref, _: i64, at: i64, n: i32, _: Ref| {
            lock(&ssl.network).input.extend_from_slice(direct(at, n));
            n
        },
    )
    .method(
        "ENGINE_SSL_read_BIO_direct",
        sig!(SSL "JJI" CALLBACKS => "I"),
        |_: &Env, ssl: SslPeer, _: Ref, _: i64, at: i64, n: i32, _: Ref| {
            let mut net = lock(&ssl.network);
            let n = net.output.len().min(n.max(0) as usize);
            direct(at, n as i32).copy_from_slice(&net.output[..n]);
            net.output.drain(..n);
            n as i32
        },
    )
    .method("SSL_pending_written_bytes_in_BIO", "(J)I", |env: &Env, bio: Peer<Bio>| match &*bio {
        Bio::Network(n) => Ok(lock(n).output.len() as i32),
        _ => Err(env.throw_state("the stream is not a network")),
    });
}
