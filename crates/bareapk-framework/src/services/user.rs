//! `IUserManager`: the device has one user.

use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use crate::java;

/// `UserInfo.FLAG_PRIMARY`, `FLAG_ADMIN`, `FLAG_INITIALIZED`, `FLAG_FULL`, `FLAG_SYSTEM`, `FLAG_MAIN`.
const FLAGS: i32 = 0x1 | 0x2 | 0x10 | 0x400 | 0x800 | 0x4000;

/// `UserInfo` of the user.
pub(crate) fn info(env: &Env) -> Result<Ref, Thrown> {
    let (name, kind) = (env.new_string("Owner")?, env.new_string("android.os.usertype.full.SYSTEM")?);
    let text = "(ILjava/lang/String;Ljava/lang/String;ILjava/lang/String;)V";
    env.new_object("android/content/pm/UserInfo", text, (0, name, Ref::NULL, FLAGS, kind))
}

/// `UserProperties` as an app without rights over users gets them. The others throw `SecurityException` in the app.
fn properties(env: &Env) -> Result<Ref, Thrown> {
    const CLASS: &str = "android/content/pm/UserProperties";
    let builder = env.new_object("android/content/pm/UserProperties$Builder", "()V", ())?;
    let usual: Ref = env.call(builder, "build", "()Landroid/content/pm/UserProperties;", ())?;
    // Only an object with usual values behind it can be copied.
    let own = env.new_object(CLASS, "(Landroid/content/pm/UserProperties;)V", (usual,))?;
    let (all_fields, may_manage, may_ask) = (false, false, false);
    let text = "(Landroid/content/pm/UserProperties;ZZZ)V";
    env.new_object(CLASS, text, (own, all_fields, may_manage, may_ask))
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let users = |_: &(), env: &Env| java::list(env, [()], |()| info(env));
    let ids = |_: &(), env: &Env| env.new_array_from(&[0i32]);
    let empty = |_: &(), env: &Env| env.new_object("android/os/Bundle", "()V", ());
    context
        .service(())
        .method("isQuietModeEnabled", |_: &(), _: &Env| false)
        .method("getUserInfo", |_: &(), env: &Env| info(env))
        .method("getPrimaryUser", |_: &(), env: &Env| info(env))
        .method("getUserPropertiesCopy", |_: &(), env: &Env| properties(env))
        .method("getUsers", users)
        .method("getProfiles", users)
        .method("getProfileIds", ids)
        .method("getProfileType", |_: &(), _: &Env| "")
        .method("getUserHandle", |_: &(), _: &Env| 0)
        .method("getUserSerialNumber", |_: &(), _: &Env| 0)
        .method("isUserUnlocked", |_: &(), _: &Env| true)
        .method("isUserRunning", |_: &(), _: &Env| true)
        .method("isUserUnlockingOrUnlocked", |_: &(), _: &Env| true)
        .method("isUserForeground", |_: &(), _: &Env| true)
        .method("isUserVisible", |_: &(), _: &Env| true)
        .method("getUserUnlockRealtime", |_: &(), _: &Env| 1i64)
        .method("getUserStartRealtime", |_: &(), _: &Env| 1i64)
        .method("getMainUserId", |_: &(), _: &Env| 0)
        .method("getProfileParent", |_: &(), _: &Env| Ref::NULL)
        .method("isHeadlessSystemUserMode", |_: &(), _: &Env| false)
        .method("getUserRestrictions", empty)
        .method("getApplicationRestrictions", empty)
        .method("getApplicationRestrictionsForUser", empty)
        .method("isAdminUser", |_: &(), _: &Env| true)
        .method("hasUserRestriction", |_: &(), _: &Env| false)
        .build(env)
}
