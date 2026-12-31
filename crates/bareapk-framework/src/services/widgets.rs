//! `IAppWidgetService`: widgets that the app offers, those that a home screen shows, and what they look like now.
//!
//! The screen `system::home` is the home screen of the device. An app can be one too. Widgets stay in the profile.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use bareapk_apk::manifest::Component;
use bareapk_vm::{Env, Global, Ref, Thrown, Vm};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::activity::{broadcasts, services};
use super::package::{component_name, info};
use super::{Context, alarm};
use crate::java;
use crate::session::{Session, session};

/// `AppWidgetManager.ACTION_APPWIDGET_*` begin with this.
const ACTION: &str = "android.appwidget.action.APPWIDGET_";
const META: &str = "android.appwidget.provider";
const EXTRA_ID: &str = "appWidgetId";
const EXTRA_IDS: &str = "appWidgetIds";
const EXTRA_OPTIONS: &str = "appWidgetOptions";
/// The shortest time between two updates that a provider can have.
const LEAST_PERIOD: i32 = 30 * 60_000;
const FILE: &str = "widgets.json";
/// `AppWidgetProviderInfo.WIDGET_CATEGORY_HOME_SCREEN`.
const HOME_SCREEN: i32 = 1;

/// A widget that a host has asked for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Widget {
    id: i32,
    host: i32,
    /// Class of the provider, once the widget is bound to one.
    provider: Option<String>,
    /// Smallest width and height, then largest width and height, in dp.
    size: Option<[i32; 4]>,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    last: i32,
    widgets: Vec<Widget>,
}

/// What lives only as long as the session.
struct Look {
    id: i32,
    /// `RemoteViews`.
    views: Option<Arc<Global>>,
    /// `Bundle` that the host gave.
    options: Option<Arc<Global>>,
}

#[derive(Default)]
struct State {
    saved: Saved,
    looks: Vec<Look>,
    /// `IAppWidgetHost` of the hosts that listen, by their numbers.
    hosts: Vec<(i32, Arc<Global>)>,
    /// Providers whose regular updates run.
    periods: Vec<String>,
}

pub(crate) struct Widgets {
    session: Arc<Session>,
    state: Mutex<State>,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Widgets>>);

fn file(session: &Session) -> PathBuf {
    session.options.profile.join(FILE)
}

