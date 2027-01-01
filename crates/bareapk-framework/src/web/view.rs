//! `WebViewProvider`: one web view, and the methods of `WebView` that are about its page. Those that every view has are in
//! `delegate.rs`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use bareapk_vm::{Env, Global, Kind, Ref, This, Thrown};
use bareapk_web::page::{Editing, Entry, Load, Node, Page, Size};
use parking_lot::Mutex;

use super::callbacks::Ear;
use super::objects::Objects;
use super::settings::{Texts, Values};
use super::{Web, delegate, give, history, messages, on_main, questions, requests, screen, settings, uri};
use crate::java;

const CLASS: &str = "com/android/webview/chromium/Provider";
/// The tag that keeps the Java objects of a view. Tags of the platform have this first byte.
const TAG: i32 = 0x01ff_fb01;

/// `WebSettingsCompat.DARK_STRATEGY_USER_AGENT_DARKENING_ONLY` and the two that follow it.
const DARKEN_ONLY: i32 = 0;
const THEME_ONLY: i32 = 1;
const THEME_OR_DARKEN: i32 = 2;

pub(super) type V = This<Arc<View>>;

/// Java objects that belong to a view. The view itself holds them, so that the collector sees who needs whom.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Slot {
    /// `WebView.PrivateAccess`.
    Access,
    Client,
    ChromeClient,
    Download,
    Find,
    Picture,
    Settings,
    Certificate,
    RenderClient,
    /// A `HashMap` of the objects that scripts can call, by their number.
    Objects,
    /// The view that shows an element on the whole screen.
    Fullscreen,
    /// `AccessibilityNodeProvider`.
    Nodes,
    /// The `ActionMode` for selected words.
    Bar,
    /// The picture of the page for lists and tabs.
    Icon,
    /// The `TextClassifier` of the app.
    Classifier,
    Count,
}

/// What a view knows about its page. Events of the page change it on the main thread, so it fits to what the app was told.
#[derive(Default)]
pub(super) struct Known {
    pub entries: Vec<Entry>,
    pub current: usize,
    /// The app has cleared the history, and what the page still tells about older entries does not count.
    pub is_clearing: bool,
    pub url: Option<String>,
    /// The address that the app has asked for last, until something of it is there.
    pub wanted: Option<String>,
    pub title: Option<String>,
    pub progress: i32,
    /// Size of the document in pixels.
    pub content: (i32, i32),
    /// Pixels of the screen for each pixel of the page.
    pub scale: f32,
    /// The scale after what the app has ordered already.
    pub next_scale: Option<f32>,
    /// The smallest and the largest scale that the page allows.
    pub zoom_range: Option<(f32, f32)>,
    pub editing: Option<Editing>,
    pub touch_icon: Option<String>,
    pub found: (i32, i32),
    /// Where the last touch was.
    pub touched: (f32, f32),
    pub is_loading: bool,
    pub is_paused: bool,
    /// The view was in a window.
    pub had_window: bool,
    /// The page hears soon how it is seen.
    pub tells_sight: bool,
    pub background: u32,
    /// The parts of the page when assistive technology asked last.
    pub nodes: HashMap<i32, Node>,
    /// Kind and text of what was touched, as `HitTestResult` has them.
    pub hit: bareapk_web::page::Hit,
    pub has_wrapped_height: bool,
    /// Number of the touch that is on the view now, until it moves.
    pub resting: Option<u64>,
    /// The present touch was a long click, and the page gets nothing more of it.
    pub is_spent: bool,
    /// The long click has selected a word, and the finger goes on to others.
    pub is_selecting: bool,
    /// Keys that the page has not dealt with yet, by number.
    pub keys: Vec<(u64, Global)>,
    pub key_count: u64,
    pub selected: Option<bareapk_web::page::Selected>,
}

impl Known {
    /// Forgets all entries of the history but the one that is shown.
    pub fn keep_current(&mut self) {
        self.entries = self.entries.get(self.current).cloned().into_iter().collect();
        self.current = 0;
    }
}

pub(super) struct View {
    pub web: Arc<Web>,
    object: bareapk_vm::Weak,
    refs: bareapk_vm::Weak,
    page: OnceLock<Arc<dyn Page>>,
    values: Mutex<Values>,
    texts: Mutex<Texts>,
    pub known: Mutex<Known>,
    pub objects: Objects,
    pub is_destroyed: AtomicBool,
    pub initial_scale: Mutex<u32>,
    /// What the app wants pages to believe about the network.
    is_online: AtomicBool,
    /// How a page gets dark when the app forces it, by the numbers of `androidx.webkit`.
    pub dark_behavior: AtomicI32,
    next: AtomicU64,
    me: Weak<View>,
}

