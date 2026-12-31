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

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let users = |_: &(), env: &Env| java::list(env, [()], |()| info(env));
    let ids = |_: &(), env: &Env| env.new_array_from(&[0i32]);
    let empty = |_: &(), env: &Env| env.new_object("android/os/Bundle", "()V", ());
    context
        .service(())
        .method("isQuietModeEnabled", |_: &(), _: &Env| false)
        .method("getUserInfo", |_: &(), env: &Env| info(env))
        .method("getPrimaryUser", |_: &(), env: &Env| info(env))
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
