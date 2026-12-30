//! `SharedMemory` and `MemoryFile`: anonymous memory behind a descriptor.

use bareapk_os::Fd;
use bareapk_os::abi::{
    ASHMEM_GET_SIZE, ASHMEM_SET_NAME, ASHMEM_SET_PROT_MASK, ASHMEM_SET_SIZE, O_CLOEXEC, O_RDWR,
};
use bareapk_vm::{Env, Ref, Registry, Thrown};

use super::parcel::new_descriptor;

const NAME_LEN: usize = 256;

fn fd_of(env: &Env, descriptor: Ref) -> Result<Fd, Thrown> {
    env.field(descriptor, "descriptor")
}

fn create(env: &Env, name: Option<String>, size: i32) -> Result<Ref, Thrown> {
    let os = env.vm().os();
    let made = (|| {
        let fd = os.open("/dev/ashmem", O_RDWR | O_CLOEXEC, 0)?;
        let mut name: Vec<u8> = name.unwrap_or_default().into_bytes();
        name.resize(NAME_LEN, 0);
        name[NAME_LEN - 1] = 0;
        let done = os
            .ioctl(fd, ASHMEM_SET_NAME, 0, &mut name)
            .and_then(|_| os.ioctl(fd, ASHMEM_SET_SIZE, size.max(0) as usize, &mut []));
        done.map(|_| fd).inspect_err(|_| {
            let _ = os.close(fd);
        })
    })();
    match made {
        Ok(fd) => new_descriptor(env, fd),
        Err(error) => Err(crate::java::errno_exception(env, "SharedMemory_create", error)),
    }
}

fn size(env: &Env, descriptor: Ref) -> Result<i32, Thrown> {
    let fd = fd_of(env, descriptor)?;
    let os = env.vm().os();
    // Memory from `memfd_create` has a file size in place of the request.
    let size = match os.ioctl(fd, ASHMEM_GET_SIZE, 0, &mut []) {
        Ok(size) if size > 0 => i64::from(size),
        _ => os.fstat(fd).map(|s| s.size as i64).unwrap_or(-1),
    };
    Ok(i32::try_from(size).unwrap_or(-1))
}

fn protect(env: &Env, descriptor: Ref, protection: i32) -> Result<i32, Thrown> {
    let fd = fd_of(env, descriptor)?;
    Ok(match env.vm().os().ioctl(fd, ASHMEM_SET_PROT_MASK, protection as usize, &mut []) {
        Ok(_) => 0,
        Err(error) => error.raw(),
    })
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/os/SharedMemory")
        .method("nCreate", "(Ljava/lang/String;I)Ljava/io/FileDescriptor;", create)
        .method("nGetSize", "(Ljava/io/FileDescriptor;)I", size)
        .method("nSetProt", "(Ljava/io/FileDescriptor;I)I", protect);
    reg.class("android/os/MemoryFile")
        // Memory is never taken away, so pinning has no effect and nothing was lost.
        .method("native_pin", "(Ljava/io/FileDescriptor;Z)Z", |_: &Env, _: Ref, _: bool| false)
        .method("native_get_size", "(Ljava/io/FileDescriptor;)I", size);
}