/// `WebViewFactoryProvider.createWebView`.
pub(super) fn create(env: &Env, web: &Arc<Web>, view: Ref, access: Ref) -> Result<Ref, Thrown> {
    Kind::ensure(env, CLASS, kind)?;
    let refs = env.new_object_array(env.find_class("java/lang/Object")?, Slot::Count as usize)?;
    env.call::<()>(view, "setTagInternal", "(ILjava/lang/Object;)V", (TAG, refs))?;
    let values = settings::first(env, web)?;
    let made = Arc::new_cyclic(|me| View {
        web: web.clone(),
        object: env.weak(view),
        refs: env.weak(refs),
        page: OnceLock::new(),
        values: Mutex::new(values),
        texts: Mutex::default(),
        known: Mutex::new(Known { background: 0xffff_ffff, scale: 1.0, ..Known::default() }),
        objects: Objects::default(),
        is_destroyed: AtomicBool::new(false),
        initial_scale: Mutex::new(0),
        is_online: AtomicBool::new(true),
        dark_behavior: AtomicI32::new(THEME_OR_DARKEN),
        next: AtomicU64::new(1),
        me: me.clone(),
    });
    let mut views = web.views.lock();
    views.retain(|view| view.strong_count() > 0);
    views.push(Arc::downgrade(&made));
    drop(views);
    web.ear.get_or_init(|| super::motion::Ear::new(web, env.vm()));
    // The battery can go down by itself, and pages show it.
    crate::phone::battery::watch(env, &web.session);
    made.set(env, Slot::Access, access)?;
    env.new_of_kind(CLASS, "()V", (), made)
}

impl View {
    /// The `WebView`, if it is still there.
    pub fn java(&self, env: &Env) -> Option<Ref> {
        self.object.get(env)
    }

    /// A Java object that belongs to the view, or null.
    pub fn get(&self, env: &Env, slot: Slot) -> Result<Ref, Thrown> {
        let Some(refs) = self.refs.get(env) else { return Ok(Ref::NULL) };
        Ok(env.elements::<Ref>(refs)?.get(slot as usize))
    }

    pub fn set(&self, env: &Env, slot: Slot, object: Ref) -> Result<(), Thrown> {
        if let Some(refs) = self.refs.get(env) {
            env.elements::<Ref>(refs)?.set(slot as usize, object);
        }
        Ok(())
    }

    pub fn arc(&self) -> Option<Arc<View>> {
        self.me.upgrade()
    }

    pub fn weak(&self) -> Weak<View> {
        self.me.clone()
    }

