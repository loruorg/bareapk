//! `queryIntentActivityOptions`: what a menu offers for a thing, the activities that the app names first.

use bareapk_apk::manifest::ComponentKind;
use bareapk_vm::{Env, Ref, Thrown};

use super::{Packages, component_name, get};
use crate::java;

/// An activity of the answer: its name and its `ResolveInfo`.
struct Found {
    name: Option<(String, String)>,
    info: Ref,
}

fn found(env: &Env, info: Ref) -> Result<Found, Thrown> {
    let component: Ref =
        env.call(info, "getComponentInfo", "()Landroid/content/pm/ComponentInfo;", ())?;
    let name: Ref = env.call(component, "getComponentName", "()Landroid/content/ComponentName;", ())?;
    Ok(Found { name: component_name(env, name)?, info })
}

fn accepts(env: &Env, info: Ref, action: &str) -> Result<bool, Thrown> {
    match env.field::<Ref>(info, "filter")?.non_null() {
        Some(filter) => env.call(filter, "hasAction", "(Ljava/lang/String;)Z", (env.new_string(action)?,)),
        None => Ok(false),
    }
}

/// The actions that the filter of an activity has.
fn actions(env: &Env, info: Ref) -> Result<Vec<String>, Thrown> {
    let Some(filter) = env.field::<Ref>(info, "filter")?.non_null() else { return Ok(Vec::new()) };
    let count: i32 = env.call(filter, "countActions", "()I", ())?;
    let mut out = Vec::new();
    for n in 0..count {
        out.extend(java::string(env, env.call(filter, "getAction", "(I)Ljava/lang/String;", (n,))?)?);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)] // The Java method has them.
pub(super) fn query(
    p: &Packages,
    env: &Env,
    caller: Ref,
    specifics: Ref,
    types: Ref,
    intent: Ref,
    mime: Option<String>,
    flags: i64,
) -> Result<Ref, Thrown> {
    let all = p.query(env, ComponentKind::Activity, intent, mime, flags | get::RESOLVED_FILTER)?;
    // The collector does not see what the lists of this function hold.
    let alive = env.ref_vec();
    let mut rest = Vec::new();
    java::for_each(env, env.call(all, "getList", "()Ljava/util/List;", ())?, |info| {
        alive.push(info);
        rest.push(found(env, info)?);
        Ok(())
    })?;
    let own_action = java::text_field(env, intent, "mAction")?;

    let mut first = Vec::new();
    if !specifics.is_null() {
        let types = java::strings(env, types)?;
        for (n, wanted) in env.elements::<Ref>(specifics)?.iter().enumerate() {
            if wanted.is_null() {
                continue;
            }
            let mime = types.get(n).filter(|mime| !mime.is_empty()).cloned();
            let info = p.resolve_activity(env, wanted, mime, flags)?;
            if info.is_null() {
                continue;
            }
            alive.push(info);
            env.set_field(info, "specificIndex", n as i32)?;
            let one = found(env, info)?;
            // The app named it for this action, so another activity with the same action would stand there twice.
            let action = java::text_field(env, wanted, "mAction")?.filter(|a| Some(a) != own_action.as_ref());
            let mut kept = Vec::new();
            for other in rest {
                let is_double = other.name == one.name
                    || matches!(&action, Some(action) if accepts(env, other.info, action)?);
                if !is_double {
                    kept.push(other);
                }
            }
            rest = kept;
            first.push(one);
        }
    }

    // Each action that is not the one of the question belongs to the best activity that has it.
    let mut n = 0;
    while n < rest.len() {
        for action in actions(env, rest[n].info)? {
            if Some(&action) == own_action.as_ref() {
                continue;
            }
            let mut later = n + 1;
            while later < rest.len() {
                if accepts(env, rest[later].info, &action)? {
                    rest.remove(later);
                } else {
                    later += 1;
                }
            }
        }
        n += 1;
    }
    let caller = component_name(env, caller)?;
    let shown = first.into_iter().chain(rest).filter(|one| caller.is_none() || one.name != caller);
    let list = java::list(env, shown, |one| {
        if flags & get::RESOLVED_FILTER == 0 {
            env.set_field(one.info, "filter", Ref::NULL)?;
        }
        Ok(one.info)
    })?;
    java::slice(env, list)
}
