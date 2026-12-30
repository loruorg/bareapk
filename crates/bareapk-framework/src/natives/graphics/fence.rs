//! `SyncFence`: something to wait for before pixels may be read. Drawing here ends before it is reported, so fences have
//! no file, and nobody waits.

use std::time::Duration;

use bareapk_os::{Fd, PollFd};
use bareapk_vm::{Env, Peer, Registry};

/// The Rust side of a `SyncFence`: a descriptor, or -1 for one that is over.
struct Fence(Fd);

const NONE: Fd = -1;
/// What `getSignalTime` says for a fence without a file, and for one that is not over.
const INVALID: i64 = -1;
const PENDING: i64 = i64::MAX;

impl Fence {
    /// True when the fence is over. A negative number of nanoseconds waits without an end.
    fn wait(&self, env: &Env, nanos: i64) -> bool {
        if self.0 == NONE {
            return true;
        }
        let mut fds = [PollFd { fd: self.0, events: bareapk_os::abi::POLLIN as i16, revents: 0 }];
        let limit = u64::try_from(nanos).ok().map(Duration::from_nanos);
        matches!(env.blocking(|| env.vm().os().poll(&mut fds, limit)), Ok(1..))
    }
}

pub(super) fn register(reg: &mut Registry) {
    type F = Peer<Fence>;
    reg.class("android/hardware/SyncFence")
        .method("nGetDestructor", "()J", |env: &Env| Peer::<Fence>::finalizer(env))
        .method("nCreate", "(I)J", |env: &Env, fd: i32| Peer::new(env, Fence(fd)))
        .method("nIsValid", "(J)Z", |_: &Env, fence: F| fence.0 != NONE)
        .method("nGetFd", "(J)I", |_: &Env, fence: F| fence.0)
        .method("nWait", "(JJ)Z", |env: &Env, fence: F, nanos: i64| fence.wait(env, nanos))
        .method("nGetSignalTime", "(J)J", |env: &Env, fence: F| match fence.0 {
            NONE => INVALID,
            _ if fence.wait(env, 0) => env.vm().os().monotonic_nanos(),
            _ => PENDING,
        });
}
