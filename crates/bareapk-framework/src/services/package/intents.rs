//! Which components of the packages an intent reaches. The comparison itself is `IntentFilter.match` of the platform.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use bareapk_apk::manifest::{Component, ComponentKind, IntentFilter, Match, attr};
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::component_name;
use super::info::{self, get};
use crate::app::InstalledApp;
use crate::java;

const CATEGORY_DEFAULT: &str = "android.intent.category.DEFAULT";

/// The filters of a manifest. All processes have them together.
pub(crate) struct Filters {
    /// Tells this manifest from all others that the program has read.
    number: u64,
    all: OnceLock<Vec<Filter>>,
}

impl Default for Filters {
    fn default() -> Self {
        static LAST: AtomicU64 = AtomicU64::new(0);
        Self { number: LAST.fetch_add(1, Ordering::Relaxed), all: OnceLock::new() }
    }
}

/// The `IntentFilter`s that Java code gets, by the number of the manifest and the position of the filter. Each runtime makes its
/// own, because no object may go to another one.
#[derive(Default)]
struct Objects(Mutex<HashMap<(u64, usize), Global>>);

struct Filter {
    kind: ComponentKind,
    /// Position of the component in its list, and of the filter in the component.
    component: usize,
    index: usize,
}

/// A component that fits an intent.
pub(super) struct Found<'a> {
    app: &'a Arc<InstalledApp>,
    component: &'a Component,
    /// The filter that fits, or none for an intent that names the component.
    filter: Option<(&'a IntentFilter, Ref)>,
    quality: i32,
}

fn list(app: &InstalledApp, kind: ComponentKind) -> &[Component] {
    let m = &app.manifest;
    match kind {
        ComponentKind::Activity => &m.activities,
        ComponentKind::Service => &m.services,
        ComponentKind::Receiver => &m.receivers,
        ComponentKind::Provider => &m.providers,
    }
}

fn path_kind(kind: Match) -> i32 {
    match kind {
        Match::Literal => 0,
        Match::Prefix => 1,
        Match::Glob => 2,
        Match::Advanced => 3,
        Match::Suffix => 4,
    }
}

/// Makes an `android.content.IntentFilter`.
fn filter_object(env: &Env, filter: &IntentFilter) -> Result<Ref, Thrown> {
    const TEXT: &str = "(Ljava/lang/String;)V";
    let out = env.new_object("android/content/IntentFilter", "()V", ())?;
    env.call::<()>(out, "setPriority", "(I)V", (filter.priority,))?;
    env.call::<()>(out, "setOrder", "(I)V", (filter.order,))?;
    for (method, texts) in [
        ("addAction", &filter.actions),
        ("addCategory", &filter.categories),
        ("addDataScheme", &filter.schemes),
    ] {
        for text in texts {
            env.call::<()>(out, method, TEXT, (env.new_string(text)?,))?;
        }
    }
    for authority in &filter.authorities {
        let port = authority.port.map(|p| p.to_string());
        let (host, port) = (env.new_string(&authority.host)?, java::text(env, port.as_deref())?);
        env.call::<()>(out, "addDataAuthority", "(Ljava/lang/String;Ljava/lang/String;)V", (host, port))?;
    }
    for (method, patterns) in
        [("addDataPath", &filter.paths), ("addDataSchemeSpecificPart", &filter.scheme_parts)]
    {
        for pattern in patterns {
            let text = env.new_string(&pattern.text)?;
            env.call::<()>(out, method, "(Ljava/lang/String;I)V", (text, path_kind(pattern.kind)))?;
        }
    }
    for text in &filter.types {
        let text = env.new_string(text)?;
        // A type without a slash is an error of the app. The platform refuses the package; here the type is left out.
        env.ignore(env.call::<()>(out, "addDataType", TEXT, (text,)));
    }
    for group in &filter.mime_groups {
        env.call::<()>(out, "addMimeGroup", TEXT, (env.new_string(group)?,))?;
    }
    Ok(out)
}

