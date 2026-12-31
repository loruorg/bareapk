//! Java streams as OpenSSL sees them, and the text form of keys and certificates.

use std::sync::{Arc, Mutex};

use super::keys::{PARSING, PKey, PKeyPeer};
use super::{named, native, range};
use crate::object::Ref;
use crate::{Env, Global, Peer, Registry, Thrown};

pub(super) enum Bio {
    /// An `OpenSSLBIOInputStream`.
    Input(Global),
    /// An `OutputStream`.
    Output(Global),
    /// The side of a TLS connection that faces the network.
    Network(Arc<Mutex<Network>>),
}

/// Encrypted bytes on their way to and from a TLS connection.
#[derive(Default)]
pub(super) struct Network {
    pub input: Vec<u8>,
    pub output: Vec<u8>,
    /// Session tickets of a server that has not written yet. They go out in front of its first data.
    pub tickets: Vec<u8>,
    pub has_written: bool,
}

const STREAM: &str = "com/android/org/conscrypt/OpenSSLBIOInputStream";
/// No certificate or list of revoked certificates is as large as this.
const LARGEST: usize = 64 << 20;

impl Bio {
    fn call(&self, env: &Env, method: &str, array: Ref) -> Result<i32, Thrown> {
        match self {
            Bio::Input(s) => {
                let class = env.find_class(STREAM)?;
                let method = env.method(class, method, "([B)I")?;
                env.invoke(method, s.get(env), (array,))
            }
            _ => Err(env.throw_state("the stream is not for input")),
        }
    }

    /// Reads up to `n` bytes. Less means the end.
    fn read(&self, env: &Env, n: usize) -> Result<Vec<u8>, Thrown> {
        let mut out = Vec::new();
        while out.len() < n {
            let want = (n - out.len()).min(1 << 16);
            let part = env.new_array::<i8>(want)?;
            let got = self.call(env, "read", part)?;
            if got <= 0 {
                break;
            }
            out.extend(range(env, part, 0, got.min(want as i32))?);
        }
        Ok(out)
    }

    pub fn read_all(&self, env: &Env) -> Result<Vec<u8>, Thrown> {
        self.read(env, LARGEST)
    }

    /// Reads one element in DER and nothing behind it, because the next one can follow.
    pub fn read_element(&self, env: &Env) -> Result<Vec<u8>, Thrown> {
        let bad =
            || env.throw(PARSING, "error:0c000000:ASN.1 encoding routines:OPENSSL_internal:DECODE_ERROR");
        let mut data = self.read(env, 2)?;
        let len = match data[..] {
            [_, n @ ..=0x7f] => usize::from(n),
            [_, n @ 0x81..=0x84] => {
                let more = self.read(env, usize::from(n & 0x7f))?;
                if more.len() < usize::from(n & 0x7f) {
                    return Err(bad());
                }
                let len = more.iter().fold(0usize, |l, b| l << 8 | usize::from(*b));
                data.extend(more);
                len
            }
            _ => return Err(bad()),
        };
        if len > LARGEST {
            return Err(bad());
        }
        let rest = self.read(env, len)?;
        if rest.len() < len {
            return Err(bad());
        }
        data.extend(rest);
        Ok(data)
    }

    /// Reads lines until the end of a block with one of the labels.
    pub fn read_pem(&self, env: &Env, labels: &[&str]) -> Result<(String, Vec<u8>), Thrown> {
        let fail =
            |why: &str| env.throw(PARSING, &format!("error:09000000:PEM routines:OPENSSL_internal:{why}"));
        let line = env.new_array::<i8>(1024)?;
        let mut label: Option<String> = None;
        let mut text = Vec::new();
        loop {
            let n = self.call(env, "gets", line)?;
            if n <= 0 {
                return Err(fail(if label.is_none() { "NO_START_LINE" } else { "BAD_END_LINE" }));
            }
            let bytes = range(env, line, 0, n)?;
            let row = String::from_utf8_lossy(&bytes);
            let row = row.trim_end();
            match &label {
                None => {
                    let name = row.strip_prefix("-----BEGIN ").and_then(|r| r.strip_suffix("-----"));
                    label = name.map(str::to_owned);
                }
                Some(l) if row.starts_with("-----END ") => {
                    if labels.contains(&l.as_str()) {
                        let data = decode(&text).ok_or_else(|| fail("BAD_BASE64_DECODE"))?;
                        return Ok((l.clone(), data));
                    }
                    label = None;
                    text.clear();
                }
                // Lines with a colon are headers, for example of an encrypted key.
                Some(_) if row.contains(':') => return Err(fail("BAD_PASSWORD_READ")),
                Some(_) => text.extend_from_slice(row.as_bytes()),
            }
        }
    }

