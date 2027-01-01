//! `SharedMemory` and `MemoryFile`: anonymous memory behind a descriptor.

use bareapk_os::abi::{
    ASHMEM_GET_SIZE, ASHMEM_SET_NAME, ASHMEM_SET_PROT_MASK, ASHMEM_SET_SIZE, O_CLOEXEC, O_RDWR,
};
use bareapk_os::{Fd, Os};
use bareapk_vm::{Env, Ref, Registry, Thrown};

use super::parcel::new_descriptor;

const NAME_LEN: usize = 256;

fn fd_of(env: &Env, descriptor: Ref) -> Result<Fd, Thrown> {
    env.field(descriptor, "descriptor")
}

/// Makes memory with a descriptor. It is the kind that tells others what they may do with it.
pub(crate) fn make(os: &Os, name: &str, size: usize) -> bareapk_os::Result<Fd> {
    let fd = os.open("/dev/ashmem", O_RDWR | O_CLOEXEC, 0)?;
    let mut name = name.as_bytes().to_vec();
    name.resize(NAME_LEN, 0);
    name[NAME_LEN - 1] = 0;
    let done = os
        .ioctl(fd, ASHMEM_SET_NAME, 0, &mut name)
        .and_then(|_| os.ioctl(fd, ASHMEM_SET_SIZE, size, &mut []));
    done.map(|_| fd).inspect_err(|_| {
        // Nobody knows the descriptor yet.
        let _ = os.close(fd);
    })
}

/// The bytes of such memory. None when the descriptor belongs to something else.
pub(crate) fn len(os: &Os, fd: Fd) -> Option<i64> {
    // Memory from `memfd_create` has a file size in place of the request.
    match os.ioctl(fd, ASHMEM_GET_SIZE, 0, &mut []) {
        Ok(size) if size > 0 => Some(i64::from(size)),
        _ => os.fstat(fd).map(|s| s.size).ok(),
    }
}

/// From now on, mappings can have only these rights.
pub(crate) fn protect(os: &Os, fd: Fd, protection: i32) -> bareapk_os::Result<()> {
    os.ioctl(fd, ASHMEM_SET_PROT_MASK, protection as usize, &mut []).map(|_| ())
}

fn create(env: &Env, name: Option<String>, size: i32) -> Result<Ref, Thrown> {
    match make(env.vm().os(), &name.unwrap_or_default(), size.max(0) as usize) {
        Ok(fd) => new_descriptor(env, fd),
        Err(error) => Err(crate::java::errno_exception(env, "SharedMemory_create", error)),
    }
}

fn size(env: &Env, descriptor: Ref) -> Result<i32, Thrown> {
    let len = len(env.vm().os(), fd_of(env, descriptor)?);
    Ok(len.and_then(|len| i32::try_from(len).ok()).unwrap_or(-1))
}

fn set_protection(env: &Env, descriptor: Ref, protection: i32) -> Result<i32, Thrown> {
    let fd = fd_of(env, descriptor)?;
    Ok(protect(env.vm().os(), fd, protection).map_or_else(|error| error.raw(), |()| 0))
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/os/SharedMemory")
        .method("nCreate", "(Ljava/lang/String;I)Ljava/io/FileDescriptor;", create)
        .method("nGetSize", "(Ljava/io/FileDescriptor;)I", size)
        .method("nSetProt", "(Ljava/io/FileDescriptor;I)I", set_protection);
    reg.class("android/os/MemoryFile")
        // Memory is never taken away, so pinning has no effect and nothing was lost.
        .method("native_pin", "(Ljava/io/FileDescriptor;Z)Z", |_: &Env, _: Ref, _: bool| false)
        .method("native_get_size", "(Ljava/io/FileDescriptor;)I", size);
}
