//! `<property>` elements of the manifest, by which an app tells libraries and the system what it can do.

use bareapk_apk::manifest::{Component, ComponentKind, MetaData};
use bareapk_apk::res::kind;
use bareapk_vm::{Env, Ref, Thrown};

use super::Packages;
use crate::java;

/// `PackageManager.TYPE_*`: where a property stands.
const OF_ACTIVITY: i32 = 1;
const OF_RECEIVER: i32 = 2;
const OF_SERVICE: i32 = 3;
const OF_PROVIDER: i32 = 4;
const OF_APPLICATION: i32 = 5;

/// `PackageManager.Property`, or null for a kind of value that the platform does not know here.
fn object(env: &Env, one: &MetaData, package: &str, class: Option<&str>) -> Result<Ref, Thrown> {
    const CLASS: &str = "android/content/pm/PackageManager$Property";
    const END: &str = "Ljava/lang/String;Ljava/lang/String;)V";
    let (name, package) = (env.new_string(&one.name)?, env.new_string(package)?);
    let class = java::text(env, class)?;
    let data = one.value.data;
    match (&one.text, one.value.kind) {
        (Some(text), _) => {
            let types = format!("(Ljava/lang/String;Ljava/lang/String;{END}");
            env.new_object(CLASS, &types, (name, env.new_string(text)?, package, class))
        }
        (None, kind::INT_BOOLEAN) => {
            env.new_object(CLASS, &format!("(Ljava/lang/String;Z{END}"), (name, data != 0, package, class))
        }
        (None, kind::FLOAT) => {
            let value = f32::from_bits(data);
            env.new_object(CLASS, &format!("(Ljava/lang/String;F{END}"), (name, value, package, class))
        }
        (None, _) if one.value.is_int() || one.is_resource() => {
            let types = format!("(Ljava/lang/String;IZ{END}");
            env.new_object(CLASS, &types, (name, data as i32, one.is_resource(), package, class))
        }
        _ => Ok(Ref::NULL),
    }
}

/// `getPropertyAsUser`: the property of a component, or that of the whole app without a class.
pub(super) fn get(
    p: &Packages,
    env: &Env,
    name: String,
    package: String,
    class: Option<String>,
) -> Result<Ref, Thrown> {
    let Some(app) = p.session.package(&package) else { return Ok(Ref::NULL) };
    let all = match &class {
        None => Some(&app.manifest.application.properties),
        Some(class) => app.manifest.components().find(|c| c.name == *class).map(|c| &c.properties),
    };
    let found = all.and_then(|all| all.iter().find(|one| one.name == name));
    found.map_or(Ok(Ref::NULL), |one| object(env, one, &package, class.as_deref()))
}

/// `queryProperty`: a property at all places of a kind.
pub(super) fn query(p: &Packages, env: &Env, name: String, place: i32) -> Result<Ref, Thrown> {
    let fits = |c: &&Component| match place {
        OF_ACTIVITY => c.kind == ComponentKind::Activity,
        OF_RECEIVER => c.kind == ComponentKind::Receiver,
        OF_SERVICE => c.kind == ComponentKind::Service,
        OF_PROVIDER => c.kind == ComponentKind::Provider,
        _ => false,
    };
    let list = env.new_object("java/util/ArrayList", "()V", ())?;
    let add = |one: &MetaData, package: &str, class: Option<&str>| {
        let object = object(env, one, package, class)?;
        if object.is_null() { Ok(()) } else { java::add(env, list, object) }
    };
    for app in p.session.packages() {
        let package = app.package();
        if place == OF_APPLICATION {
            for one in app.manifest.application.properties.iter().filter(|one| one.name == name) {
                add(one, package, None)?;
            }
        }
        for component in app.manifest.components().filter(fits) {
            for one in component.properties.iter().filter(|one| one.name == name) {
                add(one, package, Some(&component.name))?;
            }
        }
    }
    java::slice(env, list)
}
