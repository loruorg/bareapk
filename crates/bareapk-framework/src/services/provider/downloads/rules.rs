//! The network rules for downloads: if the app may use HTTP without encryption, and whom it trusts.

use bareapk_vm::{Env, Ref, Thrown};

use crate::services::bound;

const PACKAGE: &str = "android/security/net/config";

/// Lets the connections of this process follow the rules of a package. A process of the package does that since its start. One that
/// only serves the others has those of the system, and nothing else uses the network there.
pub(super) fn follow(env: &Env, package: &str) -> Result<(), Thrown> {
    if bound::application_of(env, package)?.is_some() {
        return Ok(());
    }
    let config = format!("L{PACKAGE}/ApplicationConfig;");
    let rules: Ref = env.call_static(
        "android/security/NetworkSecurityPolicy",
        "getApplicationConfigForPackage",
        &format!("(Landroid/content/Context;Ljava/lang/String;){config}"),
        (bound::application(env)?, env.new_string(package)?),
    )?;
    let types = format!("({config})V");
    env.call_static::<()>(&format!("{PACKAGE}/ApplicationConfig"), "setDefaultInstance", &types, (rules,))?;
    let policy = env.new_object(&format!("{PACKAGE}/ConfigNetworkSecurityPolicy"), &types, (rules,))?;
    let types = "(Llibcore/net/NetworkSecurityPolicy;)V";
    env.call_static("libcore/net/NetworkSecurityPolicy", "setInstance", types, (policy,))
}
