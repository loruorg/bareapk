//! What outlives a page: cookies, stored data, passwords and permissions of servers.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use bareapk_vm::{Env, Kind, Ref, This, Thrown};
use parking_lot::Mutex;

use super::{Web, boolean, give, web};

type W = This<Arc<Web>>;

#[derive(Default)]
pub(crate) struct Stores {
    /// Name and password by server and realm.
    logins: Mutex<HashMap<(String, String), (String, String)>>,
    /// Certificates that the app wants to use all the same, until the process ends.
    trusted: Mutex<HashSet<String>>,
    positions: Mutex<BTreeMap<String, bool>>,
    refuses_cookies: AtomicBool,
    file_cookies: AtomicBool,
}

impl Stores {
    pub fn set_login(&self, host: String, realm: String, name: String, word: String) {
        self.logins.lock().insert((host, realm), (name, word));
    }

    pub fn trusts(&self, key: &str) -> bool {
        self.trusted.lock().contains(key)
    }

    pub fn trust(&self, key: String) {
        self.trusted.lock().insert(key);
    }

    pub fn forget_certificates(&self) {
        self.trusted.lock().clear();
    }

    pub fn position_allowed(&self, origin: &str) -> Option<bool> {
        self.positions.lock().get(origin).copied()
    }

    pub fn allow_position(&self, origin: String, allow: bool) {
        self.positions.lock().insert(origin, allow);
    }
}

pub(super) fn login(env: &Env, web: &Web, host: &str, realm: &str) -> Result<Ref, Thrown> {
    match web.stores.logins.lock().get(&(host.to_owned(), realm.to_owned())) {
        Some((name, word)) => env.new_string_array(&[name, word]),
        None => Ok(Ref::NULL),
    }
}

