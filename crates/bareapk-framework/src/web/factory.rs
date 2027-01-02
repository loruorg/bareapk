//! `WebViewFactory`: how the platform gets its web views, and what belongs to all of them.

use bareapk_control::Phone;
use bareapk_vm::{Env, Kind, Ref, Registry, Thrown};

use super::{Slot, boolean, give, set_debugging, uri, version, view, web};
use crate::java;
use crate::phone::packages::{Role, WEB_VIEW, show, with_role};
use crate::services::package::others;
use crate::session::session;

const FACTORY: &str = "com/android/webview/chromium/Factory";
/// The package that has the web view of a plain Android.
const PACKAGE: &str = "com.android.webview";
/// `Activity.RESULT_OK`.
const OK: i32 = -1;

type W = bareapk_vm::This<()>;

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/webkit/WebViewFactory").replace(
        "getProvider",
        "()Landroid/webkit/WebViewFactoryProvider;",
        provider,
    );
    reg.class("android/webkit/WebView")
        .replace("getCurrentWebViewPackage", "()Landroid/content/pm/PackageInfo;", package)
        .replace("disableWebView", "()V", |_: &Env| {});
}

/// The one provider of the process. It stays in the field where the platform keeps it.
fn provider(env: &Env) -> Result<Ref, Thrown> {
    const OWNER: &str = "android/webkit/WebViewFactory";
    let known: Ref = env.static_field(OWNER, "sProviderInstance")?;
    if !known.is_null() {
        return Ok(known);
    }
    Kind::ensure(env, FACTORY, kind)?;
    let made = env.new_of_kind(FACTORY, "()V", (), ())?;
    env.set_static_field(OWNER, "sProviderInstance", made)?;
    Ok(made)
}

/// The methods for all web views need no page, so they work in each process. The others begin the pages of this one.
fn kind() -> Kind<()> {
    let interfaces =
        ["android/webkit/WebViewFactoryProvider", "android/webkit/WebViewFactoryProvider$Statics"];
    Kind::new(FACTORY, "java/lang/Object", &interfaces)
        .method("getStatics", |w: &W, _: &Env| w.object())
        .method("createWebView", |_: &W, env: &Env, view: Ref, access: Ref| {
            view::create(env, &web(env)?, view, access)
        })
        .method("getCookieManager", |_: &W, env: &Env| super::stores::cookie_manager(env))
        .method("getWebStorage", |_: &W, env: &Env| super::stores::storage(env))
        .method("getWebViewDatabase", |_: &W, env: &Env, _: Ref| super::stores::database(env))
        .method("getWebIconDatabase", |_: &W, env: &Env| super::stores::icons(env))
        .method("getGeolocationPermissions", |_: &W, env: &Env| super::stores::positions(env))
        .method("getServiceWorkerController", |_: &W, env: &Env| super::background::service_workers(env))
        .method("getTracingController", |_: &W, env: &Env| super::stores::tracing(env))
        .method("getTokenBindingService", |_: &W, _: &Env| Ref::NULL)
        .method("getWebViewClassLoader", |_: &W, env: &Env| class_loader(env))
        // The methods for all web views.
        .method("getDefaultUserAgent", |_: &W, env: &Env, _: Ref| user_agent(env))
        .method("findAddress", |_: &W, env: &Env, text: Option<String>| find_address(env, text))
        .method("setWebContentsDebuggingEnabled", |_: &W, env: &Env, on: bool| set_debugging(env.vm(), on))
        .method("freeMemoryForTests", |_: &W, _: &Env| {})
        .method("enableSlowWholeDocumentDraw", |_: &W, _: &Env| {})
        .method("clearClientCertPreferences", |_: &W, env: &Env, done: Ref| {
            if done.is_null() { Ok(()) } else { env.call(done, "run", "()V", ()) }
        })
        // There is no list of dangerous pages on this device.
        .method("initSafeBrowsing", |_: &W, env: &Env, _: Ref, done: Ref| {
            give(env, done, boolean(env, false)?)
        })
        .method("setSafeBrowsingWhitelist", |_: &W, env: &Env, _: Ref, done: Ref| {
            give(env, done, boolean(env, true)?)
        })
        .method("getSafeBrowsingPrivacyPolicyUrl", |_: &W, env: &Env| uri(env, "about:blank"))
        .method("parseFileChooserResult", |_: &W, env: &Env, code: i32, data: Ref| chosen(env, code, data))
}

/// Libraries of apps look for the classes of the engine here.
fn class_loader(env: &Env) -> Result<Ref, Thrown> {
    super::support::prepare(env)?;
    env.call_static("java/lang/ClassLoader", "getSystemClassLoader", "()Ljava/lang/ClassLoader;", ())
}

