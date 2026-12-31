//! Services of the app that a person has switched on in the settings of the device. They are in a setting with the names of all
//! of them, as on a phone: an app reads there whether it is allowed, and the shell can change it.

use bareapk_vm::{Env, Thrown};

use super::provider::settings;
use crate::natives::os::looper;
use crate::session::session;

/// The name of the setting in the table `secure`.
#[derive(Clone, Copy)]
pub(crate) struct Switched(pub &'static str);

/// Package and full class name of a component such as `com.example/.Name`.
fn split(name: &str) -> Option<(&str, String)> {
    let (package, class) = name.split_once('/')?;
    let class = if class.starts_with('.') { format!("{package}{class}") } else { class.to_owned() };
    Some((package, class))
}

impl Switched {
    fn value(self, env: &Env) -> String {
        settings::of(env.vm()).and_then(|s| s.get("secure", self.0)).unwrap_or_default()
    }

    /// The class names of those in the app.
    pub fn all(self, env: &Env) -> Vec<String> {
        let (value, session) = (self.value(env), session(env));
        let own = value.split(':').filter_map(split).filter(|(package, _)| *package == session.app.package());
        own.map(|(_, class)| class).collect()
    }

    pub fn has(self, env: &Env, class: &str) -> bool {
        self.all(env).iter().any(|c| c == class)
    }

    /// Switches a class of the app on or off. Those who follow the setting do the rest.
    pub fn set(self, env: &Env, class: &str, on: bool) -> Result<(), Thrown> {
        let (value, session) = (self.value(env), session(env));
        let package = session.app.package();
        if self.has(env, class) == on {
            return Ok(());
        }
        let is_it = |name: &str| split(name).is_some_and(|(p, c)| p == package && c == class);
        let mut names: Vec<String> =
            value.split(':').filter(|n| !n.is_empty() && !is_it(n)).map(str::to_owned).collect();
        if on {
            names.push(format!("{package}/{class}"));
        }
        if let Some(settings) = settings::of(env.vm()) {
            settings.set("secure", self.0, Some(&names.join(":")));
        }
        settings::changed(env, "secure", self.0)
    }
}

/// A setting has another value. Services start and end on the main thread.
pub(super) fn follow(env: &Env, name: &str) {
    let follow = match name {
        super::listeners::SETTING => super::listeners::follow,
        super::accessibility::SETTING => super::accessibility::follow,
        _ => return,
    };
    if let Some(main) = looper::main(env.vm()) {
        main.post(follow);
    }
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn names_can_be_short() {
        assert_eq!(split("com.a/.B"), Some(("com.a", "com.a.B".into())));
        assert_eq!(split("com.a/org.b.C"), Some(("com.a", "org.b.C".into())));
        assert_eq!(split("com.a"), None);
    }
}
