//! What each session does before the main method of its app, and what a start image can have already.

use bareapk_vm::image::steps::Step;
use bareapk_vm::{Env, Thrown};

/// In this order. Each call is a step of its own, so that one that needs a session does not keep the others out of the image.
pub(crate) const STEPS: &[Step] = &[
    Step { name: "file types", run: set_file_types },
    Step { name: "key store", run: install_key_store },
    Step { name: "process", run: set_up_process },
];

/// The first process of a phone gives the class library the platform's table of file types.
fn set_file_types(env: &Env) -> Result<(), Thrown> {
    env.call_static("com/android/internal/os/RuntimeInit", "preForkInit", "()V", ())
}

fn install_key_store(env: &Env) -> Result<(), Thrown> {
    env.call_static("android/security/keystore2/AndroidKeyStoreProvider", "install", "()V", ())
}

/// What a process of an app has before it knows its app: handlers for crashes, the log of the class library and the name of the
/// device for servers.
fn set_up_process(env: &Env) -> Result<(), Thrown> {
    env.call_static("com/android/internal/os/RuntimeInit", "commonInit", "()V", ())
}
