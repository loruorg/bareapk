//! Sockets: addresses in Java and in Linux, the calls of `libcore.io.Linux`, and the channels of `sun.nio.ch`.

mod channels;
mod linux;
mod message;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};

use bareapk_os::net::SockAddr;

use crate::object::Ref;
use crate::{Env, Registry, Thrown};

pub(super) fn register(reg: &mut Registry) {
    linux::register(reg);
    message::register(reg);
    channels::register(reg);
}

impl Env {
    /// Makes a `java.net.InetAddress` without a name.
    pub fn new_inet_address(&self, ip: IpAddr, scope: u32) -> Result<Ref, Thrown> {
        let bytes = match ip {
            IpAddr::V4(ip) => ip.octets().to_vec(),
            IpAddr::V6(ip) => ip.octets().to_vec(),
        };
        let bytes = self.new_array_from::<i8>(bytemuck::cast_slice(&bytes))?;
        // Java makes an IPv4 address of `::ffff:1.2.3.4`.
        let args = (Ref::NULL, bytes, scope as i32);
        self.call_static(
            "java/net/InetAddress",
            "getByAddress",
            "(Ljava/lang/String;[BI)Ljava/net/InetAddress;",
            args,
        )
    }

    /// The address in a `java.net.InetAddress`, and its scope for link-local ones.
    pub fn inet_address(&self, address: Ref) -> Result<(IpAddr, u32), Thrown> {
        if address.is_null() {
            return Err(self.throw_null("null address"));
        }
        let holder: Ref = self.field(address, "holder")?;
        if !self.is_instance(address, self.find_class_static("java/net/Inet6Address")?) {
            let bits: i32 = self.field(holder, "address")?;
            return Ok((Ipv4Addr::from(bits as u32).into(), 0));
        }
        let holder: Ref = self.field(address, "holder6")?;
        let bytes = self.read_array::<i8>(self.field(holder, "ipaddress")?)?;
        let bytes: [u8; 16] =
            bytemuck::cast_slice(&bytes).try_into().map_err(|_| self.throw_argument("bad IPv6 address"))?;
        let scope: i32 = self.field(holder, "scope_id")?;
        Ok((Ipv6Addr::from(bytes).into(), scope as u32))
    }
}

fn with_port(env: &Env, address: Ref, port: i32) -> Result<SockAddr, Thrown> {
    let (ip, scope) = env.inet_address(address)?;
    Ok(match ip {
        IpAddr::V4(ip) => SocketAddr::new(ip.into(), port as u16),
        IpAddr::V6(ip) => SocketAddrV6::new(ip, port as u16, 0, scope).into(),
    }
    .into())
}

fn scope(a: &SocketAddr) -> u32 {
    if let SocketAddr::V6(a) = a { a.scope_id() } else { 0 }
}

/// The address in a `java.net.SocketAddress` of any kind.
fn from_java(env: &Env, address: Ref) -> Result<SockAddr, Thrown> {
    if address.is_null() {
        return Err(env.throw_null("null address"));
    }
    match &*env.class_of(address).name() {
        "java.net.InetSocketAddress" => {
            let holder: Ref = env.field(address, "holder")?;
            let port: i32 = env.field(holder, "port")?;
            with_port(env, env.field(holder, "addr")?, port)
        }
        "android.system.UnixSocketAddress" => {
            let path = env.read_array::<i8>(env.field(address, "sun_path")?)?;
            let mut bytes = (bareapk_os::abi::AF_UNIX as u16).to_le_bytes().to_vec();
            bytes.extend_from_slice(bytemuck::cast_slice(&path));
            SockAddr::from_bytes(&bytes).map_err(|e| env.throw_errno("sockaddr", e))
        }
        other => Err(env.throw(
            "java/lang/UnsupportedOperationException",
            &format!("unsupported socket address {other}"),
        )),
    }
}

fn to_java(env: &Env, address: &SockAddr) -> Result<Ref, Thrown> {
    match address {
        SockAddr::Inet(a) => {
            let ip = env.new_inet_address(a.ip(), scope(a))?;
            let args = (ip, i32::from(a.port()));
            env.new_object("java/net/InetSocketAddress", "(Ljava/net/InetAddress;I)V", args)
        }
        SockAddr::Unix(_) => {
            let bytes = address.to_bytes();
            let path = env.new_array_from::<i8>(bytemuck::cast_slice(&bytes[2..]))?;
            env.new_object("android/system/UnixSocketAddress", "([B)V", (path,))
        }
        SockAddr::Unspecified | SockAddr::Netlink { .. } => Ok(Ref::NULL),
    }
}

/// Puts an address into an object that Java code made for it.
fn fill(env: &Env, object: Ref, address: &SockAddr) -> Result<(), Thrown> {
    if object.is_null() {
        return Ok(());
    }
    match address {
        SockAddr::Inet(a) => {
            let holder: Ref = env.field(object, "holder")?;
            env.set_field(holder, "addr", env.new_inet_address(a.ip(), scope(a))?)?;
            env.set_field(holder, "port", i32::from(a.port()))
        }
        SockAddr::Unix(_) => {
            let bytes = address.to_bytes();
            env.set_field(object, "sun_path", env.new_array_from::<i8>(bytemuck::cast_slice(&bytes[2..]))?)
        }
        SockAddr::Unspecified | SockAddr::Netlink { .. } => Ok(()),
    }
}
