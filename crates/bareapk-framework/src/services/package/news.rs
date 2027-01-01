//! Broadcasts about packages that come, go or change.

use bareapk_vm::{Env, Ref, Thrown};

use crate::services::activity::broadcasts::{self, broadcasts};
use crate::services::provider::Uri;
use crate::session::app_user;

/// Sends `android.intent.action.PACKAGE_*`. `fill` adds what is special about it.
pub(crate) fn tell(
    env: &Env,
    what: &str,
    package: &str,
    fill: impl FnOnce(Ref) -> Result<(), Thrown>,
) -> Result<(), Thrown> {
    if !broadcasts::exist(env.vm()) {
        return Ok(());
    }
    broadcasts(env).send_system(env, &format!("android.intent.action.PACKAGE_{what}"), |intent| {
        let types = "(Landroid/net/Uri;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "setData", types, (Uri::object(env, &format!("package:{package}"))?,))?;
        broadcasts::put_int(env, intent, "android.intent.extra.UID", app_user(env) as i32)?;
        fill(intent)
    })
}

fn put_flag(env: &Env, intent: Ref, name: &str, value: bool) -> Result<(), Thrown> {
    let types = "(Ljava/lang/String;Z)Landroid/content/Intent;";
    let name = env.new_string(&format!("android.intent.extra.{name}"))?;
    env.call::<Ref>(intent, "putExtra", types, (name, value)).map(drop)
}

/// A package is there now, perhaps in the place of an older version.
pub(crate) fn added(env: &Env, package: &str, replaces: bool) -> Result<(), Thrown> {
    if replaces {
        tell(env, "REMOVED", package, |intent| put_flag(env, intent, "REPLACING", true))?;
    }
    tell(
        env,
        "ADDED",
        package,
        |intent| if replaces { put_flag(env, intent, "REPLACING", true) } else { Ok(()) },
    )?;
    if replaces { tell(env, "REPLACED", package, |_| Ok(())) } else { Ok(()) }
}

/// A package is gone with its data.
pub(crate) fn removed(env: &Env, package: &str) -> Result<(), Thrown> {
    for what in ["REMOVED", "FULLY_REMOVED"] {
        tell(env, what, package, |intent| put_flag(env, intent, "DATA_REMOVED", true))?;
    }
    Ok(())
}
