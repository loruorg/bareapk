//! `IncrementalManager`: files that a device reads while it still downloads them. This one has none, so each file is whole.

use bareapk_vm::{Env, Ref, Registry};

const CLASS: &str = "android/os/incremental/IncrementalManager";

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method("nativeIsEnabled", "()Z", |_: &Env| false)
        .method("nativeIsV2Available", "()Z", |_: &Env| false)
        .method("nativeIsIncrementalPath", "(Ljava/lang/String;)Z", |_: &Env, _: Ref| false)
        .method("nativeIsIncrementalFd", "(I)Z", |_: &Env, _: i32| false)
        // The readers of signatures take the next scheme when a file has none of this kind.
        .method("nativeUnsafeGetFileSignature", "(Ljava/lang/String;)[B", |_: &Env, _: Ref| {
            Ref::NULL
        });
}
