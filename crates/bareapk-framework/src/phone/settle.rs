//! What a runtime has of the phone before its app starts.

use bareapk_vm::{Env, Ref, Thrown};

use crate::session::Session;

/// Classes of the platform that read properties of the phone when they start. The start image has them with those of BareAPK.
const CLASSES: &[&str] = &["android/os/Build", "android/os/Build$VERSION"];

/// Gives a new runtime the names of its phone. Without `device` it has the right ones already. Each process does this, and a program of
/// the shell too.
pub(crate) fn settle(env: &Env, session: &Session) -> Result<(), Thrown> {
    let phone = session.device.phone();
    if phone.identity == Default::default() && phone.build == Default::default() {
        return Ok(());
    }
    CLASSES.iter().try_for_each(|class| env.start_again(class))?;
    // The name for servers has the model and the system.
    let agent: Ref =
        env.call_static("com/android/internal/os/RuntimeInit", "getDefaultUserAgent", "()Ljava/lang/String;", ())?;
    let types = "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;";
    env.call_static::<Ref>("java/lang/System", "setProperty", types, (env.new_string("http.agent")?, agent)).map(drop)
}
