//! Somebody outside of the session who looks at the views. Toolkits that paint their widgets by themselves describe them only
//! while there is a service for accessibility, and that costs them time. So the one who looks is such a service for a while.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_vm::{Env, Ref, Thrown};

use super::{Accessibility, FEEDBACK, REPORT_VIEW_IDS, SETTING};
use crate::services::alarm;
use crate::services::provider::settings;

/// The package and the class of the reader. Nothing has these names.
const NAME: [&str; 2] = ["com.bareapk.reader", "com.bareapk.reader.Service"];
const SHORT_NAME: &str = "com.bareapk.reader/.Service";
/// So long after the last look there is no reader any more.
const STAYS: Duration = Duration::from_secs(10);

impl Accessibility {
    /// Somebody looks at the views. With `starts`, some of them want to hear of it before they describe themselves. True if
    /// they hear of it now.
    pub fn look(self: &Arc<Self>, env: &Env, starts: bool) -> Result<bool, Thrown> {
        let was_there = {
            let mut state = self.state.lock();
            let was_there = state.looked.is_some();
            if was_there || starts {
                state.looked = Some(Instant::now());
            }
            was_there
        };
        if was_there || !starts {
            return Ok(false);
        }
        self.reader_changed(env)?;
        self.end_after(env, STAYS);
        Ok(true)
    }

    fn end_after(self: &Arc<Self>, env: &Env, time: Duration) {
        let own = Arc::downgrade(self);
        alarm::after(env, time.as_millis() as i64 + 1, move |env| match own.upgrade() {
            Some(own) => own.end_look(env),
            None => Ok(()),
        });
    }

    fn end_look(self: &Arc<Self>, env: &Env) -> Result<(), Thrown> {
        let left = {
            let mut state = self.state.lock();
            let left =
                state.looked.and_then(|at| STAYS.checked_sub(at.elapsed())).filter(|left| !left.is_zero());
            if left.is_none() {
                state.looked = None;
            }
            left
        };
        match left {
            Some(left) => {
                self.end_after(env, left);
                Ok(())
            }
            None => self.reader_changed(env),
        }
    }

    fn reader_changed(&self, env: &Env) -> Result<(), Thrown> {
        settings::changed(env, "secure", SETTING)?;
        self.tell_state(env)
    }

    /// The setting with the names of the services, as an app reads it. Apps compare it with the list of services, and do not
    /// trust a list with others.
    pub fn with_reader(&self, names: Option<String>) -> Option<String> {
        if self.state.lock().looked.is_none() {
            return names;
        }
        let others = names.filter(|names| !names.is_empty());
        Some(others.map_or_else(|| SHORT_NAME.to_owned(), |others| format!("{others}:{SHORT_NAME}")))
    }

    /// `AccessibilityServiceInfo` of the reader, while there is one. It wants no events.
    pub(super) fn reader(&self, env: &Env) -> Result<Option<Ref>, Thrown> {
        /// `AccessibilityServiceInfo.CAPABILITY_CAN_RETRIEVE_WINDOW_CONTENT`.
        const READS_WINDOWS: i32 = 1;
        if self.state.lock().looked.is_none() {
            return Ok(None);
        }
        let info = env.new_object("android/accessibilityservice/AccessibilityServiceInfo", "()V", ())?;
        let [package, class] = NAME;
        let name = env.new_object(
            "android/content/ComponentName",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            (env.new_string(package)?, env.new_string(class)?),
        )?;
        env.call::<()>(info, "setComponentName", "(Landroid/content/ComponentName;)V", (name,))?;
        env.set_field(info, "feedbackType", FEEDBACK)?;
        env.set_field(info, "flags", REPORT_VIEW_IDS)?;
        env.call::<()>(info, "setCapabilities", "(I)V", (READS_WINDOWS,))?;
        Ok(Some(info))
    }
}
