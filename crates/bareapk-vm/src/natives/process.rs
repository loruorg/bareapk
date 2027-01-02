//! Programs outside of the runtime. A session has one process, so none of them can start.

use bareapk_os::abi::TCSBRK;
use bareapk_os::{Errno, Os};

use crate::object::Ref;
use crate::{Env, Registry, Thrown};

/// Where programs are when a name has no folder.
const PATH: [&str; 4] = ["/system/bin", "/system/xbin", "/vendor/bin", "/product/bin"];

/// The error for a program: it does not exist, or it is there and cannot run.
fn refusal(env: &Env, program: &str) -> Errno {
    let exists = |os: &Os, path: &str| os.stat(path).is_ok();
    let os = env.vm().os();
    let found = if program.contains('/') {
        exists(os, program)
    } else {
        PATH.iter().any(|p| exists(os, &format!("{p}/{program}")))
    };
    if !found {
        return Errno::ENOENT;
    }
    env.vm().note_missing(&format!("program {program}"));
    Errno::EACCES
}

fn text(env: &Env, bytes: Ref) -> Result<String, Thrown> {
    let bytes = env.read_array::<i8>(bytes)?;
    let bytes: &[u8] = bytemuck::cast_slice(&bytes);
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    Ok(String::from_utf8_lossy(&bytes[..end]).into_owned())
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("java/lang/UNIXProcess")
        .method("initIDs", "()V", |_: &Env| {})
        .method(
            "forkAndExec",
            "([B[BI[BI[B[IZ)I",
            |env: &Env, _: Ref, program: Ref, _: Ref, _: i32, _: Ref, _: i32, _: Ref, _: Ref, _: bool| {
                let e = refusal(env, &text(env, program)?);
                Err::<i32, _>(env.throw_io(&format!("error={}, {}", e.raw(), e.message())))
            },
        )
        .method("waitForProcessExit", "(I)I", |env: &Env, _: Ref, _: i32| {
            Err::<i32, _>(env.throw_state("no such process"))
        })
        .method("destroyProcess", "(I)V", |_: &Env, _: i32| {});
    let mut c = reg.class("libcore/io/Linux");
    c.method("execv", "(Ljava/lang/String;[Ljava/lang/String;)V", |env: &Env, _: Ref, program: String, _: Ref| {
        Err::<(), _>(env.throw_errno("execv", refusal(env, &program)))
    })
    .method(
        "execve",
        "(Ljava/lang/String;[Ljava/lang/String;[Ljava/lang/String;)V",
        |env: &Env, _: Ref, program: String, _: Ref, _: Ref| {
            Err::<(), _>(env.throw_errno("execve", refusal(env, &program)))
        },
    )
    .method("waitpid", "(ILandroid/system/Int32Ref;I)I", |env: &Env, _: Ref, _: i32, _: Ref, _: i32| {
        Err::<i32, _>(env.throw_errno("waitpid", Errno::ECHILD))
    })
    .method("setsid", "()I", |env: &Env, _: Ref| {
        env.vm().os().setsid().map_err(|e| env.throw_errno("setsid", e))
    })
    .method("setpgid", "(II)V", |env: &Env, _: Ref, pid: i32, group: i32| {
        env.vm().os().setpgid(pid, group).map_err(|e| env.throw_errno("setpgid", e))
    })
    .method(
        "splice",
        "(Ljava/io/FileDescriptor;Landroid/system/Int64Ref;Ljava/io/FileDescriptor;Landroid/system/Int64Ref;JI)J",
        |env: &Env, _: Ref, _: Ref, _: Ref, _: Ref, _: Ref, _: i64, _: i32| {
            env.vm().note_missing("libcore.io.Linux.splice");
            Err::<i64, _>(env.throw_errno("splice", Errno::ENOSYS))
        },
    )
    .method("mincore", "(JJ[B)V", |env: &Env, _: Ref, _: i64, _: i64, _: Ref| {
        env.vm().note_missing("libcore.io.Linux.mincore");
        Err::<(), _>(env.throw_errno("mincore", Errno::ENOSYS))
    })
    .method("tcdrain", "(Ljava/io/FileDescriptor;)V", |env: &Env, _: Ref, fd: Ref| {
        // Everything that a program has written is with the screen at once.
        let number = env.descriptor(fd)?;
        env.quick("tcdrain", |os| os.ioctl(number, TCSBRK, 1, &mut [])).map(drop)
    })
    .method("tcsendbreak", "(Ljava/io/FileDescriptor;I)V", |env: &Env, _: Ref, fd: Ref, _: i32| {
        let number = env.descriptor(fd)?;
        env.quick("tcsendbreak", |os| os.ioctl(number, TCSBRK, 0, &mut [])).map(drop)
    });
    for (name, is_user) in [("setreuid", true), ("setregid", false)] {
        c.method(name, "(II)V", move |env: &Env, _: Ref, real: i32, effective: i32| {
            let i = env.vm().os().identity();
            let own = if is_user { i.uid } else { i.gid } as i32;
            // Minus one means no change, and an app cannot become another user.
            if [real, effective].iter().all(|v| *v == -1 || *v == own) {
                Ok(())
            } else {
                Err(env.throw_errno(name, Errno::EPERM))
            }
        });
    }
    c.method(
        "capget",
        "(Landroid/system/StructCapUserHeader;)[Landroid/system/StructCapUserData;",
        |env: &Env, _: Ref, _: Ref| {
            // An app has no capabilities. The third version of the interface has two sets of 32.
            let list = env.ref_vec();
            for _ in 0..2 {
                list.push(env.new_object("android/system/StructCapUserData", "(III)V", (0, 0, 0))?);
            }
            list.to_array(env.find_class("android/system/StructCapUserData")?)
        },
    )
    .method(
        "capset",
        "(Landroid/system/StructCapUserHeader;[Landroid/system/StructCapUserData;)V",
        |env: &Env, _: Ref, _: Ref, _: Ref| Err::<(), _>(env.throw_errno("capset", Errno::EPERM)),
    );
}
