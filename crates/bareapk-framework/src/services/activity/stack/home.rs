//! The home screen: that of the app, if it is one, else the one of the system.

use bareapk_apk::manifest::Component;
use bareapk_vm::{Env, Ref, Thrown};

use super::{FLAG_NEW_TASK, Stack, StartOptions};
use crate::quiet;
use crate::services::package::info;
use crate::services::window;

const HOME: &str = "android.intent.category.HOME";

/// If an activity is a home screen.
pub(super) fn is_home(activity: &Component) -> bool {
    activity.filters.iter().any(|f| f.has_category(HOME))
}

impl Stack {
    /// Shows the home screen: that of the app, if it is one, else the one of the system. That one has a process of its own,
    /// which cannot take the place of the tests of the app, so their activities only go away. A tool sees it, as on a phone.
    pub fn open_home(&self, env: &Env) -> Result<(), Thrown> {
        let action = env.new_string("android.intent.action.MAIN")?;
        let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
        let types = "(Ljava/lang/String;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "addCategory", types, (env.new_string(HOME)?,))?;
        env.call::<Ref>(intent, "addFlags", "(I)Landroid/content/Intent;", (FLAG_NEW_TASK,))?;
        let app = &self.session.app;
        let own = app.manifest.activities.iter().filter(|a| app.is_enabled(a));
        let own = own.into_iter().find(|a| is_home(a));
        let info = match own {
            Some(own) => {
                let names = (env.new_string(app.package())?, env.new_string(&own.name)?);
                let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
                env.call::<Ref>(intent, "setClassName", types, names)?;
                info::component(env, &self.session.app, own, 0)?
            }
            None if self.session.has_tests() && !self.session.is_of_tool() => {
                window::windows(env).leave();
                return self.set_seen(env, false);
            }
            None => crate::system::home(env)?,
        };
        self.start(env, intent, info, StartOptions { request_code: -1, ..StartOptions::default() })?;
        quiet::unseen(env.vm());
        Ok(())
    }
}
