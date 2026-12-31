//! Do not disturb: what an app may still show and play while a person wants quiet. An app needs the permission of that person
//! to change it, which it asks for in the settings.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::activity::broadcasts::{broadcasts, exist};
use super::provider::settings;
use crate::java;
use crate::session::{Session, session};

pub(crate) const PERMISSION: &str = "android.permission.ACCESS_NOTIFICATION_POLICY";
const FILE: &str = "disturb.json";
const RULE: &str = "android/app/AutomaticZenRule";
const POLICY: &str = "android/app/NotificationManager$Policy";
/// Calls from people with a star and those who call again, alarms, media, and conversations that a person has marked.
const USUAL_POLICY: [i32; 6] = [1 << 3 | 1 << 4 | 1 << 5 | 1 << 6 | 1 << 8, 2, 2, 0, -1, 2];
/// More rules of one app are a fault.
const MOST_RULES: usize = 100;

/// `Settings.Global.ZEN_MODE_*`. Its numbers have another order than those of `INTERRUPTION_FILTER_*`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Quiet {
    #[default]
    Off,
    /// Only what the policy names.
    Priority,
    Alarms,
    Total,
}

impl Quiet {
    fn mode(self) -> i32 {
        match self {
            Quiet::Off => 0,
            Quiet::Priority => 1,
            Quiet::Total => 2,
            Quiet::Alarms => 3,
        }
    }

    fn of_filter(filter: i32) -> Option<Self> {
        Some(match filter {
            1 => Quiet::Off,
            2 => Quiet::Priority,
            3 => Quiet::Total,
            4 => Quiet::Alarms,
            _ => return None,
        })
    }

    /// The more quiet one of two.
    fn and(self, other: Self) -> Self {
        let rank = |q: Self| match q {
            Quiet::Off => 0,
            Quiet::Priority => 1,
            Quiet::Alarms => 2,
            Quiet::Total => 3,
        };
        if rank(other) > rank(self) { other } else { self }
    }
}

/// A rule by which it becomes quiet, such as each night. The app says when it applies.
#[derive(Clone, Serialize, Deserialize)]
struct Rule {
    id: String,
    /// `AutomaticZenRule` as a parcel.
    rule: Vec<u8>,
    quiet: Quiet,
    enabled: bool,
    applies: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    /// What was chosen by hand.
    quiet: Quiet,
    /// `NotificationManager.Policy` as a parcel.
    policy: Option<Vec<u8>>,
    rules: Vec<Rule>,
    /// If the person lets the app change all this.
    is_allowed: bool,
}

impl State {
    fn now(&self) -> Quiet {
        self.rules.iter().filter(|r| r.enabled && r.applies).fold(self.quiet, |q, r| q.and(r.quiet))
    }
}

pub(crate) struct Disturb {
    file: PathBuf,
    state: Mutex<State>,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Disturb>>);

