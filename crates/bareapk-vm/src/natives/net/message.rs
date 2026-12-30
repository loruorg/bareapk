//! `sendmsg` and `recvmsg` with `android.system.StructMsghdr`.

use bareapk_os::abi::*;
use bareapk_os::net::Control;

use super::{fill, from_java, to_java};
use crate::object::Ref;
use crate::{Env, Registry, Thrown};

/// `SCM_RIGHTS` and `SCM_CREDENTIALS`.
const RIGHTS: i32 = 1;
const CREDENTIALS: i32 = 2;

/// The free or filled part of a `ByteBuffer`.
struct Part {
    buffer: Ref,
    at: *mut u8,
    len: usize,
}

fn parts(env: &Env, message: Ref) -> Result<Vec<Part>, Thrown> {
    let list: Ref = env.field(message, "msg_iov")?;
    let Some(list) = list.non_null() else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for buffer in env.elements::<Ref>(list)?.to_vec() {
        let (position, limit): (i32, i32) = (env.field(buffer, "position")?, env.field(buffer, "limit")?);
        let len = (limit - position).max(0);
        let array: Ref = env.field(buffer, "hb")?;
        let at = if array.is_null() {
            env.bytes_place(buffer, position, len)?
        } else {
            env.bytes_place(array, env.field::<i32>(buffer, "offset")? + position, len)?
        };
        out.push(Part { buffer, at, len: len as usize });
    }
    Ok(out)
}

/// Moves the positions behind the bytes that were used.
fn advance(env: &Env, parts: &[Part], mut n: usize) -> Result<(), Thrown> {
    for p in parts {
        let used = p.len.min(n);
        n -= used;
        let position: i32 = env.field(p.buffer, "position")?;
        env.set_field(p.buffer, "position", position + used as i32)?;
    }
    Ok(())
}

fn ints(bytes: &[u8]) -> Vec<i32> {
    bytes.as_chunks().0.iter().map(|b| i32::from_le_bytes(*b)).collect()
}

fn send(env: &Env, _: Ref, fd: Ref, message: Ref, flags: i32) -> Result<i32, Thrown> {
    let number = env.descriptor(fd)?;
    let to = env.field::<Ref>(message, "msg_name")?.non_null().map(|n| from_java(env, n)).transpose()?;
    let parts = parts(env, message)?;
    let mut data = Vec::new();
    for p in &parts {
        // SAFETY: `bytes_place` checked the range, and the message holds the buffers.
        data.extend_from_slice(unsafe { std::slice::from_raw_parts(p.at, p.len) });
    }
    let mut control = Vec::new();
    if let Some(list) = env.field::<Ref>(message, "msg_control")?.non_null() {
        for c in env.elements::<Ref>(list)?.to_vec() {
            let kind: (i32, i32) = (env.field(c, "cmsg_level")?, env.field(c, "cmsg_type")?);
            let bytes = env.read_array::<i8>(env.field(c, "cmsg_data")?)?;
            let values = ints(bytemuck::cast_slice(&bytes));
            control.push(match (kind, &values[..]) {
                ((SOL_SOCKET, RIGHTS), _) => Control::Rights(values),
                ((SOL_SOCKET, CREDENTIALS), [pid, uid, gid]) => {
                    Control::Credentials { pid: *pid, uid: *uid as u32, gid: *gid as u32 }
                }
                _ => return Err(env.throw_errno("sendmsg", bareapk_os::Errno::EINVAL)),
            });
        }
    }
    let n = env.waiting("sendmsg", fd, |os| os.sendmsg(number, &data, flags, to.as_ref(), &control))?;
    advance(env, &parts, n)?;
    Ok(n as i32)
}

fn receive(env: &Env, _: Ref, fd: Ref, message: Ref, flags: i32) -> Result<i32, Thrown> {
    let number = env.descriptor(fd)?;
    let parts = parts(env, message)?;
    let mut data = vec![0; parts.iter().map(|p| p.len).sum()];
    let got = env.waiting("recvmsg", fd, |os| os.recvmsg(number, &mut data, flags))?;
    let mut rest = &data[..got.len.min(data.len())];
    for p in &parts {
        let (now, later) = rest.split_at(p.len.min(rest.len()));
        // SAFETY: `bytes_place` checked the range, and the message holds the buffers.
        unsafe { std::slice::from_raw_parts_mut(p.at, now.len()) }.copy_from_slice(now);
        rest = later;
    }
    advance(env, &parts, got.len)?;
    if let Some(from) = &got.from {
        match env.field::<Ref>(message, "msg_name")?.non_null() {
            Some(name) => fill(env, name, from)?,
            None => env.set_field(message, "msg_name", to_java(env, from)?)?,
        }
    }
    let list = env.ref_vec();
    for c in &got.control {
        let (kind, values) = match c {
            Control::Rights(fds) => (RIGHTS, fds.clone()),
            Control::Credentials { pid, uid, gid } => (CREDENTIALS, vec![*pid, *uid as i32, *gid as i32]),
        };
        let bytes: Vec<i8> = values.iter().flat_map(|v| v.to_le_bytes()).map(|b| b as i8).collect();
        let args = (SOL_SOCKET, kind, env.new_array_from(&bytes)?);
        list.push(env.new_object("android/system/StructCmsghdr", "(II[B)V", args)?);
    }
    let control = if list.is_empty() {
        Ref::NULL
    } else {
        list.to_array(env.find_class("android/system/StructCmsghdr")?)?
    };
    env.set_field(message, "msg_control", control)?;
    env.set_field(message, "msg_flags", got.flags)?;
    Ok(got.len as i32)
}

pub(super) fn register(reg: &mut Registry) {
    let form = "(Ljava/io/FileDescriptor;Landroid/system/StructMsghdr;I)I";
    reg.class("libcore/io/Linux").method("sendmsg", form, send).method("recvmsg", form, receive);
}
