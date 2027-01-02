//! `IRoleManager`: which app is the home screen, the browser, the assistant and the one for text messages or for calls. An app must
//! hold the role for messages before it may write their list, and it asks a person for it.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use bareapk_apk::manifest::{Component, IntentFilter, Manifest};
use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use super::Context;
use super::app_ops::app_ops;
use super::given::Audience;
use super::needs::check;
use super::telephony::has_modem;
use crate::app::InstalledApp;
use crate::java;
use crate::kept;
use crate::phone::packages as listed;
use crate::session::Session;
use crate::system::PACKAGE;

pub(crate) const HOME: &str = "android.app.role.HOME";
pub(crate) const BROWSER: &str = "android.app.role.BROWSER";
pub(crate) const SMS: &str = "android.app.role.SMS";
pub(crate) const ASSISTANT: &str = "android.app.role.ASSISTANT";
/// Only a phone that can call has it.
pub(crate) const DIALER: &str = "android.app.role.DIALER";
const ALL: [&str; 4] = [HOME, BROWSER, SMS, ASSISTANT];
/// File in the profile with the holders that somebody has chosen.
const FILE: &str = "roles.json";

/// What the app for text messages gets with its role, if its manifest asks for it.
const OF_MESSAGES: [&str; 8] = [
    "READ_CONTACTS",
    "READ_PHONE_STATE",
    "READ_SMS",
    "RECEIVE_MMS",
    "RECEIVE_SMS",
    "RECEIVE_WAP_PUSH",
    "SEND_SMS",
    "WRITE_CONTACTS",
];

/// The same for the app for calls.
const OF_CALLS: [&str; 15] = [
    "ADD_VOICEMAIL",
    "CALL_PHONE",
    "CAMERA",
    "GET_ACCOUNTS",
    "READ_CALL_LOG",
    "READ_CONTACTS",
    "READ_PHONE_NUMBERS",
    "READ_PHONE_STATE",
    "READ_SMS",
    "RECEIVE_SMS",
    "RECORD_AUDIO",
    "SEND_SMS",
    "USE_SIP",
    "WRITE_CALL_LOG",
    "WRITE_CONTACTS",
];

pub(crate) struct Roles {
    session: Arc<Session>,
    file: PathBuf,
    chosen: Mutex<BTreeMap<String, String>>,
    /// `IOnRoleHoldersChangedListener`s.
    listeners: Audience,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Roles>>);

pub(crate) fn roles(env: &Env) -> Arc<Roles> {
    let session = crate::session::session(env);
    let path = session.options.profile.join(FILE);
    let make = |file, chosen| {
        Arc::new(Roles { session, file, chosen: Mutex::new(chosen), listeners: Audience::default() })
    };
    kept::slot(&env.vm().extension::<Slot>().0, || path, make).clone()
}

fn any(all: &[Component], fits: impl Fn(&IntentFilter) -> bool) -> bool {
    all.iter().any(|component| component.filters.iter().any(&fits))
}

fn has(list: &[String], name: &str) -> bool {
    list.iter().any(|own| own == name)
}

fn is_home(f: &IntentFilter) -> bool {
    has(&f.actions, "android.intent.action.MAIN") && has(&f.categories, "android.intent.category.HOME")
}

/// One that opens only the pages of some hosts is no browser.
fn is_browser(f: &IntentFilter) -> bool {
    has(&f.actions, "android.intent.action.VIEW")
        && has(&f.categories, "android.intent.category.BROWSABLE")
        && has(&f.schemes, "http")
        && has(&f.schemes, "https")
        && f.authorities.is_empty()
}

/// If it opens the keys of a phone, with a number that is given or without one.
fn opens_keys(f: &IntentFilter, with_number: bool) -> bool {
    let fits = if with_number { has(&f.schemes, "tel") } else { f.schemes.is_empty() };
    fits && has(&f.actions, "android.intent.action.DIAL")
}

/// If an app has the parts that its role needs.
fn fits(m: &Manifest, role: &str) -> bool {
    let acts = |all: &[Component], action: &str| any(all, |f| has(&f.actions, action));
    match role {
        HOME => any(&m.activities, is_home),
        BROWSER => any(&m.activities, is_browser),
        SMS => {
            acts(&m.receivers, "android.provider.Telephony.SMS_DELIVER")
                && acts(&m.receivers, "android.provider.Telephony.WAP_PUSH_DELIVER")
                && acts(&m.services, "android.intent.action.RESPOND_VIA_MESSAGE")
                && any(&m.activities, |f| {
                    has(&f.actions, "android.intent.action.SENDTO") && has(&f.schemes, "smsto")
                })
        }
        DIALER => [false, true].iter().all(|with| any(&m.activities, |f| opens_keys(f, *with))),
        ASSISTANT => {
            acts(&m.activities, "android.intent.action.ASSIST")
                || acts(&m.services, "android.service.voice.VoiceInteractionService")
        }
        _ => false,
    }
}

