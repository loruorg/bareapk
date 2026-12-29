//! Activities, services, receivers and providers.

use super::attr;
use super::element::{Attributes, Element};
use super::filter::IntentFilter;
use crate::res::{Value, kind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ComponentKind {
    Activity,
    Service,
    Receiver,
    Provider,
}

/// A `<meta-data>` or `<property>`.
#[derive(Clone, Debug, PartialEq)]
pub struct MetaData {
    pub name: String,
    /// The value with references followed. For `android:resource` it is the resource ID itself.
    pub value: Value,
    pub text: Option<String>,
}

/// One rule of `<path-permission>` or `<grant-uri-permission>`.
#[derive(Clone, Debug, PartialEq)]
pub struct PathRule {
    pub path: super::filter::Pattern,
    pub read: Option<String>,
    pub write: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Component {
    pub kind: ComponentKind,
    /// Full class name.
    pub name: String,
    /// For an `<activity-alias>`, the activity that runs.
    pub target: Option<String>,
    /// The split APK that has the component.
    pub split: Option<String>,
    pub process: String,
    pub enabled: bool,
    pub exported: bool,
    /// The permission that callers need. A provider can have one for each direction.
    pub permission: Option<String>,
    pub read_permission: Option<String>,
    pub write_permission: Option<String>,
    /// Names of a provider.
    pub authorities: Vec<String>,
    pub grant_uri: bool,
    pub grants: Vec<PathRule>,
    pub path_permissions: Vec<PathRule>,
    pub filters: Vec<IntentFilter>,
    pub meta_data: Vec<MetaData>,
    pub properties: Vec<MetaData>,
    /// Everything that the element says, for example its theme and launch mode.
    pub attributes: Attributes,
}

/// What components take over from their application.
pub(super) struct Context<'a> {
    pub package: &'a str,
    pub process: &'a str,
    pub permission: Option<&'a str>,
    pub split: Option<&'a str>,
    pub target_sdk: i32,
}

/// The full name of a class. `.Main` and `Main` are below the package.
pub(super) fn class_name(package: &str, name: &str) -> String {
    if name.starts_with('.') {
        format!("{package}{name}")
    } else if name.contains('.') || name.is_empty() {
        name.to_owned()
    } else {
        format!("{package}.{name}")
    }
}

/// The full name of a process or task. `:remote` belongs to the package.
pub(super) fn process_name(package: &str, name: &str) -> String {
    if name.starts_with(':') { format!("{package}{name}") } else { name.to_owned() }
}

pub(super) fn meta_data(element: &Element, tag: &str) -> Vec<MetaData> {
    let one = |child: &Element| {
        let a = &child.attributes;
        let name = a.name(attr::NAME)?.to_owned();
        if let Some(id) = a.get(attr::RESOURCE).map(|a| a.resource).filter(|id| *id != 0) {
            return Some(MetaData { name, value: Value::reference(id), text: None });
        }
        let value = a.get(attr::VALUE)?;
        Some(MetaData { name, value: value.value, text: value.text.clone() })
    };
    element.children(tag).filter_map(one).collect()
}

fn path_rules(element: &Element, tag: &str) -> Vec<PathRule> {
    use super::filter::{Match, Pattern};
    let mut out = Vec::new();
    for child in element.children(tag) {
        let a = &child.attributes;
        let name = |id| a.name(id).map(str::to_owned);
        let both = name(attr::PERMISSION);
        for (kind, id) in [
            (Match::Literal, attr::PATH),
            (Match::Prefix, attr::PATH_PREFIX),
            (Match::Glob, attr::PATH_PATTERN),
            (Match::Advanced, attr::PATH_ADVANCED_PATTERN),
            (Match::Suffix, attr::PATH_SUFFIX),
        ] {
            if let Some(text) = name(id) {
                out.push(PathRule {
                    path: Pattern { kind, text },
                    read: name(attr::READ_PERMISSION).or_else(|| both.clone()),
                    write: name(attr::WRITE_PERMISSION).or_else(|| both.clone()),
                });
            }
        }
    }
    out
}

impl Component {
    /// Reads an element. `None` when it has no class name, which the platform refuses.
    pub(super) fn read(kind: ComponentKind, element: &Element, context: &Context) -> Option<Self> {
        let a = &element.attributes;
        let name = class_name(context.package, a.name(attr::NAME)?);
        let filters: Vec<_> = element.children("intent-filter").map(IntentFilter::read).collect();
        let own = |id| a.name(id).map(str::to_owned);
        let mut out = Self {
            kind,
            name,
            target: a.name(attr::TARGET_ACTIVITY).map(|name| class_name(context.package, name)),
            split: context.split.map(str::to_owned),
            process: a
                .name(attr::PROCESS)
                .map_or_else(|| context.process.to_owned(), |name| process_name(context.package, name)),
            enabled: a.bool(attr::ENABLED).unwrap_or(true),
            exported: a.bool(attr::EXPORTED).unwrap_or_else(|| match kind {
                // Old apps shared their providers unless they said no.
                ComponentKind::Provider => context.target_sdk < 17,
                _ => !filters.is_empty(),
            }),
            // An empty text removes the permission of the application.
            permission: match a.get(attr::PERMISSION) {
                Some(_) => own(attr::PERMISSION),
                None => context.permission.map(str::to_owned),
            },
            read_permission: None,
            write_permission: None,
            authorities: Vec::new(),
            grant_uri: a.bool(attr::GRANT_URI_PERMISSIONS).unwrap_or(false),
            grants: path_rules(element, "grant-uri-permission"),
            path_permissions: path_rules(element, "path-permission"),
            meta_data: meta_data(element, "meta-data"),
            properties: meta_data(element, "property"),
            filters,
            attributes: a.clone(),
        };
        if kind == ComponentKind::Provider {
            let names = a.name(attr::AUTHORITIES).unwrap_or_default();
            out.authorities = names.split(';').filter(|n| !n.is_empty()).map(str::to_owned).collect();
            out.read_permission = own(attr::READ_PERMISSION).or_else(|| out.permission.clone());
            out.write_permission = own(attr::WRITE_PERMISSION).or_else(|| out.permission.clone());
            out.grant_uri |= !out.grants.is_empty();
        }
        Some(out)
    }

    /// An alias has what its activity has, except for its own name, texts, pictures, filters and access.
    pub(super) fn inherit(&mut self, target: &Self) {
        let own = [
            attr::LABEL,
            attr::ICON,
            attr::ROUND_ICON,
            attr::LOGO,
            attr::BANNER,
            attr::DESCRIPTION,
            attr::ENABLED,
            attr::EXPORTED,
            attr::PERMISSION,
        ];
        self.attributes.inherit(&target.attributes, &own);
        self.process.clone_from(&target.process);
    }

    /// Whether the home screen shows the activity.
    pub fn is_launcher(&self) -> bool {
        let main = |f: &IntentFilter| {
            f.has_action("android.intent.action.MAIN")
                && (f.has_category("android.intent.category.LAUNCHER")
                    || f.has_category("android.intent.category.LEANBACK_LAUNCHER"))
        };
        self.kind == ComponentKind::Activity && self.filters.iter().any(main)
    }
}

impl MetaData {
    pub fn is_resource(&self) -> bool {
        self.value.kind == kind::REFERENCE
    }
}
