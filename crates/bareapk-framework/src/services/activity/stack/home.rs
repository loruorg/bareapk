//! The home screen: that of the app, if it is one, else the one of the system.

use bareapk_apk::manifest::Component;
use bareapk_vm::{Env, Ref, Thrown};

use super::{FLAG_NEW_TASK, RESULT_CANCELED, Stack, StartOptions};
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
    /// which cannot take the place of tests, so their activities only go away.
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
            None if self.session.tests.is_some() => {
                window::windows(env).leave();
                return self.set_seen(env, false);
            }
            None => crate::system::home(env)?,
        };
        self.start(env, intent, info, StartOptions { request_code: -1, ..StartOptions::default() })?;
        quiet::unseen(env.vm());
        Ok(())
    }

    /// Shows the activities of the app again when the home screen of the system is over them.
    pub fn leave_home(&self, env: &Env) -> Result<(), Thrown> {
        let home = {
            let records = self.records.lock();
            let mut open = records.list.iter().rev().filter(|r| !r.finishing);
            let top = open.next().filter(|r| r.class == crate::system::HOME).map(|r| r.id);
            top.filter(|_| open.next().is_some())
        };
        let Some(home) = home else { return Ok(()) };
        self.finish_id(env, home, RESULT_CANCELED, None, false)?;
        self.settle(env)
    }
}
