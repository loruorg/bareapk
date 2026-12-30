//! Which components of the app an intent reaches. The comparison itself is `IntentFilter.match` of the platform.

use std::sync::OnceLock;

use bareapk_apk::manifest::{Component, ComponentKind, IntentFilter, Match, attr};
use bareapk_vm::{Env, Global, Ref, Thrown};

use super::component_name;
use super::info::{self, get};
use crate::java;
use crate::session::Session;

const CATEGORY_DEFAULT: &str = "android.intent.category.DEFAULT";

/// `IntentFilter` objects for the manifest, made when they are first needed.
#[derive(Default)]
pub(super) struct Intents(OnceLock<Vec<Filter>>);

struct Filter {
    kind: ComponentKind,
    /// Position of the component in its list, and of the filter in the component.
    component: usize,
    index: usize,
    object: Global,
}

/// A component that fits an intent.
pub(super) struct Found<'a> {
    component: &'a Component,
    /// The filter that fits, or none for an intent that names the component.
    filter: Option<(&'a IntentFilter, Ref)>,
    quality: i32,
}

fn list(session: &Session, kind: ComponentKind) -> &[Component] {
    let m = &session.app.manifest;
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

impl Intents {
    fn filters(&self, env: &Env, session: &Session) -> Result<&[Filter], Thrown> {
        if let Some(filters) = self.0.get() {
            return Ok(filters);
        }
        let mut made = Vec::new();
        for kind in [
            ComponentKind::Activity,
            ComponentKind::Service,
            ComponentKind::Receiver,
            ComponentKind::Provider,
        ] {
            for (component, c) in list(session, kind).iter().enumerate() {
                for (index, filter) in c.filters.iter().enumerate() {
                    let object = env.global(filter_object(env, filter)?);
                    made.push(Filter { kind, component, index, object });
                }
            }
        }
        // Two threads can make the list at the same time. Both lists are equal.
        Ok(self.0.get_or_init(|| made))
    }

    /// The components that fit, best first.
    pub fn query<'a>(
        &self,
        env: &Env,
        session: &'a Session,
        kind: ComponentKind,
        intent: Ref,
        mime: Option<&str>,
        flags: i64,
    ) -> Result<Vec<Found<'a>>, Thrown> {
        let selector: Ref = env.field(intent, "mSelector")?;
        let named: Ref = env.field(intent, "mComponent")?;
        let intent = if named.is_null() { selector.non_null().unwrap_or(intent) } else { intent };
        let visible = |c: &Component| session.app.is_enabled(c) || flags & get::DISABLED != 0;
        if let Some((package, class)) = component_name(env, env.field(intent, "mComponent")?)? {
            let own = package == session.app.package();
            let found = list(session, kind).iter().find(|c| own && c.name == class && visible(c));
            return Ok(found
                .map(|component| Found { component, filter: None, quality: 0 })
                .into_iter()
                .collect());
        }
        if java::text_field(env, intent, "mPackage")?.is_some_and(|p| p != session.app.package()) {
            return Ok(Vec::new());
        }
        let own_type: Ref = env.field(intent, "mType")?;
        let mime = match mime {
            Some(mime) => env.new_string(mime)?,
            None => own_type,
        };
        let mut found: Vec<Found> = Vec::new();
        for filter in self.filters(env, session)?.iter().filter(|f| f.kind == kind) {
            let component = &list(session, kind)[filter.component];
            let description = &component.filters[filter.index];
            let no_default = flags & get::DEFAULT_ONLY != 0 && !description.has_category(CATEGORY_DEFAULT);
            if !visible(component) || (kind == ComponentKind::Activity && no_default) {
                continue;
            }
            let object = filter.object.get(env);
            let quality = quality(env, object, intent, mime)?;
            // Another filter of the same component may fit too, but a component counts once.
            if quality >= 0 && !found.iter().any(|f| std::ptr::eq(f.component, component)) {
                found.push(Found { component, filter: Some((description, object)), quality });
            }
        }
        found.sort_by_key(|f| std::cmp::Reverse((f.filter.map_or(0, |(d, _)| d.priority), f.quality)));
        Ok(found)
    }
}

impl Found<'_> {
    /// If nothing speaks for one of two activities. The platform compares these in the same way.
    pub fn is_equal(&self, other: &Self) -> bool {
        let rank = |f: &Self| f.filter.map(|(d, _)| (d.priority, d.has_category(CATEGORY_DEFAULT)));
        rank(self) == rank(other)
    }

    pub fn resolve_info(&self, env: &Env, session: &Session, flags: i64) -> Result<Ref, Thrown> {
        let c = self.component;
        let out = env.new_object("android/content/pm/ResolveInfo", "()V", ())?;
        let field = match c.kind {
            ComponentKind::Activity | ComponentKind::Receiver => "activityInfo",
            ComponentKind::Service => "serviceInfo",
            ComponentKind::Provider => "providerInfo",
        };
        env.set_field(out, field, info::component(env, session, c, flags)?)?;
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