pub(crate) fn widgets(env: &Env) -> Arc<Widgets> {
    let make = || {
        let session = session(env);
        let text = std::fs::read(file(&session)).unwrap_or_default();
        // A damaged file loses the widgets, not the app.
        let saved = serde_json::from_slice(&text).unwrap_or_default();
        Arc::new(Widgets { session, state: Mutex::new(State { saved, ..State::default() }) })
    };
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

/// Tells the providers of widgets that stayed from the last run that the device has started.
pub(crate) fn start(env: &Env) -> Result<(), Thrown> {
    if !file(&session(env)).exists() {
        return Ok(());
    }
    let widgets = widgets(env);
    let mut classes: Vec<String> =
        widgets.state.lock().saved.widgets.iter().filter_map(|w| w.provider.clone()).collect();
    classes.sort();
    classes.dedup();
    for class in classes {
        let ids = widgets.ids_of(&class);
        widgets.tell(env, &class, "ENABLED", |_| Ok(()))?;
        widgets.update(env, &class, &ids)?;
        widgets.repeat(env, &class)?;
    }
    Ok(())
}

fn put_ids(env: &Env, intent: Ref, ids: &[i32]) -> Result<(), Thrown> {
    let (name, ids) = (env.new_string(EXTRA_IDS)?, env.new_array_from(ids)?);
    env.call::<Ref>(intent, "putExtra", "(Ljava/lang/String;[I)Landroid/content/Intent;", (name, ids))
        .map(|_| ())
}

fn is_provider(component: &Component) -> bool {
    let action = format!("{ACTION}UPDATE");
    component.filters.iter().any(|f| f.actions.contains(&action))
        && component.meta_data.iter().any(|m| m.name == META)
}

/// `AppWidgetProviderInfo` of a receiver, from the XML file that its manifest entry names.
fn provider_info(env: &Env, session: &Session, component: &Component) -> Result<Ref, Thrown> {
    const STYLE: &str = "com/android/internal/R$styleable";
    let activity = info::component(env, &session.app, component, info::get::META_DATA)?;
    let context: Ref = env.call_static(
        "android/app/ActivityThread",
        "currentApplication",
        "()Landroid/app/Application;",
        (),
    )?;
    let packages: Ref =
        env.call(context, "getPackageManager", "()Landroid/content/pm/PackageManager;", ())?;
    let types =
        "(Landroid/content/pm/PackageManager;Ljava/lang/String;)Landroid/content/res/XmlResourceParser;";
    let parser: Ref = env.call(activity, "loadXmlMetaData", types, (packages, env.new_string(META)?))?;
    if parser.is_null() {
        return Ok(Ref::NULL);
    }
    // `XmlPullParser.START_TAG` and `END_DOCUMENT`.
    loop {
        match env.call::<i32>(parser, "next", "()I", ())? {
            2 => break,
            1 => return Ok(Ref::NULL),
            _ => {}
        }
    }
    let types = "(Lorg/xmlpull/v1/XmlPullParser;)Landroid/util/AttributeSet;";
    let attributes: Ref = env.call_static("android/util/Xml", "asAttributeSet", types, (parser,))?;
    let resources: Ref = env.call(context, "getResources", "()Landroid/content/res/Resources;", ())?;
    let wanted: Ref = env.static_field(STYLE, "AppWidgetProviderInfo")?;
    let types = "(Landroid/util/AttributeSet;[I)Landroid/content/res/TypedArray;";
    let values: Ref = env.call(resources, "obtainAttributes", types, (attributes, wanted))?;
    let index = |name: &str| env.static_field::<i32>(STYLE, &format!("AppWidgetProviderInfo_{name}"));
    let out = env.new_object("android/appwidget/AppWidgetProviderInfo", "()V", ())?;
    // Lengths stay in the form of the file until a host knows its screen.
    let length = |name: &str, default: i32| -> Result<i32, Thrown> {
        let value: Ref = env.call(values, "peekValue", "(I)Landroid/util/TypedValue;", (index(name)?,))?;
        if value.is_null() { Ok(default) } else { env.field(value, "data") }
    };
    let (width, height) = (length("minWidth", 0)?, length("minHeight", 0)?);
    for (name, value) in [
        ("minWidth", width),
        ("minHeight", height),
        ("minResizeWidth", length("minResizeWidth", width)?),
        ("minResizeHeight", length("minResizeHeight", height)?),
        ("maxResizeWidth", length("maxResizeWidth", 0)?),
        ("maxResizeHeight", length("maxResizeHeight", 0)?),
    ] {
        java::set_known(env, out, name, value)?;
    }
    for (name, default) in [
        ("targetCellWidth", 0),
        ("targetCellHeight", 0),
        ("updatePeriodMillis", 0),
        ("resizeMode", 0),
        ("widgetCategory", HOME_SCREEN),
        ("widgetFeatures", 0),
    ] {
        let value: i32 = env.call(values, "getInt", "(II)I", (index(name)?, default))?;
        java::set_known(env, out, name, value)?;
    }
    for name in
        ["initialLayout", "initialKeyguardLayout", "previewImage", "previewLayout", "autoAdvanceViewId"]
    {
        let value: i32 = env.call(values, "getResourceId", "(II)I", (index(name)?, 0))?;
        java::set_known(env, out, name, value)?;
    }
    let description: i32 = env.call(values, "getResourceId", "(II)I", (index("description")?, 0))?;
    java::set_known(env, out, "descriptionRes", description)?;
    let configure: Ref = env.call(values, "getString", "(I)Ljava/lang/String;", (index("configure")?,))?;
    env.call::<()>(values, "recycle", "()V", ())?;
    let name = |class: Ref| {
        let package = env.new_string(session.app.package())?;
        env.new_object(
            "android/content/ComponentName",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            (package, class),
        )
    };
    if !configure.is_null() {
        env.set_field(out, "configure", name(configure)?)?;
    }
    env.set_field(out, "provider", name(env.new_string(&component.name)?)?)?;
    java::set_known(env, out, "providerInfo", activity)?;
    let types = "(Landroid/content/pm/PackageManager;)Ljava/lang/CharSequence;";
    let label = java::string(env, env.call(activity, "loadLabel", types, (packages,))?)?;
    java::set_text(env, out, "label", label.as_deref())?;
    env.set_field(out, "icon", env.call::<i32>(activity, "getIconResource", "()I", ())?)?;
    Ok(out)
}

impl Widgets {
    fn save(&self, state: &State) {
        // A profile that cannot be written loses this only at its next start.
        if let Ok(text) = serde_json::to_vec(&state.saved) {
            let _ = std::fs::write(file(&self.session), text);
        }
    }

    fn with<R>(&self, id: i32, run: impl FnOnce(&mut Widget) -> R) -> Option<R> {
        self.state.lock().saved.widgets.iter_mut().find(|w| w.id == id).map(run)
    }

    fn provider_of(&self, id: i32) -> Option<String> {
        self.with(id, |w| w.provider.clone()).flatten()
    }

    fn ids(&self, which: impl Fn(&Widget) -> bool) -> Vec<i32> {
        self.state.lock().saved.widgets.iter().filter(|w| which(w)).map(|w| w.id).collect()
    }

    fn ids_of(&self, class: &str) -> Vec<i32> {
        self.ids(|w| w.provider.as_deref() == Some(class))
    }

    fn component(&self, class: &str) -> Option<&Component> {
        let receivers = &self.session.app.manifest.receivers;
        receivers.iter().find(|r| r.name == class && is_provider(r))
    }

    fn info_of(&self, env: &Env, class: &str) -> Result<Ref, Thrown> {
        self.component(class).map_or(Ok(Ref::NULL), |c| provider_info(env, &self.session, c))
    }

    /// Runs `change` on what the session knows of a widget.
    fn look<R>(&self, id: i32, change: impl FnOnce(&mut Look) -> R) -> R {
        let mut state = self.state.lock();
        if let Some(look) = state.looks.iter_mut().find(|l| l.id == id) {
            return change(look);
        }
        let mut new = Look { id, views: None, options: None };
        let result = change(&mut new);
        state.looks.push(new);
        result
    }

    /// Sends one of the broadcasts for providers.
    fn tell(
        &self,
        env: &Env,
        class: &str,
        what: &str,
        fill: impl FnOnce(Ref) -> Result<(), Thrown>,
    ) -> Result<(), Thrown> {
        let action = env.new_string(&format!("{ACTION}{what}"))?;
        let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
        let names = (env.new_string(self.session.app.package())?, env.new_string(class)?);
        let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "setClassName", types, names)?;
        fill(intent)?;
        broadcasts::broadcasts(env).send(env, intent, broadcasts::Options::of_system()).map(|_| ())
    }

    fn update(&self, env: &Env, class: &str, ids: &[i32]) -> Result<(), Thrown> {
        self.tell(env, class, "UPDATE", |intent| put_ids(env, intent, ids))
    }

    /// Lets the regular updates of a provider run, if it wants some.
    fn repeat(self: &Arc<Self>, env: &Env, class: &str) -> Result<(), Thrown> {
        let info = self.info_of(env, class)?;
        if info.is_null() {
            return Ok(());
        }
        let period: i32 = env.field(info, "updatePeriodMillis")?;
        let mut state = self.state.lock();
        if period > 0 && !state.periods.iter().any(|c| c == class) {
            state.periods.push(class.to_owned());
            drop(state);
            again(self.clone(), env, class.to_owned(), i64::from(period.max(LEAST_PERIOD)));
        }
        Ok(())
    }

    fn allocate(&self, host: i32) -> i32 {
        let mut state = self.state.lock();
        state.saved.last += 1;
        let id = state.saved.last;
        state.saved.widgets.push(Widget { id, host, provider: None, size: None });
        self.save(&state);
        id
    }

    /// Gives a widget to a provider, which hears of it.
    pub fn bind(self: &Arc<Self>, env: &Env, id: i32, class: &str, options: Ref) -> Result<bool, Thrown> {
        if self.component(class).is_none() || self.with(id, |w| w.provider.is_none()) != Some(true) {
            return Ok(false);
        }
        if !options.is_null() {
            let kept = Arc::new(env.global(options));
            self.look(id, |look| look.options = Some(kept));
        }
        self.with(id, |w| w.provider = Some(class.to_owned()));
        self.save(&self.state.lock());
        if self.ids_of(class).len() == 1 {
            self.tell(env, class, "ENABLED", |_| Ok(()))?;
        }
        self.update(env, class, &[id])?;
        self.repeat(env, class)?;
        Ok(true)
    }

    fn delete(&self, env: &Env, id: i32) -> Result<(), Thrown> {
        let class = self.provider_of(id);
        {
            let mut state = self.state.lock();
            state.saved.widgets.retain(|w| w.id != id);
            state.looks.retain(|l| l.id != id);
            self.save(&state);
        }
        let Some(class) = class else { return Ok(()) };
        self.tell(env, &class, "DELETED", |intent| {
            put_ids(env, intent, &[id])?;
            broadcasts::put_int(env, intent, EXTRA_ID, id)
        })?;
        if self.ids_of(&class).is_empty() { self.tell(env, &class, "DISABLED", |_| Ok(())) } else { Ok(()) }
    }

    fn host_of(&self, id: i32) -> Option<Arc<Global>> {
        let host = self.with(id, |w| w.host)?;
        self.state.lock().hosts.iter().find(|(h, _)| *h == host).map(|(_, object)| object.clone())
    }

    /// Takes a new look for widgets. A part of a look is added to the one before.
    fn set_views(&self, env: &Env, ids: &[i32], views: Ref, is_part: bool) -> Result<(), Thrown> {
        for id in ids.iter().filter(|id| self.provider_of(**id).is_some()) {
            let known = self.look(*id, |look| look.views.clone());
            let own = match known.filter(|_| is_part) {
                Some(known) => {
                    let types = "(Landroid/widget/RemoteViews;)V";
                    env.call::<()>(known.get(env), "mergeRemoteViews", types, (views,))?;
                    known
                }
                // Without a look there is nothing that a part could change.
                None if is_part => continue,
                None => {
                    let types = "(Landroid/widget/RemoteViews;)V";
                    Arc::new(env.global(env.new_object("android/widget/RemoteViews", types, (views,))?))
                }
            };
            self.look(*id, |look| look.views = Some(own));
            if let Some(host) = self.host_of(*id) {
                let types = "(ILandroid/widget/RemoteViews;)V";
                env.call::<()>(host.get(env), "updateAppWidget", types, (*id, views))?;
            }
        }
        Ok(())
    }

    /// `Bundle` with the size and other wishes of the host.
    fn options(&self, env: &Env, id: i32) -> Result<Ref, Thrown> {
        match self.look(id, |look| look.options.clone()) {
            Some(options) => {
                env.new_object("android/os/Bundle", "(Landroid/os/Bundle;)V", (options.get(env),))
            }
            None => env.new_object("android/os/Bundle", "()V", ()),
        }
    }

    fn set_options(&self, env: &Env, id: i32, more: Ref) -> Result<(), Thrown> {
        let Some(class) = self.provider_of(id) else { return Ok(()) };
        let all = self.options(env, id)?;
        env.call::<()>(all, "putAll", "(Landroid/os/Bundle;)V", (more,))?;
        let kept = Arc::new(env.global(all));
        self.look(id, |look| look.options = Some(kept));
        self.tell(env, &class, "UPDATE_OPTIONS", |intent| {
            broadcasts::put_int(env, intent, EXTRA_ID, id)?;
            let types = "(Ljava/lang/String;Landroid/os/Bundle;)Landroid/content/Intent;";
            env.call::<Ref>(intent, "putExtra", types, (env.new_string(EXTRA_OPTIONS)?, all)).map(|_| ())
        })
    }

    fn listen(&self, env: &Env, host: Ref, number: i32, ids: Ref) -> Result<Ref, Thrown> {
        let object = Arc::new(env.global(host));
        {
            let mut state = self.state.lock();
            state.hosts.retain(|(n, _)| *n != number);
            state.hosts.push((number, object));
        }
        let ids = env.elements::<i32>(ids)?.to_vec();
        let known: Vec<_> =
            ids.into_iter().filter_map(|id| Some((id, self.look(id, |l| l.views.clone())?))).collect();
        let list = java::list(env, known, |(id, views)| {
            let types = "(ILandroid/widget/RemoteViews;)Landroid/appwidget/PendingHostUpdate;";
            env.call_static(
                "android/appwidget/PendingHostUpdate",
                "updateAppWidget",
                types,
                (id, views.get(env)),
            )
        })?;
        java::slice(env, list)
    }

    fn installed(&self, env: &Env, category: i32, package: Option<String>) -> Result<Ref, Thrown> {
        let list = env.new_object("java/util/ArrayList", "()V", ())?;
        if package.is_none_or(|p| p == self.session.app.package()) {
            let app = &self.session.app;
            for c in app.manifest.receivers.iter().filter(|c| is_provider(c) && app.is_enabled(c)) {
                let info = provider_info(env, &self.session, c)?;
                if !info.is_null() && env.field::<i32>(info, "widgetCategory")? & category != 0 {
                    env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (info,))?;
                }
            }
        }
        java::slice(env, list)
    }

    fn view_data_changed(&self, env: &Env, ids: Ref, view: i32) -> Result<(), Thrown> {
        for id in env.elements::<i32>(ids)?.to_vec() {
            if let Some(host) = self.host_of(id) {
                env.call::<()>(host.get(env), "viewDataChanged", "(II)V", (id, view))?;
            }
        }
        Ok(())
    }

    /// `IntentSender` for the activity that sets a widget up.
    fn configuration(&self, env: &Env, id: i32, flags: i32) -> Result<Ref, Thrown> {
        let class = self.provider_of(id).unwrap_or_default();
        let info = self.info_of(env, &class)?;
        let configure: Ref = if info.is_null() { Ref::NULL } else { env.field(info, "configure")? };
        if configure.is_null() {
            return Ok(Ref::NULL);
        }
        let intent = configuration_intent(env, configure, id)?;
        env.call::<Ref>(intent, "setFlags", "(I)Landroid/content/Intent;", (flags,))?;
        let context: Ref = env.call_static(
            "android/app/ActivityThread",
            "currentApplication",
            "()Landroid/app/Application;",
            (),
        )?;
        let types = "(Landroid/content/Context;ILandroid/content/Intent;I)Landroid/app/PendingIntent;";
        // `FLAG_UPDATE_CURRENT` and `FLAG_IMMUTABLE`.
        let arguments = (context, id, intent, 0x0800_0000 | 0x0400_0000);
        let pending: Ref = env.call_static("android/app/PendingIntent", "getActivity", types, arguments)?;
        env.call(pending, "getIntentSender", "()Landroid/content/IntentSender;", ())
    }
}