    /// A number that nothing else of this view has.
    pub fn number(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    /// The page. It is made when the app first does something with it.
    pub fn page(&self) -> &Arc<dyn Page> {
        self.page.get_or_init(|| {
            let page = self.web.engines.open(Arc::new(Ear::new(self)));
            page.set_settings(self.for_engine());
            if let Some(ear) = self.web.ear.get() {
                page.set_motion(ear.now());
            }
            // The view can be hidden since long before its first page.
            screen::sight_changes(self);
            page
        })
    }

    /// The page, if there is one already.
    pub fn open_page(&self) -> Option<&Arc<dyn Page>> {
        self.page.get()
    }

    pub fn values(&self) -> Values {
        self.values.lock().clone()
    }

    pub fn texts(&self) -> Texts {
        self.texts.lock().clone()
    }

    pub fn change(&self, change: impl FnOnce(&mut Values)) {
        {
            let mut values = self.values.lock();
            change(&mut values);
            values.limit();
        }
        self.tell_settings();
    }

    pub fn change_texts(&self, change: impl FnOnce(&mut Texts)) {
        change(&mut self.texts.lock());
        self.tell_settings();
    }

    fn for_engine(&self) -> bareapk_web::page::Settings {
        let session = &self.web.session;
        let has_network = session.app.has_permission("android.permission.INTERNET");
        let state = session.device.state();
        let mut out = self.values().for_engine(&self.texts(), has_network);
        let is_night = state.app_theme.unwrap_or(state.theme) == bareapk_control::Theme::Dark;
        let (is_forced, may_darken) = {
            let values = self.values.lock();
            (values.is_forced_dark(), values.darkens)
        };
        // Apps for older versions decide by themselves, newer ones follow their theme.
        (out.is_dark, out.darkens) = if self.web.session.app.manifest.target_sdk >= 33 {
            (is_night, is_night && may_darken)
        } else {
            let how = self.dark_behavior.load(Ordering::Relaxed);
            (is_forced && how != DARKEN_ONLY, is_forced && how != THEME_ONLY)
        };
        out.languages = super::languages(&state);
        out.phone = self.web.phone();
        out.background = self.known.lock().background;
        out.initial_scale = *self.initial_scale.lock();
        out.is_online = self.is_online.load(Ordering::Relaxed);
        out
    }

    pub fn tell_settings(&self) {
        if let Some(page) = self.page.get() {
            page.set_settings(self.for_engine());
        }
    }

    /// The size of the view for the engine.
    pub fn size(&self, env: &Env) -> Result<Size, Thrown> {
        let Some(object) = self.java(env) else { return Ok(Size::default()) };
        let (width, height): (i32, i32) =
            (env.call(object, "getWidth", "()I", ())?, env.call(object, "getHeight", "()I", ())?);
        let screen = self.web.session.device.state();
        let limit = screen.size().1.max(screen.size().0);
        // A view inside of a scrolling one can be longer than the screen. The page then shows the visible part.
        Ok(screen::size_on(&screen, width.max(0) as u32, height.clamp(1, limit.max(1)) as u32))
    }

    fn load(&self, env: &Env, load: Load) -> Result<(), Thrown> {
        if self.is_destroyed.load(Ordering::Relaxed) {
            return Ok(());
        }
        {
            let mut known = self.known.lock();
            known.is_loading = true;
            known.wanted = match &load {
                Load::Url { url, .. } if !url.starts_with("data:") => Some(url.clone()),
                _ => None,
            };
        }
        let page = self.page();
        let size = self.size(env)?;
        if size.width > 0 {
            page.set_size(size);
        }
        page.load(load);
        Ok(())
    }
}

impl Drop for View {
    fn drop(&mut self) {
        if let Some(page) = self.page.get() {
            page.close();
        }
    }
}

/// Reads a `Map` of texts.
pub(super) fn read_map(env: &Env, map: Ref) -> Result<Vec<(String, String)>, Thrown> {
    let mut out = Vec::new();
    if map.is_null() {
        return Ok(out);
    }
    let entries: Ref = env.call(map, "entrySet", "()Ljava/util/Set;", ())?;
    let each: Ref = env.call(entries, "iterator", "()Ljava/util/Iterator;", ())?;
    while env.call::<bool>(each, "hasNext", "()Z", ())? {
        let entry: Ref = env.call(each, "next", "()Ljava/lang/Object;", ())?;
        let part = |name: &str| java::string(env, env.call(entry, name, "()Ljava/lang/Object;", ())?);
        if let Some(name) = part("getKey")? {
            out.push((name, part("getValue")?.unwrap_or_default()));
        }
    }
    Ok(out)
}

fn load_url(view: &V, env: &Env, url: Option<String>, headers: Ref) -> Result<(), Thrown> {
    let Some(url) = url.map(|u| u.trim().to_owned()).filter(|u| !u.is_empty()) else { return Ok(()) };
    view.load(env, Load::Url { url, headers: read_map(env, headers)? })
}

/// `loadData`: the text is the part of a `data:` address after the comma.
fn load_data(
    view: &V,
    env: &Env,
    data: Option<String>,
    mime: Option<String>,
    encoding: Option<String>,
) -> Result<(), Thrown> {
    let data = data.unwrap_or_default();
    let mime = mime.filter(|m| !m.is_empty()).unwrap_or_else(|| "text/html".into());
    let is_packed = encoding.is_some_and(|e| e.eq_ignore_ascii_case("base64"));
    let data = if is_packed { data } else { escaped(view, data) };
    let mark = if is_packed { ";base64" } else { "" };
    view.load(env, Load::Url { url: format!("data:{mime}{mark},{data}"), headers: Vec::new() })
}

/// A `#` begins the fragment of the address, so what follows is no part of the document. Apps for versions before Android 10
/// did not know that.
fn escaped(view: &View, data: String) -> String {
    const Q: i32 = 29;
    if view.web.session.app.manifest.target_sdk < Q { data.replace('#', "%23") } else { data }
}

fn load_with_base(
    view: &V,
    env: &Env,
    base: Option<String>,
    data: Option<String>,
    mime: Option<String>,
    encoding: Option<String>,
    history: Option<String>,
) -> Result<(), Thrown> {
    let base = base.filter(|b| !b.is_empty() && b != "about:blank");
    let mime = mime.filter(|m| !m.is_empty()).unwrap_or_else(|| "text/html".into());
    let mime = mime.split(';').next().unwrap_or_default().trim().to_owned();
    if base.as_ref().is_some_and(|b| b.starts_with("data:")) {
        // As documented, such a base makes this the same as `loadData`.
        return load_data(view, env, data, Some(mime), encoding);
    }
    let body = data.unwrap_or_default().into_bytes();
    view.load(env, Load::Data { body, mime, base, history: history.filter(|h| !h.is_empty()) })
}

fn post_url(view: &V, env: &Env, url: Option<String>, data: Ref) -> Result<(), Thrown> {
    let Some(url) = url else { return Ok(()) };
    let is_network = matches!(bareapk_web::url::scheme(&url).as_deref(), Some("http" | "https"));
    if data.is_null() || !is_network {
        return load_url(view, env, Some(url), Ref::NULL);
    }
    let body = env.read_array::<i8>(data)?.into_iter().map(|b| b as u8).collect();
    view.load(env, Load::Post { url, body })
}

fn evaluate(view: &V, env: &Env, script: Option<String>, callback: Ref) {
    let Some(script) = script else { return };
    let callback = (!callback.is_null()).then(|| env.global(callback));
    let vm = view.web.vm();
    let reply = callback.map(|callback| {
        Box::new(move |result: String| {
            on_main(&vm, move |env| {
                let result = env.new_string(&result)?;
                give(env, callback.get(env), result)
            });
        }) as bareapk_web::page::Reply<String>
    });
    view.page().evaluate(script, reply);
}

fn can_go(view: &View, steps: i32) -> bool {
    if view.is_destroyed.load(Ordering::Relaxed) {
        return false;
    }
    let known = view.known.lock();
    let to = known.current as i64 + i64::from(steps);
    steps == 0 || (0..known.entries.len() as i64).contains(&to)
}

fn go(view: &V, _: &Env, steps: i32) {
    if can_go(view, steps) {
        view.page().go(steps);
    }
}

fn hit_result(view: &V, env: &Env) -> Result<Ref, Thrown> {
    let hit = view.known.lock().hit.clone();
    /// `HitTestResult.*_TYPE`.
    const PHONE: i32 = 2;
    const PLACE: i32 = 3;
    const MAIL: i32 = 4;
    const PICTURE: i32 = 5;
    const LINK: i32 = 7;
    const PICTURE_LINK: i32 = 8;
    const FIELD: i32 = 9;
    let (kind, extra) = match (hit.link, hit.picture) {
        (Some(link), None) => {
            let after = |start: &str| link.strip_prefix(start).map(str::to_owned);
            if let Some(number) = after("tel:") {
                (PHONE, Some(number))
            } else if let Some(address) = after("mailto:") {
                (MAIL, Some(address))
            } else if let Some(place) = after("geo:0,0?q=") {
                (PLACE, Some(place))
            } else {
                (LINK, Some(link))
            }
        }
        (Some(_), Some(picture)) => (PICTURE_LINK, Some(picture)),
        (None, Some(picture)) => (PICTURE, Some(picture)),
        (None, None) if hit.is_editable => (FIELD, None),
        (None, None) => (0, None),
    };
    let out = env.new_object("android/webkit/WebView$HitTestResult", "()V", ())?;
    env.call::<()>(out, "setType", "(I)V", (kind,))?;
    let extra = java::text(env, extra.as_deref())?;
    env.call::<()>(out, "setExtra", "(Ljava/lang/String;)V", (extra,))?;
    Ok(out)
}

/// Sends the link or the picture under the last touch in the data of a message.
fn send_hit(view: &V, env: &Env, message: Ref, only_picture: bool) -> Result<(), Thrown> {
    if message.is_null() {
        return Ok(());
    }
    let hit = view.known.lock().hit.clone();
    let data: Ref = env.call(message, "getData", "()Landroid/os/Bundle;", ())?;
    let put = |name: &str, value: Option<&str>| -> Result<(), Thrown> {
        let (name, value) = (env.new_string(name)?, java::text(env, value)?);
        env.call(data, "putString", "(Ljava/lang/String;Ljava/lang/String;)V", (name, value))
    };
    if only_picture {
        put("url", hit.picture.as_deref())?;
    } else {
        put("url", hit.link.as_deref())?;
        put("title", Some(&hit.link_text))?;
        put("src", hit.picture.as_deref())?;
    }
    env.call(message, "sendToTarget", "()V", ())
}

fn scroll_by_page(view: &V, env: &Env, down: bool, whole: bool) -> Result<bool, Thrown> {
    let Some(object) = view.java(env) else { return Ok(false) };
    let (x, y): (i32, i32) = (env.field(object, "mScrollX")?, env.field(object, "mScrollY")?);
    let height: i32 = env.call(object, "getHeight", "()I", ())?;
    let end = (view.known.lock().content.1 - height).max(0);
    let step = (height - 24).max(height / 2);
    let to = match (down, whole) {
        (true, true) => end,
        (true, false) => (y + step).min(end),
        (false, true) => 0,
        (false, false) => (y - step).max(0),
    };
    if to != y {
        view.page().scroll_to(x, to);
    }
    Ok(to != y)
}

fn destroy(view: &V, _: &Env) {
    let was_destroyed = view.is_destroyed.swap(true, Ordering::AcqRel);
    if let Some(page) = view.open_page().filter(|_| !was_destroyed) {
        page.close();
    }
    let mut known = view.known.lock();
    (known.entries, known.current, known.url, known.wanted) = (Vec::new(), 0, None, None);
}

/// `saveWebArchive`: the page with all its parts as one file.
fn archive(view: &V, env: &Env, name: Option<String>, is_folder: bool, callback: Ref) {
    let Some(name) = name else { return };
    let callback = (!callback.is_null()).then(|| env.global(callback));
    let (vm, os) = (Arc::downgrade(env.vm()), env.vm().os().clone());
    let title = view.known.lock().title.clone().unwrap_or_default();
    let safe: String = title.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
    let path = if is_folder {
        format!("{}/{}.mht", name.trim_end_matches('/'), if safe.is_empty() { "index" } else { &safe })
    } else {
        name
    };
    view.page().archive(Box::new(move |file| {
        let is_written = file.is_some_and(|f| crate::files::write(&os, &path, &f).is_ok());
        on_main(&vm, move |env| {
            let Some(callback) = callback else { return Ok(()) };
            let path = java::text(env, is_written.then_some(path.as_str()))?;
            give(env, callback.get(env), path)
        });
    }));
}

fn kind() -> Kind<Arc<View>> {
    let interfaces = [
        "android/webkit/WebViewProvider",
        "android/webkit/WebViewProvider$ViewDelegate",
        "android/webkit/WebViewProvider$ScrollDelegate",
    ];
    let kind = Kind::new(CLASS, "java/lang/Object", &interfaces);
    let kind = loading(kind);
    let kind = state(kind);
    let kind = clients(kind);
    let kind = messages::bind(kind);
    delegate::bind(kind)
}

fn loading(kind: Kind<Arc<View>>) -> Kind<Arc<View>> {
    kind.method("init", |view: &V, env: &Env, objects: Ref, _: bool| super::objects::init(view, env, objects))
        .method("getViewDelegate", |view: &V, _: &Env| view.object())
        .method("getScrollDelegate", |view: &V, _: &Env| view.object())
        .method("loadUrl", |view: &V, env: &Env, url: Option<String>, headers: Ref| {
            load_url(view, env, url, headers)
        })
        .method("loadUrl", |view: &V, env: &Env, url: Option<String>| load_url(view, env, url, Ref::NULL))
        .method("postUrl", post_url)
        .method("loadData", load_data)
        .method("loadDataWithBaseURL", load_with_base)
        .method("evaluateJavaScript", evaluate)
        .method("saveWebArchive", |view: &V, env: &Env, name: Option<String>, is_folder: bool, done: Ref| {
            archive(view, env, name, is_folder, done)
        })
        .method("saveWebArchive", |view: &V, env: &Env, name: Option<String>| {
            archive(view, env, name, false, Ref::NULL)
        })
        .method("stopLoading", |view: &V, _: &Env| {
            if let Some(page) = view.open_page() {
                page.stop();
            }
        })
        .method("reload", |view: &V, _: &Env| view.page().reload())
        .method("canGoBack", |view: &V, _: &Env| can_go(view, -1))
        .method("goBack", |view: &V, env: &Env| go(view, env, -1))
        .method("canGoForward", |view: &V, _: &Env| can_go(view, 1))
        .method("goForward", |view: &V, env: &Env| go(view, env, 1))
        .method("canGoBackOrForward", |view: &V, _: &Env, steps: i32| can_go(view, steps))
        .method("goBackOrForward", go)
        .method("copyBackForwardList", |view: &V, env: &Env| history::list(env, view))
        .method("saveState", |view: &V, env: &Env, out: Ref| history::save(env, view, out))
        .method("restoreState", |view: &V, env: &Env, from: Ref| history::restore(env, view, from))
        .method("clearHistory", |view: &V, _: &Env| {
            if let Some(page) = view.open_page() {
                {
                    let mut known = view.known.lock();
                    known.keep_current();
                    known.is_clearing = true;
                }
                let (me, vm) = (view.weak(), view.web.vm());
                page.clear_history(Box::new(move |()| {
                    on_main(&vm, move |_| {
                        if let Some(view) = me.upgrade() {
                            view.known.lock().is_clearing = false;
                        }
                        Ok(())
                    });
                }));
            }
        })
        .method("clearCache", |view: &V, _: &Env, _: bool| {
            if let Some(page) = view.open_page() {
                page.clear_cache();
            }
        })
        .method("destroy", destroy)
        .method("setNetworkAvailable", |view: &V, _: &Env, is_online: bool| {
            view.is_online.store(is_online, Ordering::Relaxed);
            view.tell_settings();
        })
        .method("insertVisualStateCallback", |view: &V, env: &Env, id: i64, callback: Ref| {
            requests::when_drawn(view, env, id, callback)
        })
}

fn state(kind: Kind<Arc<View>>) -> Kind<Arc<View>> {
    kind.method("getUrl", |view: &V, _: &Env| {
        if view.is_destroyed.load(Ordering::Relaxed) {
            return None;
        }
        let known = view.known.lock();
        let shown = || known.entries.get(known.current).map(|e| e.url.clone());
        known.wanted.clone().or_else(shown).or_else(|| known.url.clone())
    })
    .method("getOriginalUrl", |view: &V, _: &Env| {
        if view.is_destroyed.load(Ordering::Relaxed) {
            return None;
        }
        let known = view.known.lock();
        known.entries.get(known.current).map(|e| e.original_url.clone())
    })
    // Without a title it is the address, and without a page it is empty. Apps rely on it that it is there.
    .method("getTitle", |view: &V, _: &Env| {
        if view.is_destroyed.load(Ordering::Relaxed) {
            return None;
        }
        let known = view.known.lock();
        let address = || known.entries.get(known.current).map(|e| e.url.clone());
        Some(known.title.clone().or_else(address).unwrap_or_default())
    })
    .method("getFavicon", |view: &V, env: &Env| view.get(env, Slot::Icon))
    .method("getTouchIconUrl", |view: &V, _: &Env| view.known.lock().touch_icon.clone())
    .method("getProgress", |view: &V, _: &Env| {
        let known = view.known.lock();
        if known.progress == 0 && !known.is_loading { 100 } else { known.progress }
    })
    .method("getContentHeight", |view: &V, _: &Env| {
        let known = view.known.lock();
        (known.content.1 as f32 / known.scale).ceil() as i32
    })
    .method("getContentWidth", |view: &V, _: &Env| {
        let known = view.known.lock();
        (known.content.0 as f32 / known.scale).ceil() as i32
    })
    .method("getScale", |view: &V, _: &Env| view.known.lock().scale)
    .method("setInitialScale", |view: &V, _: &Env, percent: i32| {
        *view.initial_scale.lock() = percent.max(0) as u32;
        view.tell_settings();
    })
    .method("getHitTestResult", hit_result)
    .method("requestFocusNodeHref", |view: &V, env: &Env, message: Ref| send_hit(view, env, message, false))
    .method("requestImageRef", |view: &V, env: &Env, message: Ref| send_hit(view, env, message, true))
    .method("pageUp", |view: &V, env: &Env, top: bool| scroll_by_page(view, env, false, top))
    .method("pageDown", |view: &V, env: &Env, bottom: bool| scroll_by_page(view, env, true, bottom))
    .method("flingScroll", |view: &V, env: &Env, dx: i32, dy: i32| {
        // The distance that a fling with this speed covers, in the usual friction of the platform.
        let Some(object) = view.java(env) else { return Ok(()) };
        let (x, y): (i32, i32) = (env.field(object, "mScrollX")?, env.field(object, "mScrollY")?);
        view.page().scroll_to((x + dx / 4).max(0), (y + dy / 4).max(0));
        Ok::<(), Thrown>(())
    })
    .method("getSettings", |view: &V, env: &Env| {
        let known = view.get(env, Slot::Settings)?;
        if !known.is_null() {
            return Ok(known);
        }
        let made = match view.arc() {
            Some(view) => settings::object(env, &view)?,
            None => return Ok(Ref::NULL),
        };
        view.set(env, Slot::Settings, made)?;
        Ok::<Ref, Thrown>(made)
    })
    .method("getCertificate", |view: &V, env: &Env| view.get(env, Slot::Certificate))
    .method("setCertificate", |view: &V, env: &Env, c: Ref| view.set(env, Slot::Certificate, c))
    .method("getVisibleTitleHeight", |_: &V, _: &Env| 0)
    .method("isPrivateBrowsingEnabled", |_: &V, _: &Env| false)
    .method("onPause", |view: &V, env: &Env| {
        view.known.lock().is_paused = true;
        screen::tell_sight(view, env)
    })
    .method("onResume", |view: &V, env: &Env| {
        view.known.lock().is_paused = false;
        screen::tell_sight(view, env)
    })
    .method("isPaused", |view: &V, _: &Env| view.known.lock().is_paused)
    .method("pauseTimers", |_: &V, _: &Env| {})
    .method("resumeTimers", |_: &V, _: &Env| {})
    .method("freeMemory", |_: &V, _: &Env| {})
    .method("clearFormData", |_: &V, _: &Env| {})
    .method("clearView", |view: &V, env: &Env| {
        view.load(env, Load::Url { url: "about:blank".into(), headers: Vec::new() })
    })
    .method("canZoomIn", |view: &V, _: &Env| zoomed(view, 1.25).is_some())
    .method("canZoomOut", |view: &V, _: &Env| zoomed(view, 0.8).is_some())
    .method("zoomBy", |view: &V, _: &Env, factor: f32| {
        zoom(view, factor);
        true
    })
    .method("zoomIn", |view: &V, _: &Env| zoom(view, 1.25))
    .method("zoomOut", |view: &V, _: &Env| zoom(view, 0.8))
    .method("invokeZoomPicker", |_: &V, _: &Env| {})
    // Only very old apps ask for it, and they do not check whether it is there.
    .method("getZoomControls", |view: &V, env: &Env| {
        let Some(object) = view.java(env).filter(|_| view.values().can_zoom) else { return Ok(Ref::NULL) };
        let context: Ref = env.call(object, "getContext", "()Landroid/content/Context;", ())?;
        env.new_object("android/view/View", "(Landroid/content/Context;)V", (context,))
    })
    .method("savePassword", |_: &V, _: &Env, _: Ref, _: Ref, _: Ref| {})
    .method("savePicture", |_: &V, _: &Env, _: Ref, _: Ref| false)
    .method("restorePicture", |_: &V, _: &Env, _: Ref, _: Ref| false)
    .method("setHorizontalScrollbarOverlay", |_: &V, _: &Env, _: bool| {})
    .method("setVerticalScrollbarOverlay", |_: &V, _: &Env, _: bool| {})
    .method("overlayHorizontalScrollbar", |_: &V, _: &Env| true)
    .method("overlayVerticalScrollbar", |_: &V, _: &Env| true)
    .method("dumpViewHierarchyWithProperties", |_: &V, _: &Env, _: Ref, _: i32| {})
    .method("findHierarchyView", |_: &V, _: &Env, _: Ref, _: i32| Ref::NULL)
    .method("capturePicture", |view: &V, env: &Env| delegate::capture(view, env))
    .method("createPrintDocumentAdapter", super::printing::adapter)
}

/// The scale after a zoom, if the page allows one in this direction.
fn zoomed(view: &View, factor: f32) -> Option<f32> {
    /// Less than this is no difference.
    const LEAST: f32 = 0.007;
    let density = view.web.session.device.state().display.density as f32 / 160.0;
    let known = view.known.lock();
    let now = known.next_scale.unwrap_or(known.scale);
    let (least, most) = known.zoom_range.unwrap_or((density, density * 5.0));
    let next = (now * factor).clamp(least, most.max(least));
    ((next - now).abs() > LEAST * density).then_some(next)
}

/// Whether the page can do it. The answer counts what is on its way, because apps zoom until it is no.
fn zoom(view: &View, factor: f32) -> bool {
    let Some(next) = zoomed(view, factor) else { return false };
    view.known.lock().next_scale = Some(next);
    view.page().zoom_by(factor, None);
    true
}

fn clients(kind: Kind<Arc<View>>) -> Kind<Arc<View>> {
    kind.method("setWebViewClient", |view: &V, env: &Env, client: Ref| view.set(env, Slot::Client, client))
        .method("getWebViewClient", |view: &V, env: &Env| {
            let client = view.get(env, Slot::Client)?;
            if client.is_null() {
                env.new_object("android/webkit/WebViewClient", "()V", ())
            } else {
                Ok(client)
            }
        })
        .method("setWebChromeClient", |view: &V, env: &Env, client: Ref| {
            view.set(env, Slot::ChromeClient, client)
        })
        .method("getWebChromeClient", |view: &V, env: &Env| view.get(env, Slot::ChromeClient))
        .method("setTextClassifier", |view: &V, env: &Env, own: Ref| view.set(env, Slot::Classifier, own))
        .method("getTextClassifier", |view: &V, env: &Env| match view.get(env, Slot::Classifier)? {
            Ref::NULL => env.static_field("android/view/textclassifier/TextClassifier", "NO_OP"),
            own => Ok(own),
        })
        .method("setDownloadListener", |view: &V, env: &Env, l: Ref| view.set(env, Slot::Download, l))
        .method("setPictureListener", |view: &V, env: &Env, l: Ref| view.set(env, Slot::Picture, l))
        .method("setFindListener", |view: &V, env: &Env, l: Ref| view.set(env, Slot::Find, l))
        .method("findAllAsync", |view: &V, _: &Env, text: Option<String>| {
            view.page().find(text.unwrap_or_default());
        })
        .method("findAll", |view: &V, _: &Env, text: Option<String>| {
            view.page().find(text.unwrap_or_default());
            0
        })
        .method("findNext", |view: &V, _: &Env, forward: bool| view.page().find_next(forward))
        .method("clearMatches", |view: &V, _: &Env| {
            if let Some(page) = view.open_page() {
                page.clear_find();
            }
        })
        .method("showFindDialog", |view: &V, _: &Env, text: Option<String>, _: bool| {
            questions::find_dialog(view, text)
        })
        .method("notifyFindDialogDismissed", |view: &V, _: &Env| {
            if let Some(page) = view.open_page() {
                page.clear_find();
            }
        })
        .method("documentHasImages", |view: &V, env: &Env, message: Ref| {
            let message = env.global(message);
            let vm = Arc::downgrade(env.vm());
            view.page().has_pictures(Box::new(move |has| {
                on_main(&vm, move |env| {
                    let message = message.get(env);
                    env.set_field(message, "arg1", i32::from(has))?;
                    env.call(message, "sendToTarget", "()V", ())
                });
            }));
        })
        .method("addJavascriptInterface", super::objects::add)
        .method("removeJavascriptInterface", super::objects::remove)
        .method(
            "setHttpAuthUsernamePassword",
            |view: &V, _: &Env, host: String, realm: String, name: String, word: String| {
                view.web.stores.set_login(host, realm, name, word);
            },
        )
        .method("getHttpAuthUsernamePassword", |view: &V, env: &Env, host: String, realm: String| {
            super::stores::login(env, &view.web, &host, &realm)
        })
        .method("clearSslPreferences", |view: &V, _: &Env| view.web.stores.forget_certificates())
        .method("setWebViewRenderProcessClient", |view: &V, env: &Env, _: Ref, client: Ref| {
            view.set(env, Slot::RenderClient, client)
        })
        .method("getWebViewRenderProcessClient", |view: &V, env: &Env| view.get(env, Slot::RenderClient))
        .method("getWebViewRenderProcess", |_: &V, _: &Env| Ref::NULL)
        .method("setRendererPriorityPolicy", |_: &V, _: &Env, _: i32, _: bool| {})
        // `WebView.RENDERER_PRIORITY_IMPORTANT`.
        .method("getRendererRequestedPriority", |_: &V, _: &Env| 2)
        .method("getRendererPriorityWaivedWhenNotVisible", |_: &V, _: &Env| false)
        .method("setMapTrackballToArrowKeys", |_: &V, _: &Env, _: bool| {})
}

/// `Uri` for the origin of a page, which has a slash at its end in Android.
pub(super) fn origin_uri(env: &Env, origin: &str) -> Result<Ref, Thrown> {
    uri(env, &format!("{}/", origin.trim_end_matches('/')))
}
