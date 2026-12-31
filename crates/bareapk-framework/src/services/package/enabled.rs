//! Which packages and parts of them are switched on.

use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown};

use super::{Packages, component_name, platform};
use crate::app::InstalledApp;
use crate::java;
use crate::services::activity::broadcasts;
use crate::services::provider::Uri;
use crate::services::widgets;

const PERMISSION: &str = "android.permission.CHANGE_COMPONENT_ENABLED_STATE";
/// `PackageManager.DONT_KILL_APP`.
const DONT_KILL_APP: i32 = 1;
/// The name that stands for a whole package among its classes.
const WHOLE: &str = "";

impl Packages {
    /// A package that the app may switch.
    fn switchable(&self, env: &Env, package: &str) -> Result<Arc<InstalledApp>, Thrown> {
        if let Some(app) = self.session.package(package) {
            return Ok(app);
        }
        if platform::uid(package).is_some() || !self.session.may(PERMISSION) {
            let text = format!("Attempt to change component state of {package}: it needs {PERMISSION}");
            return Err(env.throw("java/lang/SecurityException", &text));
        }
        Err(env.throw_argument(&format!("Unknown package: {package}")))
    }

    /// `PackageManager.COMPONENT_ENABLED_STATE_*`. 0 stands for what the manifest says.
    pub(super) fn enabled(&self, env: &Env, name: Ref) -> Result<i32, Thrown> {
        let Some((package, class)) = component_name(env, name)? else { return Ok(0) };
        match self.session.package(&package) {
            Some(app) => Ok(app.switch(&class)),
            None if platform::uid(&package).is_some() => Ok(0),
            None => Err(env.throw_argument(&format!("Unknown component: {package}/{class}"))),
        }
    }

    pub(super) fn set_enabled(&self, env: &Env, name: Ref, state: i32) -> Result<(), Thrown> {
        let Some((package, class)) = component_name(env, name)? else { return Ok(()) };
        let app = self.switchable(env, &package)?;
        if !app.manifest.components().any(|c| c.name == class) {
            let text = format!("Component class {class} does not exist in {package}");
            return Err(env.throw_argument(&text));
        }
        let old = app.switch(&class);
        app.set_switch(class.clone(), state);
        if old == state {
            return Ok(());
        }
        if package == self.session.app.package() {
            let is_on = app.manifest.components().any(|c| c.name == class && app.is_enabled(c));
            widgets::switched(env, &class, is_on)?;
        }
        changed(env, &package, &class)
    }

    pub(super) fn whole_enabled(&self, env: &Env, package: String) -> Result<i32, Thrown> {
        match self.session.package(&package) {
            Some(app) => Ok(app.switch(WHOLE)),
            None if platform::uid(&package).is_some() => Ok(0),
            None => Err(env.throw_argument(&format!("Unknown package: {package}"))),
        }
    }

    pub(super) fn set_whole_enabled(&self, env: &Env, package: String, state: i32) -> Result<(), Thrown> {
        let app = self.switchable(env, &package)?;
        let old = app.switch(WHOLE);
        app.set_switch(WHOLE.to_owned(), state);
        if old == state { Ok(()) } else { changed(env, &package, &package) }
    }

    /// Switches several at once, or none of them when the list contradicts itself.
    pub(super) fn set_all_enabled(&self, env: &Env, list: Ref) -> Result<(), Thrown> {
        let mut seen: Vec<(String, String, i32)> = Vec::new();
        java::for_each(env, list, |one| {
            let flags: i32 = env.call(one, "getEnabledFlags", "()I", ())?;
            let Some((package, class)) = component_name(env, named(env, one)?)? else { return Ok(()) };
            if seen.iter().any(|(p, c, _)| *p == package && *c == class) {
                return Err(env.throw_argument(&format!("The component {package}/{class} is duplicated")));
            }
            if seen.iter().any(|(p, _, f)| *p == package && (f ^ flags) & DONT_KILL_APP != 0) {
                let text = "A conflict of the DONT_KILL_APP flag between components in the package ";
                return Err(env.throw_argument(&format!("{text}{package}")));
            }
            seen.push((package, class, flags));
            Ok(())
        })?;
        java::for_each(env, list, |one| {
            self.set_enabled(env, named(env, one)?, env.call(one, "getEnabledState", "()I", ())?)
        })
    }
}

/// Tells others, such as home screens, that a part of a package was switched. The whole package has its own name as `part`.
fn changed(env: &Env, package: &str, part: &str) -> Result<(), Thrown> {
    if !broadcasts::exist(env.vm()) {
        return Ok(());
    }
    broadcasts::broadcasts(env).send_system(env, "android.intent.action.PACKAGE_CHANGED", |intent| {
        let types = "(Landroid/net/Uri;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "setData", types, (Uri::object(env, &format!("package:{package}"))?,))?;
        let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
        let one = (env.new_string("android.intent.extra.changed_component_name")?, env.new_string(part)?);
        env.call::<Ref>(intent, "putExtra", types, one)?;
        let types = "(Ljava/lang/String;[Ljava/lang/String;)Landroid/content/Intent;";
        let key = env.new_string("android.intent.extra.changed_component_name_list")?;
        env.call::<Ref>(intent, "putExtra", types, (key, env.new_string_array(&[part])?))?;
        broadcasts::put_int(env, intent, "android.intent.extra.UID", env.vm().os().getuid() as i32)
    })
}

/// The `ComponentName` of a `ComponentEnabledSetting`.
fn named(env: &Env, setting: Ref) -> Result<Ref, Thrown> {
    env.call(setting, "getComponentName", "()Landroid/content/ComponentName;", ())
}
