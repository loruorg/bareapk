//! TLS straight on a socket descriptor, for the older kind of `SSLSocket`.

use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use bareapk_os::abi::{POLLIN, POLLOUT};
use bareapk_os::{Errno, Fd, PollFd};

use super::super::hash::lock;
use super::super::{native, range, store};
use super::SslPeer;
use super::connection::{CLOSED_BY_PEER, HANDSHAKE_ERROR, Ssl, WANT_READ, call};
use super::parties::Call;
use crate::object::Ref;
use crate::{Env, Registry, Thrown};

const TIMEOUT: &str = "java/net/SocketTimeoutException";

struct Wire<'a> {
    env: &'a Env,
    ssl: &'a Ssl,
    fd: Fd,
    /// How long one wait may take. Zero is for ever.
    ms: i32,
}

impl<'a> Wire<'a> {
    fn new(env: &'a Env, ssl: &'a Ssl, fd: Ref, ms: i32) -> Result<Wire<'a>, Thrown> {
        let fd = env.descriptor(fd)?;
        ssl.descriptor.store(fd, Relaxed);
        Ok(Wire { env, ssl, fd, ms })
    }

    fn fail(&self, e: Errno) -> Thrown {
        let class = if e == Errno::EINTR { "java/net/SocketException" } else { "javax/net/ssl/SSLException" };
        self.env.throw(class, if e == Errno::EINTR { "Socket closed" } else { e.message() })
    }

    fn wait(&self, events: u32) -> Result<(), Thrown> {
        let limit = (self.ms > 0).then(|| Duration::from_millis(self.ms as u64));
        let mut fds = [PollFd { fd: self.fd, events: events as i16, revents: 0 }];
        match self.env.blocking(|| self.env.vm().os().poll(&mut fds, limit)) {
            Ok(0) => Err(self.env.throw(TIMEOUT, "Read timed out")),
            Ok(_) => Ok(()),
            Err(e) => Err(self.fail(e)),
        }
    }

    /// Sends what the engine has ready.
    fn send(&self) -> Result<(), Thrown> {
        let data = std::mem::take(&mut lock(&self.ssl.network).output);
        let mut rest = &data[..];
        while !rest.is_empty() {
            match self.env.blocking(|| self.env.vm().os().write(self.fd, rest)) {
                Ok(n) => rest = &rest[n..],
                Err(Errno::EAGAIN) => self.wait(POLLOUT)?,
                Err(e) => return Err(self.fail(e)),
            }
        }
        Ok(())
    }

    /// Takes in what the network has. False is the end.
    fn receive(&self) -> Result<bool, Thrown> {
        self.wait(POLLIN)?;
        let mut data = vec![0; 1 << 14];
        match self.env.blocking(|| self.env.vm().os().read(self.fd, &mut data)) {
            Ok(0) => Ok(false),
            Ok(n) => {
                lock(&self.ssl.network).input.extend_from_slice(&data[..n]);
                Ok(true)
            }
            Err(Errno::EAGAIN) => Ok(true),
            Err(e) => Err(self.fail(e)),
        }
    }

    fn handshake(&self, call: &Call<'_>) -> Result<(), Thrown> {
        loop {
            let state = self.ssl.handshake(call);
            self.send()?;
            if state? != WANT_READ {
                return Ok(());
            }
            if !self.receive()? {
                return Err(self.env.throw(HANDSHAKE_ERROR, CLOSED_BY_PEER));
            }
        }
    }
}

pub(super) fn register(reg: &mut Registry) {
    native(reg)
        .method(
            "SSL_do_handshake",
            sig!(SSL "Ljava/io/FileDescriptor;" CALLBACKS "I" => "V"),
            |env: &Env, ssl: SslPeer, _: Ref, fd: Ref, java: Ref, ms: i32| {
                Wire::new(env, &ssl, fd, ms)?.handshake(&call(env, &ssl, java)?)
            },
        )
        .method(
            "SSL_read",
            sig!(SSL "Ljava/io/FileDescriptor;" CALLBACKS "[BIII" => "I"),
            |env: &Env, ssl: SslPeer, _: Ref, fd: Ref, java: Ref, to: Ref, at: i32, n: i32, ms: i32| {
                let (wire, call) = (Wire::new(env, &ssl, fd, ms)?, call(env, &ssl, java)?);
                wire.handshake(&call)?;
                let mut data = vec![0; n.max(0) as usize];
                loop {
                    let got = ssl.read(&call, &mut data)?;
                    wire.send()?;
                    if got >= 0 {
                        return store(env, to, at, &data[..got as usize]);
                    }
                    if got != -WANT_READ || !wire.receive()? {
                        return Ok(-1);
                    }
                }
            },
        )
        .method(
            "SSL_write",
            sig!(SSL "Ljava/io/FileDescriptor;" CALLBACKS "[BIII" => "V"),
            |env: &Env, ssl: SslPeer, _: Ref, fd: Ref, java: Ref, from: Ref, at: i32, n: i32, ms: i32| {
                let (wire, call) = (Wire::new(env, &ssl, fd, ms)?, call(env, &ssl, java)?);
                wire.handshake(&call)?;
                for part in range(env, from, at, n)?.chunks(1 << 14) {
                    if ssl.write(&call, part)? < 0 {
                        return Err(env.throw("java/net/SocketException", "Socket is closed"));
                    }
                    wire.send()?;
                }
                Ok(())
            },
        )
        .method(
            "SSL_shutdown",
            sig!(SSL "Ljava/io/FileDescriptor;" CALLBACKS => "V"),
            |env: &Env, ssl: SslPeer, _: Ref, fd: Ref, _: Ref| {
                ssl.close(env)?;
                Wire::new(env, &ssl, fd, 0)?.send()
            },
        )
        .method("SSL_interrupt", sig!(SSL => "V"), |env: &Env, ssl: SslPeer, _: Ref| {
            env.vm().os().interrupt_fd(ssl.descriptor.load(Relaxed));
        });
}