impl Roles {
    pub fn is_available(&self, role: &str) -> bool {
        ALL.contains(&role) || role == DIALER && has_modem(&self.session.device)
    }

    /// If a package can have a role.
    pub fn is_able(&self, package: &str, role: &str) -> bool {
        self.session.package(package).is_some_and(|app| fits(&app.manifest, role))
    }

    /// The package that has a role. Links and the home key go to an app that can take them, so it has these roles from the
    /// start, and the screens of the system have them otherwise.
    pub fn holder(&self, role: &str) -> Option<String> {
        if !self.is_available(role) {
            return None;
        }
        let chosen = self.chosen.lock().get(role).cloned();
        if let Some(chosen) = chosen.filter(|package| self.is_able(package, role)) {
            return Some(chosen);
        }
        if ![HOME, BROWSER].contains(&role) {
            return self.of_phone(role).map(|app| app.package().to_owned());
        }
        let own = self.session.packages().into_iter().find(|app| fits(&app.manifest, role));
        let other = own.or_else(|| self.of_phone(role));
        Some(other.map_or_else(|| PACKAGE.to_owned(), |app| app.package().to_owned()))
    }

    /// The other app of the phone that has a role from the start.
    fn of_phone(&self, role: &str) -> Option<Arc<InstalledApp>> {
        let wanted = match role {
            HOME => listed::Role::Home,
            BROWSER => listed::Role::Browser,
            SMS => listed::Role::Messages,
            DIALER => listed::Role::Dialer,
            _ => return None,
        };
        let all = listed::all(&self.session);
        all.iter().find(|app| app.listed.as_deref().is_some_and(|listed| listed.role == wanted)).cloned()
    }

    /// Gives a role to a package, or takes it back. False when the package cannot have it.
    pub fn choose(&self, env: &Env, role: &str, package: Option<&str>) -> Result<bool, Thrown> {
        if !self.is_available(role) || package.is_some_and(|package| !self.is_able(package, role)) {
            return Ok(false);
        }
        let before = self.holder(role);
        {
            let mut chosen = self.chosen.lock();
            match package {
                Some(package) => chosen.insert(role.to_owned(), package.to_owned()),
                None => chosen.remove(role),
            };
            kept::write(&self.file, &*chosen);
        }
        let gives: &[&str] = match role {
            SMS => &OF_MESSAGES,
            DIALER => &OF_CALLS,
            _ => &[],
        };
        if let Some(app) = package.and_then(|package| self.session.package(package)) {
            if role == SMS {
                // No permission gives this one.
                app_ops(env).command(env, app.package(), "android:write_sms", Some("allow"))?;
            }
            for name in gives.iter().map(|name| format!("android.permission.{name}")) {
                if app.manifest.permissions.iter().any(|asked| asked.name == name) {
                    app.set_permission(name.clone(), true);
                    super::permission_changed(env, app.package(), &name)?;
                }
            }
        }
        if self.holder(role) != before {
            let role = env.new_string(role)?;
            let types = "(Ljava/lang/String;I)V";
            self.listeners
                .tell(env, |listener| env.call(listener, "onRoleHoldersChanged", types, (role, 0)))?;
        }
        Ok(true)
    }

    /// `cmd role`. Gives the text for the terminal.
    pub fn command(&self, env: &Env, words: &[String]) -> Result<String, Thrown> {
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let done = match words[..] {
            ["get-role-holders", role] => {
                return Ok(self.holder(role).map_or_else(String::new, |package| format!("{package}\n")));
            }
            ["add-role-holder", role, package, ..] => self.choose(env, role, Some(package))?,
            ["remove-role-holder", role, package, ..] => {
                self.holder(role).as_deref() != Some(package) || self.choose(env, role, None)?
            }
            ["clear-role-holders", role, ..] => self.choose(env, role, None)?,
            _ => return Ok(String::new()),
        };
        if done { Ok(String::new()) } else { Err(env.throw_argument("the package cannot have this role")) }
    }
}