    pub fn write(&self, env: &Env, data: &[u8]) -> Result<(), Thrown> {
        match self {
            Bio::Output(s) => {
                let class = env.find_class("java/io/OutputStream")?;
                let method = env.method(class, "write", "([B)V")?;
                env.invoke(method, s.get(env), (super::array(env, data)?,))
            }
            _ => Err(env.throw_state("the stream is not for output")),
        }
    }
}

/// Base64 without line ends.
fn decode(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let end = text.iter().position(|b| *b == b'=').unwrap_or(text.len());
    if !text.len().is_multiple_of(4) || text.len() - end > 2 || text[end..].iter().any(|b| *b != b'=') {
        return None;
    }
    let (mut value, mut bits) = (0u32, 0);
    for b in &text[..end] {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        value = value << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((value >> bits) as u8);
        }
    }
    Some(out)
}

fn read_key(env: &Env, bio: Peer<Bio>, labels: &[&str]) -> Result<PKeyPeer, Thrown> {
    let (label, data) = bio.read_pem(env, labels)?;
    let made = PKey::from_pem(&label, &data);
    made.map(|k| k.into_peer(env)).map_err(|e| env.throw(PARSING, &format!("cannot read a {label}: {e}")))
}

pub(super) fn register(reg: &mut Registry) {
    native(reg)
        .method(
            "create_BIO_InputStream",
            "(Lcom/android/org/conscrypt/OpenSSLBIOInputStream;Z)J",
            |env: &Env, stream: Ref, _finite: bool| Peer::new(env, Bio::Input(env.global(stream))),
        )
        .method("create_BIO_OutputStream", "(Ljava/io/OutputStream;)J", |env: &Env, stream: Ref| {
            Peer::new(env, Bio::Output(env.global(stream)))
        })
        .method("BIO_free_all", "(J)V", |env: &Env, raw: i64| {
            if raw == 0 {
                return Err(env.throw_null("bio == null"));
            }
            env.free_peer(raw);
            Ok(())
        })
        .method("BIO_read", "(J[B)I", |env: &Env, bio: i64, out: Ref| {
            let n = env.elements::<i8>(out)?.len();
            let data = named::<Bio>(env, bio)?.read(env, n)?;
            if data.is_empty() && n > 0 {
                return Err(env.throw_io("BIO_read"));
            }
            super::store(env, out, 0, &data)
        })
        .method("BIO_write", "(J[BII)V", |env: &Env, bio: i64, b: Ref, at: i32, n: i32| {
            named::<Bio>(env, bio)?.write(env, &range(env, b, at, n)?)
        })
        .method("PEM_read_bio_PUBKEY", "(J)J", |env: &Env, bio: Peer<Bio>| {
            read_key(env, bio, &["PUBLIC KEY"])
        })
        .method("PEM_read_bio_PrivateKey", "(J)J", |env: &Env, bio: Peer<Bio>| {
            read_key(env, bio, &["PRIVATE KEY", "RSA PRIVATE KEY", "EC PRIVATE KEY"])
        });
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn base64() {
        assert_eq!(decode(b"aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode(b"aGVsbA==").unwrap(), b"hell");
        assert_eq!(decode(b"").unwrap(), b"");
        for bad in ["a", "aGVsbG8", "a=Vs", "aGVs=G8=", "aG*s", "===="] {
            assert_eq!(decode(bad.as_bytes()), None, "{bad}");
        }
    }
}