/// If an `IntentFilter` accepts an intent. The type is that of the intent, unless the sender names another one.
pub(crate) fn matches(env: &Env, filter: Ref, intent: Ref, mime: Option<&str>) -> Result<bool, Thrown> {
    let mime = match mime {
        Some(mime) => env.new_string(mime)?,
        None => env.field(intent, "mType")?,
    };
    Ok(quality(env, filter, intent, mime)? >= 0)
}

/// How well an `IntentFilter` fits an intent. Less than 0 if it does not.
fn quality(env: &Env, filter: Ref, intent: Ref, mime: Ref) -> Result<i32, Thrown> {
    let text = "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Landroid/net/Uri;Ljava/util/Set;\
                Ljava/lang/String;)I";
    let (action, categories): (Ref, Ref) = (env.field(intent, "mAction")?, env.field(intent, "mCategories")?);
    let data: Ref = env.field(intent, "mData")?;
    let scheme: Ref = env.call(intent, "getScheme", "()Ljava/lang/String;", ())?;
    env.call(filter, "match", text, (action, mime, scheme, data, categories, Ref::NULL))
}

/// If a filter has the action and the categories of an intent. Most filters do not, and need no object then.
fn can_fit(filter: &IntentFilter, action: Option<&str>, categories: &[String]) -> bool {
    action.is_none_or(|a| filter.has_action(a)) && categories.iter().all(|c| filter.has_category(c))
}

/// The categories of an intent.
fn categories(env: &Env, intent: Ref) -> Result<Vec<String>, Thrown> {
    let set: Ref = env.field(intent, "mCategories")?;
    if set.is_null() {
        return Ok(Vec::new());
    }
    java::strings(env, env.call(set, "toArray", "()[Ljava/lang/Object;", ())?)
}

impl Filters {
    fn of(app: &InstalledApp) -> &[Filter] {
        const KINDS: [ComponentKind; 4] = [
            ComponentKind::Activity,
            ComponentKind::Service,
            ComponentKind::Receiver,
            ComponentKind::Provider,
        ];
        app.filters.all.get_or_init(|| {
            let mut made = Vec::new();
            for kind in KINDS {
                for (component, c) in list(app, kind).iter().enumerate() {
                    let filters = 0..c.filters.len();
                    made.extend(filters.map(|index| Filter { kind, component, index }));
                }
            }
            made
        })
    }
}

/// The components of all packages that fit, best first.
pub(super) fn query<'a>(
    env: &Env,
    packages: &'a [Arc<InstalledApp>],
    kind: ComponentKind,
    intent: Ref,
    mime: Option<&str>,
    flags: i64,
) -> Result<Vec<Found<'a>>, Thrown> {
    let mut all = Vec::new();
    for app in packages {
        all.extend(query_in(env, app, kind, intent, mime, flags)?);
    }
    sort(&mut all);
    Ok(all)
}