fn package(env: &Env) -> Result<Ref, Thrown> {
    let version = version(env)?;
    let info = env.new_object("android/content/pm/PackageInfo", "()V", ())?;
    if let Some(app) = with_role(env, Role::WebView) {
        // From now on the app sees the package, as the system of a phone decides it.
        show(env, app.package());
        return others::package_info(env, &app, 0);
    }
    let name = if *session(env).device.phone() == Phone::default() { PACKAGE } else { WEB_VIEW };
    java::set_text(env, info, "packageName", Some(name))?;
    put(env, info, &version)?;
    let app = env.new_object("android/content/pm/ApplicationInfo", "()V", ())?;
    java::set_text(env, app, "packageName", Some(name))?;
    env.set_field(app, "enabled", true)?;
    env.set_field(info, "applicationInfo", app)?;
    Ok(info)
}

/// Gives a `PackageInfo` the version of the browser that shows the pages.
pub(crate) fn put_version(env: &Env, info: Ref) -> Result<(), Thrown> {
    put(env, info, &version(env)?)
}

fn put(env: &Env, info: Ref, version: &str) -> Result<(), Thrown> {
    java::set_text(env, info, "versionName", Some(version))?;
    env.set_field(info, "versionCode", code_of(version))
}

/// As the packages of web views count: the build, three digits of the patch, and two for a phone with both kinds of programs.
fn code_of(version: &str) -> i32 {
    const KIND: i32 = 33;
    let part = |at: usize| version.split('.').nth(at).and_then(|n| n.parse::<i32>().ok()).unwrap_or_default();
    (part(2).min(20_000) * 1000 + part(3).min(999)) * 100 + KIND
}

/// The name of the program that servers get.
pub(super) fn user_agent(env: &Env) -> Result<String, Thrown> {
    let slot = env.vm().extension::<Slot>();
    let web = slot.web.get();
    if let Some(known) = web.and_then(|web| web.agent.get()) {
        return Ok(known.clone());
    }
    let given = session(env).device.phone().web.user_agent.clone();
    let agent = given.map_or_else(|| usual_agent(env), Ok)?;
    Ok(web.map_or(agent.clone(), |web| web.agent.get_or_init(|| agent).clone()))
}

fn usual_agent(env: &Env) -> Result<String, Thrown> {
    let text = |class: &str, name: &str| -> Result<String, Thrown> {
        Ok(java::string(env, env.static_field(class, name)?)?.unwrap_or_default())
    };
    let release = text("android/os/Build$VERSION", "RELEASE")?;
    let (model, id) = (text("android/os/Build", "MODEL")?, text("android/os/Build", "ID")?);
    let version = version(env)?;
    let state = session(env).device.state();
    // Pages take a device for a phone when its short side is below 600 dp.
    let short = state.display.width.min(state.display.height) * 160 / state.display.density.max(1);
    let mobile = if short < 600 { "Mobile " } else { "" };
    Ok(format!(
        "Mozilla/5.0 (Linux; Android {release}; {model} Build/{id}; wv) AppleWebKit/537.36 (KHTML, like Gecko) \
         Version/4.0 Chrome/{version} {mobile}Safari/537.36"
    ))
}

fn find_address(env: &Env, text: Option<String>) -> Result<Ref, Thrown> {
    let text = java::text(env, text.as_deref())?;
    let descriptor = "(Ljava/lang/String;)Ljava/lang/String;";
    env.call_static("android/webkit/FindAddress", "findAddress", descriptor, (text,))
}

/// The files that a file chooser has given back, or null.
fn chosen(env: &Env, code: i32, data: Ref) -> Result<Ref, Thrown> {
    if code != OK || data.is_null() {
        return Ok(Ref::NULL);
    }
    let uris = env.ref_vec();
    let clip: Ref = env.call(data, "getClipData", "()Landroid/content/ClipData;", ())?;
    if !clip.is_null() {
        for n in 0..env.call::<i32>(clip, "getItemCount", "()I", ())? {
            let item: Ref = env.call(clip, "getItemAt", "(I)Landroid/content/ClipData$Item;", (n,))?;
            uris.push(env.call(item, "getUri", "()Landroid/net/Uri;", ())?);
        }
    } else {
        let one: Ref = env.call(data, "getData", "()Landroid/net/Uri;", ())?;
        if one.is_null() {
            return Ok(Ref::NULL);
        }
        uris.push(one);
    }
    uris.to_array(env.find_class("android/net/Uri")?)
}