/// The one object of a class for the whole process, made when it is first needed.
fn single(env: &Env, name: &'static str, kind: impl FnOnce() -> Kind<Arc<Web>>) -> Result<Ref, Thrown> {
    #[derive(Default)]
    struct Made(Mutex<HashMap<&'static str, Arc<bareapk_vm::Global>>>);
    let made = env.vm().extension::<Made>();
    if let Some(known) = made.0.lock().get(name) {
        return Ok(known.get(env));
    }
    Kind::ensure(env, name, kind)?;
    let object = env.new_of_kind(name, "()V", (), web(env))?;
    // Another thread may have made one meanwhile, and all callers get the same.
    let kept = made.0.lock().entry(name).or_insert_with(|| Arc::new(env.global(object))).clone();
    Ok(kept.get(env))
}

pub(super) fn cookie_manager(env: &Env) -> Result<Ref, Thrown> {
    const CLASS: &str = "com/bareapk/web/CookieManager";
    fn set(w: &W, env: &Env, url: Option<String>, value: Option<String>) -> bool {
        let (Some(url), Some(value)) = (url, value) else { return false };
        env.blocking(|| w.host.set_cookie(&url, &value))
    }
    fn get(w: &W, env: &Env, url: Option<String>) -> Option<String> {
        env.blocking(|| {
            w.host.read_cookies();
            w.host.cookies().get(&url?)
        })
    }
    fn clear(w: &W, env: &Env, only_of_session: bool) -> bool {
        env.blocking(|| w.host.clear_cookies(only_of_session))
    }
    fn has(w: &W, env: &Env) -> bool {
        env.blocking(|| {
            w.host.read_cookies();
            !w.host.cookies().is_empty()
        })
    }
    single(env, CLASS, || {
        Kind::new(CLASS, "android/webkit/CookieManager", &[])
            .method("setAcceptCookie", |w: &W, _: &Env, on: bool| {
                w.stores.refuses_cookies.store(!on, Ordering::Relaxed);
            })
            .method("acceptCookie", |w: &W, _: &Env| !w.stores.refuses_cookies.load(Ordering::Relaxed))
            .method("setAcceptThirdPartyCookies", |_: &W, env: &Env, view: Ref, on: bool| {
                let settings: Ref = env.call(view, "getSettings", "()Landroid/webkit/WebSettings;", ())?;
                env.call::<()>(settings, "setAcceptThirdPartyCookies", "(Z)V", (on,))
            })
            .method("acceptThirdPartyCookies", |_: &W, env: &Env, view: Ref| {
                let settings: Ref = env.call(view, "getSettings", "()Landroid/webkit/WebSettings;", ())?;
                env.call::<bool>(settings, "getAcceptThirdPartyCookies", "()Z", ())
            })
            .method("setCookie", |w: &W, env: &Env, url: Option<String>, value: Option<String>, done: Ref| {
                let is_set = set(w, env, url, value);
                give(env, done, boolean(env, is_set)?)
            })
            .method("setCookie", |w: &W, env: &Env, url: Option<String>, value: Option<String>| {
                set(w, env, url, value);
            })
            .method("getCookie", |w: &W, env: &Env, url: Option<String>, _: bool| get(w, env, url))
            .method("getCookie", |w: &W, env: &Env, url: Option<String>| get(w, env, url))
            .method("removeSessionCookie", |w: &W, env: &Env| {
                clear(w, env, true);
            })
            .method("removeSessionCookies", |w: &W, env: &Env, done: Ref| {
                let had = clear(w, env, true);
                give(env, done, boolean(env, had)?)
            })
            .method("removeAllCookie", |w: &W, env: &Env| {
                clear(w, env, false);
            })
            .method("removeAllCookies", |w: &W, env: &Env, done: Ref| {
                let had = clear(w, env, false);
                give(env, done, boolean(env, had)?)
            })
            .method("hasCookies", |w: &W, env: &Env, _: bool| has(w, env))
            .method("hasCookies", has)
            .method("removeExpiredCookie", |w: &W, _: &Env| w.host.cookies().remove_expired())
            .method("flush", |w: &W, env: &Env| {
                env.blocking(|| {
                    w.host.read_cookies();
                    // A profile that cannot be written loses them at the end.
                    let _ = w.host.cookies().save();
                });
            })
            .method("allowFileSchemeCookiesImpl", |w: &W, _: &Env| {
                w.stores.file_cookies.load(Ordering::Relaxed)
            })
            .method("setAcceptFileSchemeCookiesImpl", |w: &W, _: &Env, on: bool| {
                w.stores.file_cookies.store(on, Ordering::Relaxed);
            })
    })
}

pub(super) fn storage(env: &Env) -> Result<Ref, Thrown> {
    const CLASS: &str = "com/bareapk/web/WebStorage";
    let zero = |env: &Env, done: Ref| -> Result<(), Thrown> {
        let zero = env.call_static("java/lang/Long", "valueOf", "(J)Ljava/lang/Long;", (0i64,))?;
        give(env, done, zero)
    };
    single(env, CLASS, || {
        Kind::new(CLASS, "android/webkit/WebStorage", &[])
            .method("getOrigins", |_: &W, env: &Env, done: Ref| {
                give(env, done, env.new_object("java/util/HashMap", "()V", ())?)
            })
            .method("getUsageForOrigin", move |_: &W, env: &Env, _: Ref, done: Ref| zero(env, done))
            .method("getQuotaForOrigin", move |_: &W, env: &Env, _: Ref, done: Ref| zero(env, done))
            .method("setQuotaForOrigin", |_: &W, _: &Env, _: Ref, _: i64| {})
            .method("deleteOrigin", |w: &W, _: &Env, origin: Option<String>| {
                w.host.clear_storage(origin.as_deref());
            })
            .method("deleteAllData", |w: &W, _: &Env| w.host.clear_storage(None))
    })
}

pub(super) fn database(env: &Env) -> Result<Ref, Thrown> {
    const CLASS: &str = "com/bareapk/web/WebViewDatabase";
    single(env, CLASS, || {
        Kind::new(CLASS, "android/webkit/WebViewDatabase", &[])
            .method("hasUsernamePassword", |_: &W, _: &Env| false)
            .method("clearUsernamePassword", |_: &W, _: &Env| {})
            .method("hasHttpAuthUsernamePassword", |w: &W, _: &Env| !w.stores.logins.lock().is_empty())
            .method("clearHttpAuthUsernamePassword", |w: &W, _: &Env| w.stores.logins.lock().clear())
            .method(
                "setHttpAuthUsernamePassword",
                |w: &W, _: &Env, host: String, realm: String, name: String, word: String| {
                    w.stores.set_login(host, realm, name, word);
                },
            )
            .method("getHttpAuthUsernamePassword", |w: &W, env: &Env, host: String, realm: String| {
                login(env, w, &host, &realm)
            })
            .method("hasFormData", |_: &W, _: &Env| false)
            .method("clearFormData", |_: &W, _: &Env| {})
    })
}

pub(super) fn positions(env: &Env) -> Result<Ref, Thrown> {
    const CLASS: &str = "com/bareapk/web/GeolocationPermissions";
    single(env, CLASS, || {
        Kind::new(CLASS, "android/webkit/GeolocationPermissions", &[])
            .method("getOrigins", |w: &W, env: &Env, done: Ref| {
                let set = env.new_object("java/util/HashSet", "()V", ())?;
                let origins: Vec<String> = w.stores.positions.lock().keys().cloned().collect();
                for origin in origins {
                    env.call::<bool>(set, "add", "(Ljava/lang/Object;)Z", (env.new_string(&origin)?,))?;
                }
                give(env, done, set)
            })
            .method("getAllowed", |w: &W, env: &Env, origin: String, done: Ref| {
                let allowed = w.stores.position_allowed(&origin).unwrap_or_default();
                give(env, done, boolean(env, allowed)?)
            })
            .method("allow", |w: &W, _: &Env, origin: String| w.stores.allow_position(origin, true))
            .method("clear", |w: &W, _: &Env, origin: String| {
                w.stores.positions.lock().remove(&origin);
            })
            .method("clearAll", |w: &W, _: &Env| w.stores.positions.lock().clear())
    })
}

/// Settings of service workers. The engine treats them as the pages that they belong to.
#[derive(Default)]
struct WorkerSettings {
    cache: AtomicI32,
    content: AtomicBool,
    file: AtomicBool,
    blocks: AtomicBool,
}

pub(super) fn service_workers(env: &Env) -> Result<Ref, Thrown> {
    const CLASS: &str = "com/bareapk/web/ServiceWorkerController";
    const SETTINGS: &str = "com/bareapk/web/ServiceWorkerWebSettings";
    type S = This<Arc<WorkerSettings>>;
    fn settings(env: &Env) -> Result<Ref, Thrown> {
        let own = env.vm().extension_or(|| WorkerSettings {
            content: AtomicBool::new(true),
            file: AtomicBool::new(true),
            ..WorkerSettings::default()
        });
        Kind::ensure(env, SETTINGS, || {
            let get = |f: &AtomicBool| f.load(Ordering::Relaxed);
            Kind::new(SETTINGS, "android/webkit/ServiceWorkerWebSettings", &[])
                .method("setCacheMode", |s: &S, _: &Env, mode: i32| {
                    s.cache.store(mode + 1, Ordering::Relaxed)
                })
                .method("getCacheMode", |s: &S, _: &Env| s.cache.load(Ordering::Relaxed) - 1)
                .method("setAllowContentAccess", |s: &S, _: &Env, on: bool| {
                    s.content.store(on, Ordering::Relaxed)
                })
                .method("getAllowContentAccess", move |s: &S, _: &Env| get(&s.content))
                .method("setAllowFileAccess", |s: &S, _: &Env, on: bool| s.file.store(on, Ordering::Relaxed))
                .method("getAllowFileAccess", move |s: &S, _: &Env| get(&s.file))
                .method("setBlockNetworkLoads", |s: &S, _: &Env, on: bool| {
                    s.blocks.store(on, Ordering::Relaxed)
                })
                .method("getBlockNetworkLoads", move |s: &S, _: &Env| get(&s.blocks))
        })?;
        env.new_of_kind(SETTINGS, "()V", (), own)
    }
    single(env, CLASS, || {
        Kind::new(CLASS, "android/webkit/ServiceWorkerController", &[])
            .method("getServiceWorkerWebSettings", |_: &W, env: &Env| settings(env))
            .method("setServiceWorkerClient", |_: &W, env: &Env, client: Ref| {
                if !client.is_null() {
                    env.vm().note_missing("android.webkit.ServiceWorkerClient.shouldInterceptRequest");
                }
            })
    })
}

pub(super) fn tracing(env: &Env) -> Result<Ref, Thrown> {
    const CLASS: &str = "com/bareapk/web/TracingController";
    single(env, CLASS, || {
        Kind::new(CLASS, "android/webkit/TracingController", &[])
            .method("isTracing", |_: &W, _: &Env| false)
            .method("stop", |_: &W, _: &Env, _: Ref, _: Ref| false)
    })
}