/// The intent that opens the activity for the settings of a widget.
pub(crate) fn configuration_intent(env: &Env, configure: Ref, id: i32) -> Result<Ref, Thrown> {
    let action = env.new_string(&format!("{ACTION}CONFIGURE"))?;
    let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
    let types = "(Landroid/content/ComponentName;)Landroid/content/Intent;";
    env.call::<Ref>(intent, "setComponent", types, (configure,))?;
    broadcasts::put_int(env, intent, EXTRA_ID, id)?;
    Ok(intent)
}

fn again(widgets: Arc<Widgets>, env: &Env, class: String, period: i64) {
    alarm::after(env, period, move |env| {
        let ids = widgets.ids_of(&class);
        if ids.is_empty() {
            widgets.state.lock().periods.retain(|c| *c != class);
            return Ok(());
        }
        widgets.update(env, &class, &ids)?;
        again(widgets.clone(), env, class.clone(), period);
        Ok(())
    });
}

/// The app has switched one of its receivers on or off. Home screens hear it when it is a provider of widgets, and lose the
/// widgets of one that is off.
pub(crate) fn switched(env: &Env, class: &str, is_on: bool) -> Result<(), Thrown> {
    if !exist(env.vm()) {
        return Ok(());
    }
    let widgets = widgets(env);
    if widgets.component(class).is_none() {
        return Ok(());
    }
    let lost = if is_on { Vec::new() } else { widgets.ids_of(class) };
    for id in lost {
        let host = widgets.host_of(id);
        {
            let mut state = widgets.state.lock();
            state.saved.widgets.retain(|w| w.id != id);
            state.looks.retain(|l| l.id != id);
            widgets.save(&state);
        }
        if let Some(host) = host {
            env.call::<()>(host.get(env), "appWidgetRemoved", "(I)V", (id,))?;
        }
    }
    let hosts: Vec<_> = widgets.state.lock().hosts.iter().map(|(_, host)| host.clone()).collect();
    hosts.iter().try_for_each(|host| env.call::<()>(host.get(env), "providersChanged", "()V", ()))
}