fn query_in<'a>(
    env: &Env,
    app: &'a Arc<InstalledApp>,
    kind: ComponentKind,
    intent: Ref,
    mime: Option<&str>,
    flags: i64,
) -> Result<Vec<Found<'a>>, Thrown> {
    let selector: Ref = env.field(intent, "mSelector")?;
    let named: Ref = env.field(intent, "mComponent")?;
    let intent = if named.is_null() { selector.non_null().unwrap_or(intent) } else { intent };
    let visible = |c: &Component| app.is_enabled(c) || flags & get::DISABLED != 0;
    if let Some((package, class)) = component_name(env, env.field(intent, "mComponent")?)? {
        let own = package == app.package();
        let found = list(app, kind).iter().find(|c| own && c.name == class && visible(c));
        return Ok(found
            .map(|component| Found { app, component, filter: None, quality: 0 })
            .into_iter()
            .collect());
    }
    let package = java::text_field(env, intent, "mPackage")?;
    if package.as_deref().is_some_and(|p| p != app.package()) {
        return Ok(Vec::new());
    }
    let own_type: Ref = env.field(intent, "mType")?;
    let mime = match mime {
        Some(mime) => env.new_string(mime)?,
        None => own_type,
    };
    let (action, wanted) = (java::text_field(env, intent, "mAction")?, categories(env, intent)?);
    // An intent that says nothing at all fits nothing, unless it names a package.
    if action.is_none() && package.is_none() && mime.is_null() && env.field::<Ref>(intent, "mData")?.is_null()
    {
        return Ok(Vec::new());
    }
    let mut found: Vec<Found> = Vec::new();
    let objects = env.vm().extension::<Objects>();
    for (place, filter) in Filters::of(app).iter().enumerate().filter(|(_, f)| f.kind == kind) {
        let component = &list(app, kind)[filter.component];
        let description = &component.filters[filter.index];
        let no_default = flags & get::DEFAULT_ONLY != 0 && !description.has_category(CATEGORY_DEFAULT);
        if !can_fit(description, action.as_deref(), &wanted)
            || !visible(component)
            || (kind == ComponentKind::Activity && no_default)
        {
            continue;
        }
        let key = (app.filters.number, place);
        let known = objects.0.lock().get(&key).map(|known| known.get(env));
        let object = match known {
            Some(known) => known,
            None => {
                // Two threads can make it at the same time. Both objects are equal.
                let made = env.global(filter_object(env, description)?);
                objects.0.lock().entry(key).or_insert(made).get(env)
            }
        };
        let quality = quality(env, object, intent, mime)?;
        // Another filter of the same component may fit too, but a component counts once.
        if quality >= 0 && !found.iter().any(|f| std::ptr::eq(f.component, component)) {
            found.push(Found { app, component, filter: Some((description, object)), quality });
        }
    }
    Ok(found)
}

/// Puts the best one first.
fn sort(found: &mut [Found<'_>]) {
    found.sort_by_key(|f| std::cmp::Reverse((f.filter.map_or(0, |(d, _)| d.priority), f.quality)));
}

impl<'a> Found<'a> {
    /// The app, as it is in the list of the query.
    pub fn app(&self) -> &'a Arc<InstalledApp> {
        self.app
    }

    /// What others need to open it.
    pub fn permission(&self) -> Option<&'a str> {
        self.component.permission.as_deref()
    }

    /// If nothing speaks for one of two activities. The platform compares these in the same way.
    pub fn is_equal(&self, other: &Self) -> bool {
        let rank = |f: &Self| f.filter.map(|(d, _)| (d.priority, d.has_category(CATEGORY_DEFAULT)));
        rank(self) == rank(other)
    }

    pub fn resolve_info(&self, env: &Env, flags: i64) -> Result<Ref, Thrown> {
        let c = self.component;
        let out = env.new_object("android/content/pm/ResolveInfo", "()V", ())?;
        let field = match c.kind {
            ComponentKind::Activity | ComponentKind::Receiver => "activityInfo",
            ComponentKind::Service => "serviceInfo",
            ComponentKind::Provider => "providerInfo",
        };
        env.set_field(out, field, info::component(env, self.app, c, flags)?)?;
        env.set_field(out, "match", self.quality)?;
        if let Some((filter, object)) = self.filter {
            env.set_field(out, "priority", filter.priority)?;
            env.set_field(out, "isDefault", filter.has_category(CATEGORY_DEFAULT))?;
            env.set_field(out, "labelRes", filter.attributes.resource(attr::LABEL) as i32)?;
            env.set_field(out, "icon", filter.attributes.resource(attr::ICON) as i32)?;
            if flags & get::RESOLVED_FILTER != 0 {
                env.set_field(out, "filter", object)?;
            }
        }
        Ok(out)
    }
}
