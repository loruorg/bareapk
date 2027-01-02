//! The home screen: that of the app, if it is one, else the one of the system.

use bareapk_apk::manifest::Component;
use bareapk_vm::{Env, Ref, Thrown};

use super::{FLAG_NEW_TASK, RESULT_CANCELED, Stack, StartOptions};
use crate::quiet;
use crate::services::package::{self, info};
use crate::services::window;
use crate::system;

const HOME: &str = "android.intent.category.HOME";

/// If an activity is a home screen.
pub(super) fn is_home(activity: &Component) -> bool {
    activity.filters.iter().any(|f| f.has_category(HOME))
}

impl Stack {
    /// The home screen of the app, if it has one.
    pub(super) fn own_home(&self) -> Option<&Component> {
        let app = &self.session.app;
        app.manifest.activities.iter().find(|a| is_home(a) && app.is_enabled(a))
    }

    /// Shows the home screen: that of the app, if it is one, else the one of the system. That one has a process of its own,
    /// which cannot take the place of the tests of the app, so their activities only go away. A tool sees it, as on a phone.
    pub fn open_home(&self, env: &Env) -> Result<(), Thrown> {
        let action = env.new_string("android.intent.action.MAIN")?;
        let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
        let types = "(Ljava/lang/String;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "addCategory", types, (env.new_string(HOME)?,))?;
        env.call::<Ref>(intent, "addFlags", "(I)Landroid/content/Intent;", (FLAG_NEW_TASK,))?;
        let app = &self.session.app;
        let info = match self.own_home() {
            Some(own) => {
                let names = (env.new_string(app.package())?, env.new_string(&own.name)?);
                let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
                env.call::<Ref>(intent, "setClassName", types, names)?;
                info::component(env, &self.session.app, own, 0)?
            }
            None if self.session.has_tests() && !self.session.has_tool() => {
                window::windows(env).leave();
                return self.set_seen(env, false);
            }
            None => system::home(env)?,
        };
        self.start(env, intent, info, StartOptions { request_code: -1, ..StartOptions::default() })?;
        quiet::unseen(env.vm());
        Ok(())
    }

    /// The person goes back from an activity that does not care. It ends itself through `callback`, so its result comes with it.
    /// A home screen stays: behind it is nothing.
    pub fn back(&self, env: &Env, token: Ref, callback: Ref) -> Result<(), Thrown> {
        let is_controlled = self.session.is_controlled();
        let (class, intent) = {
            let records = self.records.lock();
            let open = || records.list.iter().filter(|r| !r.finishing);
            let Some(own) = open().find(|r| r.token.get(env) == token) else { return Ok(()) };
            if is_controlled && own.class == system::HOME {
                return Ok(());
            }
            // The app goes behind the home screen, also when that is below it already.
            let is_alone = open().all(|r| r.id == own.id || is_controlled && r.class == system::HOME);
            (is_alone.then(|| own.class.clone()), own.intent.clone())
        };
        let Some(class) = class else { return env.call(callback, "requestFinish", "()V", ()) };
        let own = self.session.app.manifest.activities.iter().find(|a| a.name == class);
        if own.is_some_and(is_home) {
            return Ok(());
        }
        if !is_controlled {
            // A phone keeps the last activity in memory, and it does not hear that it ends.
            return self.finish(env, token, RESULT_CANCELED, Ref::NULL).map(drop);
        }
        // What the icon of an app opens stays behind the home screen. Another activity ends.
        if package::is_main(env, intent.get(env))? {
            self.open_home(env)
        } else {
            env.call(callback, "requestFinish", "()V", ())
        }
    }
}
