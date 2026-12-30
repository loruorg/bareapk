//! What a phone does once for all apps, before it starts one of them: the zygote prepares the class library. Each step gives the
//! same result in every session, so a start image can have it.
//!
//! A step reads no clock, no random numbers and nothing that differs between sessions, starts no thread and opens no file. It
//! keeps nothing in `java.lang.System`, which each session begins again.

use bareapk_vm::{Env, Thrown};

/// A call that prepares the class library.
pub(crate) struct Step {
    /// By this name an image says that it has the step.
    pub name: &'static str,
    pub run: fn(&Env) -> Result<(), Thrown>,
}

/// All steps in their order.
pub(crate) const STEPS: [Step; 2] = [
    // Without the platform's table of file types the class library knows only six of them.
    Step {
        name: "file types",
        run: |env| env.call_static("com/android/internal/os/RuntimeInit", "preForkInit", "()V", ()),
    },
    Step {
        name: "key store",
        run: |env| {
            env.call_static("android/security/keystore2/AndroidKeyStoreProvider", "install", "()V", ())
        },
    },
];