/// Tells a caller how its change ended: a `Bundle` for success, and null.
fn tell(env: &Env, callback: Ref, done: bool) -> Result<(), Thrown> {
    if callback.is_null() {
        return Ok(());
    }
    let result = if done { env.new_object("android/os/Bundle", "()V", ())? } else { Ref::NULL };
    env.call(callback, "sendResult", "(Landroid/os/Bundle;)V", (result,))
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type R = Arc<Roles>;
    const MANAGE: &[&str] = &["MANAGE_ROLE_HOLDERS"];
    let add = |r: &R, env: &Env, role: String, package: String, _flags: i32, _user: i32, callback: Ref| {
        check(env, &r.session, MANAGE)?;
        tell(env, callback, r.choose(env, &role, Some(&package))?)
    };
    let holder = |r: &R, env: &Env, role: String| {
        check(env, &r.session, MANAGE)?;
        java::text(env, r.holder(&role).as_deref())
    };
    context
        .service(roles(env))
        .method("isRoleAvailable", |r: &R, _: &Env, role: String| r.is_available(&role))
        .method("isRoleHeld", |r: &R, _: &Env, role: String, package: String| {
            r.holder(&role).is_some_and(|holder| holder == package)
        })
        .method("getRoleHoldersAsUser", |r: &R, env: &Env, role: String| {
            check(env, &r.session, MANAGE)?;
            java::list(env, r.holder(&role), |package| env.new_string(&package))
        })
        .method("getDefaultApplicationAsUser", holder)
        .method("getSmsRoleHolder", |r: &R, env: &Env| java::text(env, r.holder(SMS).as_deref()))
        .method("getBrowserRoleHolder", |r: &R, env: &Env| java::text(env, r.holder(BROWSER).as_deref()))
        .method("addRoleHolderAsUser", add)
        .method("setDefaultApplicationAsUser", add)
        .method(
            "removeRoleHolderAsUser",
            |r: &R, env: &Env, role: String, package: String, _flags: i32, _user: i32, callback: Ref| {
                check(env, &r.session, MANAGE)?;
                let is_holder = r.holder(&role).as_deref() == Some(&*package);
                tell(env, callback, !is_holder || r.choose(env, &role, None)?)
            },
        )
        .method(
            "clearRoleHoldersAsUser",
            |r: &R, env: &Env, role: String, _flags: i32, _user: i32, callback: Ref| {
                check(env, &r.session, MANAGE)?;
                tell(env, callback, r.choose(env, &role, None)?)
            },
        )
        .method("addOnRoleHoldersChangedListenerAsUser", |r: &R, env: &Env, listener: Ref| {
            check(env, &r.session, &["OBSERVE_ROLE_HOLDERS"])?;
            r.listeners.add(env, listener, ())
        })
        .method("removeOnRoleHoldersChangedListenerAsUser", |r: &R, env: &Env, listener: Ref| {
            r.listeners.remove(env, listener);
        })
        .build(env)
}

#[cfg(test)]
mod tests {
    use bareapk_apk::manifest::Authority;

    use super::*;

    #[test]
    fn a_role_needs_its_parts() {
        let filter = |actions: &[&str], categories: &[&str], schemes: &[&str]| IntentFilter {
            actions: actions.iter().map(|a| format!("android.intent.action.{a}")).collect(),
            categories: categories.iter().map(|c| format!("android.intent.category.{c}")).collect(),
            schemes: schemes.iter().map(|s| (*s).to_owned()).collect(),
            ..IntentFilter::default()
        };
        assert!(is_home(&filter(&["MAIN"], &["DEFAULT", "HOME"], &[])));
        assert!(!is_home(&filter(&["MAIN"], &["LAUNCHER"], &[])));
        let mut browser = filter(&["VIEW"], &["DEFAULT", "BROWSABLE"], &["http", "https"]);
        assert!(is_browser(&browser) && !is_browser(&filter(&["VIEW"], &["BROWSABLE"], &["https"])));
        browser.authorities.push(Authority { host: "example.com".into(), port: None });
        assert!(!is_browser(&browser));

        let [plain, number] = [&[][..], &["tel"]].map(|schemes| filter(&["DIAL"], &["DEFAULT"], schemes));
        assert!(opens_keys(&plain, false) && !opens_keys(&plain, true));
        assert!(opens_keys(&number, true) && !opens_keys(&number, false));
    }
}
