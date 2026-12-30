//! `android.net`: marks on sockets for traffic counters, and the choice of a network.

use bareapk_vm::{Env, Ref, Registry};

use crate::raw::nothing;

pub(super) fn register(reg: &mut Registry) {
    const FD: &str = "(Ljava/io/FileDescriptor;)V";
    // Traffic is counted for the session as a whole.
    nothing(
        reg,
        "android/net/TrafficStats",
        &[
            ("native_tagSocketFd", "(Ljava/io/FileDescriptor;II)I"),
            ("native_untagSocketFd", "(Ljava/io/FileDescriptor;)I"),
        ],
    );
    // There is one network, so a socket is always on it.
    nothing(
        reg,
        "android/net/NetworkUtils",
        &[
            ("attachDropAllBPFFilter", FD),
            ("detachBPFFilter", FD),
            ("bindSocketToNetworkHandle", "(Ljava/io/FileDescriptor;J)I"),
            ("getBoundNetworkHandleForProcess", "()J"),
        ],
    );
    reg.class("android/net/NetworkUtils")
        .method("bindProcessToNetworkHandle", "(J)Z", |_: &Env, _network: i64| true)
        .method("bindProcessToNetworkForHostResolution", "(I)Z", |_: &Env, _network: i32| true)
        .method("getDnsNetwork", "()Landroid/net/Network;", |env: &Env| {
            env.new_object("android/net/Network", "(I)V", (0,))
        });
    reg.class("com/android/internal/net/NetworkUtilsInternal")
        .method("protectFromVpn", "(Ljava/io/FileDescriptor;)Z", |_: &Env, _file: Ref| true)
        .method("protectFromVpn", "(I)Z", |_: &Env, _file: i32| true);
}