/// If the app has something to put on a home screen.
pub(crate) fn exist(vm: &Vm) -> bool {
    let has = |s: Arc<Session>| s.app.manifest.receivers.iter().any(is_provider);
    crate::session::of(vm).is_some_and(has)
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type W = Arc<Widgets>;
    let class_of = |env: &Env, name: Ref| -> Result<String, Thrown> {
        Ok(component_name(env, name)?.map(|(_, class)| class).unwrap_or_default())
    };
    context
        .service(widgets(env))
        .method("startListening", |w: &W, env: &Env, host: Ref, _: Ref, number: i32, ids: Ref| {
            w.listen(env, host, number, ids)
        })
        .method("stopListening", |w: &W, _: &Env, _: Ref, number: i32| {
            w.state.lock().hosts.retain(|(n, _)| *n != number);
        })
        .method("allocateAppWidgetId", |w: &W, _: &Env, _: Ref, host: i32| w.allocate(host))
        .method("deleteAppWidgetId", |w: &W, env: &Env, _: Ref, id: i32| w.delete(env, id))
        .method("deleteHost", |w: &W, env: &Env, _: Ref, host: i32| {
            w.ids(|one| one.host == host).into_iter().try_for_each(|id| w.delete(env, id))
        })
        .method("deleteAllHosts", |w: &W, env: &Env| {
            w.ids(|_| true).into_iter().try_for_each(|id| w.delete(env, id))
        })
        .method("getAppWidgetViews", |w: &W, env: &Env, _: Ref, id: i32| {
            w.look(id, |l| l.views.clone()).map_or(Ref::NULL, |v| v.get(env))
        })
        .method("getAppWidgetIdsForHost", |w: &W, env: &Env, _: Ref, host: i32| {
            env.new_array_from(&w.ids(|one| one.host == host))
        })
        .method("createAppWidgetConfigIntentSender", |w: &W, env: &Env, _: Ref, id: i32, flags: i32| {
            w.configuration(env, id, flags)
        })
        .method("updateAppWidgetIds", |w: &W, env: &Env, _: Ref, ids: Ref, views: Ref| {
            w.set_views(env, &env.elements::<i32>(ids)?.to_vec(), views, false)
        })
        .method("partiallyUpdateAppWidgetIds", |w: &W, env: &Env, _: Ref, ids: Ref, views: Ref| {
            w.set_views(env, &env.elements::<i32>(ids)?.to_vec(), views, true)
        })
        .method("updateAppWidgetProvider", move |w: &W, env: &Env, provider: Ref, views: Ref| {
            w.set_views(env, &w.ids_of(&class_of(env, provider)?), views, false)
        })
        .method("updateAppWidgetOptions", |w: &W, env: &Env, _: Ref, id: i32, more: Ref| {
            w.set_options(env, id, more)
        })
        .method("getAppWidgetOptions", |w: &W, env: &Env, _: Ref, id: i32| w.options(env, id))
        .method("notifyAppWidgetViewDataChanged", |w: &W, env: &Env, _: Ref, ids: Ref, view: i32| {
            w.view_data_changed(env, ids, view)
        })
        .method(
            "getInstalledProvidersForProfile",
            |w: &W, env: &Env, category: i32, _: i32, package: Option<String>| {
                w.installed(env, category, package)
            },
        )
        .method("getAppWidgetInfo", |w: &W, env: &Env, _: Ref, id: i32| {
            w.info_of(env, &w.provider_of(id).unwrap_or_default())
        })
        // Nobody but the person who runs the session decides about home screens.
        .method("hasBindAppWidgetPermission", |_: &W, _: &Env| true)
        .method(
            "bindAppWidgetId",
            move |w: &W, env: &Env, _: Ref, id: i32, _: i32, provider: Ref, options: Ref| {
                w.bind(env, id, &class_of(env, provider)?, options)
            },
        )
        .method(
            "bindRemoteViewsService",
            |_: &W, env: &Env, _: Ref, _: i32, intent: Ref, _: Ref, _: Ref, connection: Ref, flags: i64| {
                Ok::<bool, Thrown>(services::services(env).bind(env, intent, None, connection, flags)? != 0)
            },
        )
        .method("getAppWidgetIds", move |w: &W, env: &Env, provider: Ref| {
            env.new_array_from(&w.ids_of(&class_of(env, provider)?))
        })
        .method("isBoundWidgetPackage", |w: &W, _: &Env| !w.ids(|one| one.provider.is_some()).is_empty())
        .method("isRequestPinAppWidgetSupported", |_: &W, _: &Env| false)
        .method("notifyProviderInheritance", |_: &W, _: &Env| {})
        .method("noteAppWidgetTapped", |_: &W, _: &Env| {})
        .build(env)
}