pub(crate) fn disturb(env: &Env) -> Arc<Disturb> {
    let make = || {
        let file = session(env).options.profile.join(FILE);
        let text = std::fs::read(&file).unwrap_or_default();
        // A damaged file makes the device as loud as a new one.
        Arc::new(Disturb { file, state: Mutex::new(serde_json::from_slice(&text).unwrap_or_default()) })
    };
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

fn tell(env: &Env, what: &str) -> Result<(), Thrown> {
    if !exist(env.vm()) {
        return Ok(());
    }
    broadcasts(env).send_system(env, &format!("android.app.action.{what}"), |_| Ok(()))
}

impl Disturb {
    /// Changes the state, saves it, and tells everybody when it is another kind of quiet.
    fn change<R>(&self, env: &Env, change: impl FnOnce(&mut State) -> R) -> Result<R, Thrown> {
        let (result, before, now) = {
            let mut state = self.state.lock();
            let before = state.now();
            let result = change(&mut state);
            // A profile that cannot be written loses this only at its next start.
            if let Ok(text) = serde_json::to_vec(&*state) {
                let _ = std::fs::write(&self.file, text);
            }
            (result, before, state.now())
        };
        if before != now {
            if let Some(settings) = settings::of(env.vm()) {
                settings.set("global", "zen_mode", Some(&now.mode().to_string()));
                settings::changed(env, "global", "zen_mode")?;
            }
            tell(env, "INTERRUPTION_FILTER_CHANGED")?;
        }
        Ok(result)
    }

    pub fn is_allowed(&self) -> bool {
        self.state.lock().is_allowed
    }

    pub fn allow(&self, env: &Env, on: bool) -> Result<(), Thrown> {
        if self.change(env, |state| std::mem::replace(&mut state.is_allowed, on))? == on {
            return Ok(());
        }
        tell(env, "NOTIFICATION_POLICY_ACCESS_GRANTED_CHANGED")
    }

    fn check(&self, env: &Env) -> Result<(), Thrown> {
        if self.is_allowed() || session(env).may("android.permission.MANAGE_NOTIFICATIONS") {
            return Ok(());
        }
        Err(env.throw("java/lang/SecurityException", "Notification policy access denied"))
    }

    /// Refuses to switch all sound off or on without the permission for it, as `AudioManager.setRingerMode` would.
    pub fn check_ringer(&self, env: &Env, silent: bool, was_silent: bool) -> Result<(), Thrown> {
        const ANDROID_7: i32 = 24;
        if silent == was_silent || self.is_allowed() || session(env).app.manifest.target_sdk < ANDROID_7 {
            return Ok(());
        }
        Err(env.throw("java/lang/SecurityException", "Not allowed to change Do Not Disturb state"))
    }

    pub fn mode(&self) -> i32 {
        self.state.lock().now().mode()
    }

    pub fn set_filter(&self, env: &Env, filter: i32) -> Result<(), Thrown> {
        self.check(env)?;
        let Some(quiet) = Quiet::of_filter(filter) else {
            return Err(env.throw_argument(&format!("Invalid filter: {filter}")));
        };
        self.change(env, |state| state.quiet = quiet)
    }

    /// `NotificationManager.Policy`, if the app may see it.
    pub fn policy(&self, env: &Env, checks: bool) -> Result<Ref, Thrown> {
        if checks {
            self.check(env)?;
        }
        let kept = self.state.lock().policy.clone();
        match kept {
            Some(bytes) => java::from_parcel(env, POLICY, &bytes),
            None => {
                let [what, calls, messages, effects, state, talks] = USUAL_POLICY;
                env.new_object(POLICY, "(IIIIII)V", (what, calls, messages, effects, state, talks))
            }
        }
    }

    pub fn set_policy(&self, env: &Env, policy: Ref) -> Result<(), Thrown> {
        self.check(env)?;
        let new = java::to_parcel(env, policy)?;
        let old = self.change(env, |state| state.policy.replace(new.clone()))?;
        if old.as_ref() == Some(&new) { Ok(()) } else { tell(env, "NOTIFICATION_POLICY_CHANGED") }
    }

    /// What a rule says about itself.
    fn read(&self, env: &Env, rule: Ref) -> Result<(Vec<u8>, Quiet, bool), Thrown> {
        let missing = |what: &str| env.throw("java/lang/NullPointerException", &format!("{what} is null"));
        if rule.is_null() {
            return Err(missing("automaticZenRule"));
        }
        for (method, what) in [("getName", "Name"), ("getConditionId", "ConditionId")] {
            let types = if method == "getName" { "()Ljava/lang/String;" } else { "()Landroid/net/Uri;" };
            if env.call::<Ref>(rule, method, types, ())?.is_null() {
                return Err(missing(what));
            }
        }
        let component = "()Landroid/content/ComponentName;";
        if env.call::<Ref>(rule, "getOwner", component, ())?.is_null()
            && env.call::<Ref>(rule, "getConfigurationActivity", component, ())?.is_null()
        {
            let text = "Rule must have a conditionproviderservice and/or configuration activity";
            return Err(env.throw("java/lang/NullPointerException", text));
        }
        let filter: i32 = env.call(rule, "getInterruptionFilter", "()I", ())?;
        let quiet = Quiet::of_filter(filter).unwrap_or(Quiet::Priority);
        Ok((java::to_parcel(env, rule)?, quiet, env.call(rule, "isEnabled", "()Z", ())?))
    }

    pub fn add_rule(&self, env: &Env, rule: Ref) -> Result<String, Thrown> {
        self.check(env)?;
        let (rule, quiet, enabled) = self.read(env, rule)?;
        if self.state.lock().rules.len() >= MOST_RULES {
            return Err(env.throw_argument("Rule instance limit exceeded"));
        }
        let mut bytes = [0; 16];
        env.vm().os().getrandom(&mut bytes);
        let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let new = Rule { id: id.clone(), rule, quiet, enabled, applies: false };
        self.change(env, |state| state.rules.push(new))?;
        Ok(id)
    }

    pub fn update_rule(&self, env: &Env, id: &str, rule: Ref) -> Result<bool, Thrown> {
        self.check(env)?;
        let (rule, quiet, enabled) = self.read(env, rule)?;
        let done = self.change(env, |state| {
            let Some(own) = state.rules.iter_mut().find(|r| r.id == id) else { return false };
            let applies = own.applies && enabled;
            *own = Rule { id: id.to_owned(), rule, quiet, enabled, applies };
            true
        })?;
        if done {
            return Ok(true);
        }
        let text = "Cannot update rules not owned by your condition provider";
        Err(env.throw("java/lang/SecurityException", text))
    }

    /// Removes one rule, or all of them.
    pub fn remove_rules(&self, env: &Env, id: Option<&str>) -> Result<bool, Thrown> {
        self.check(env)?;
        self.change(env, |state| {
            let before = state.rules.len();
            state.rules.retain(|r| id.is_some_and(|id| r.id != id));
            before != state.rules.len()
        })
    }

    /// The app says if a rule applies now, with a `Condition`.
    pub fn set_applies(&self, env: &Env, id: &str, condition: Ref) -> Result<(), Thrown> {
        self.check(env)?;
        // `Condition.STATE_TRUE`.
        let applies = !condition.is_null() && env.field::<i32>(condition, "state")? == 1;
        self.change(env, |state| {
            state.rules.iter_mut().filter(|r| r.id == id).for_each(|r| r.applies = applies);
        })
    }

    pub fn rule(&self, env: &Env, id: &str) -> Result<Ref, Thrown> {
        self.check(env)?;
        let kept = self.state.lock().rules.iter().find(|r| r.id == id).map(|r| r.rule.clone());
        kept.map_or(Ok(Ref::NULL), |bytes| java::from_parcel(env, RULE, &bytes))
    }

    /// `ZenModeConfig.ZenRule` of all rules.
    pub fn rules(&self, env: &Env) -> Result<Ref, Thrown> {
        self.check(env)?;
        let all = self.state.lock().rules.clone();
        let package = session(env).app.package().to_owned();
        java::list(env, all, |rule| {
            let from = java::from_parcel(env, RULE, &rule.rule)?;
            let out = env.new_object("android/service/notification/ZenModeConfig$ZenRule", "()V", ())?;
            let get = |method: &str, types: &str| env.call::<Ref>(from, method, types, ());
            env.set_field(out, "enabled", rule.enabled)?;
            env.set_field(out, "name", get("getName", "()Ljava/lang/String;")?)?;
            env.set_field(out, "zenMode", rule.quiet.mode())?;
            env.set_field(out, "conditionId", get("getConditionId", "()Landroid/net/Uri;")?)?;
            let component = "()Landroid/content/ComponentName;";
            env.set_field(out, "component", get("getOwner", component)?)?;
            env.set_field(out, "configurationActivity", get("getConfigurationActivity", component)?)?;
            let policy = get("getZenPolicy", "()Landroid/service/notification/ZenPolicy;")?;
            env.set_field(out, "zenPolicy", policy)?;
            env.set_field(out, "creationTime", env.call::<i64>(from, "getCreationTime", "()J", ())?)?;
            java::set_text(env, out, "id", Some(&rule.id))?;
            java::set_text(env, out, "pkg", Some(&package))?;
            Ok(out)
        })
    }
}

/// `cmd notification` with these words.
pub(crate) fn command(env: &Env, words: &[String]) -> Result<String, Thrown> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let is_own = |package: &str| {
        session(env).packages().iter().any(|app| app.package() == package)
    };
    match words[..] {
        [what @ ("allow_dnd" | "disallow_dnd"), package, ..] if is_own(package) => {
            disturb(env).allow(env, what == "allow_dnd")?;
        }
        ["set_dnd", how, ..] => {
            let quiet = match how {
                "none" | "on" => Quiet::Total,
                "priority" => Quiet::Priority,
                "alarms" => Quiet::Alarms,
                "all" | "off" => Quiet::Off,
                _ => return Err(env.throw_argument(&format!("Unknown filter: {how}"))),
            };
            disturb(env).change(env, |state| state.quiet = quiet)?;
        }
        _ => {}
    }
    Ok(String::new())
}

/// If the app wants to change how quiet the device is.
pub(crate) fn is_wanted(session: &Session) -> bool {
    session.app.manifest.permissions.iter().any(|p| p.name == PERMISSION)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_most_quiet_one_counts() {
        let rule = |quiet, applies| Rule { id: String::new(), rule: Vec::new(), quiet, enabled: true, applies };
        let mut state = State::default();
        assert_eq!(state.now(), Quiet::Off);
        state.rules = vec![rule(Quiet::Priority, true), rule(Quiet::Total, false)];
        assert_eq!(state.now().mode(), 1);
        state.rules[1].applies = true;
        assert_eq!(state.now().mode(), 2);
        state.rules[1].enabled = false;
        state.quiet = Quiet::Alarms;
        assert_eq!(state.now().mode(), 3);
        assert_eq!([1, 2, 3, 4].map(|f| Quiet::of_filter(f).unwrap().mode()), [0, 1, 2, 3]);
        assert_eq!(Quiet::of_filter(0), None);
    }
}
