//! Open activities on their way from one process to the next.

use bareapk_apk::manifest::ComponentKind::Activity;
use bareapk_vm::{Env, Ref, Thrown};

use super::{ResultTo, Stack, to_bytes};
use crate::java;
use crate::launch::{Open, OpenResult};
use crate::services::package::info;
use crate::system;

impl Stack {
    /// The activities that are open, the lowest first, without those of the system and of the package `without`. They have been
    /// told to save their state.
    pub fn carry_over(&self, env: &Env, without: &str) -> Result<Vec<Open>, Thrown> {
        let mut records = self.records.lock();
        let stays = |package: &str| package != system::PACKAGE && package != without;
        let mut ids = Vec::new();
        let mut all = Vec::new();
        for r in records.list.iter_mut().filter(|r| !r.finishing && stays(&r.package)) {
            let result_to = r.result_to.take().and_then(|to| {
                let at = ids.iter().position(|id| *id == to.id)?;
                Some(OpenResult { at, who: to.who, code: to.code })
            });
            ids.push(r.id);
            all.push((r.intent.clone(), r.saved.take(), result_to));
        }
        // Java code runs from here on, and it can ask for the list.
        drop(records);
        let mut out = Vec::new();
        for (intent, saved, result_to) in all {
            let saved = saved.map(|saved| java::to_parcel(env, saved.get(env))).transpose();
            let saved = saved.unwrap_or_else(|thrown| {
                let why = env.describe(env.catch(thrown));
                self.session
                    .log_error("ActivityManager", &format!("the state of an activity is lost: {why}"));
                None
            });
            out.push(Open { intent: to_bytes(env, intent.get(env))?, saved, result_to });
        }
        Ok(out)
    }

    /// The first activity of the app opens again in the process that follows this one.
    pub fn open_in_next_process(&self, env: &Env) -> Result<(), Thrown> {
        let first = {
            let records = self.records.lock();
            let first = records.list.iter().find(|r| !r.finishing && r.package != system::PACKAGE);
            first.map(|r| (r.id, r.intent.clone()))
        };
        let Some((id, intent)) = first else { return Ok(()) };
        let parcel = to_bytes(env, intent.get(env))?;
        self.with(id, |r| r.parcel = Some(parcel));
        Ok(())
    }

    /// Opens the activities of [`carry_over`](Self::carry_over) again. Only the highest one runs, and those below it start when a
    /// person goes back to them.
    pub fn open_again(&self, env: &Env, open: Vec<Open>) -> Result<(), Thrown> {
        self.together(env, || {
            let mut ids = Vec::new();
            for one in open {
                ids.push(self.add_again(env, one, &ids)?);
            }
            Ok(())
        })
    }

    /// Gives no ID when the app has lost the activity meanwhile.
    fn add_again(&self, env: &Env, one: Open, ids: &[Option<u64>]) -> Result<Option<u64>, Thrown> {
        let intent = java::from_parcel(env, "android/content/Intent", &one.intent)?;
        let name: Ref = env.field(intent, "mComponent")?;
        let package = java::text_field(env, name, "mPackage")?.unwrap_or_default();
        let class = java::text_field(env, name, "mClass")?.unwrap_or_default();
        let Some(app) = self.session.package(&package) else { return Ok(None) };
        let Some(component) = app.component(Activity, &class) else { return Ok(None) };
        let info = info::component(env, &app, component, 0)?;
        let result_to = one.result_to.and_then(|to| {
            let id = ids.get(to.at).copied().flatten()?;
            Some(ResultTo { id, who: to.who, code: to.code })
        });
        let flags = env.field(intent, "mFlags")?;
        self.add(env, intent, info, class, flags, result_to)?;
        let saved = one.saved.map(|saved| java::from_parcel(env, "android/os/Bundle", &saved)).transpose()?;
        let saved = saved.map(|saved| env.global(saved));
        let mut records = self.records.lock();
        Ok(records.list.last_mut().map(|r| {
            r.saved = saved;
            r.id
        }))
    }
}
