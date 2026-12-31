//! `AndroidManifest.xml` as a description of a package.

pub mod attr;
mod component;
mod element;
mod filter;
#[cfg(test)]
mod tests;

pub use component::{Component, ComponentKind, MetaData, PathRule};
pub use element::{Attribute, Attributes, Element};
pub use filter::{Authority, IntentFilter, Match, Pattern};

use crate::res::{AssetManager, Cookie};
use crate::{Error, Result};
use component::{Context, class_name, meta_data, process_name};

const WHAT: &str = "manifest";

/// A permission that the app asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsesPermission {
    pub name: String,
    /// The oldest and the newest platform that is asked.
    pub min_sdk: Option<i32>,
    pub max_sdk: Option<i32>,
    /// `neverForLocation` and other flags.
    pub flags: i32,
    /// Only a device with all of these features is asked.
    pub features: Vec<String>,
    /// A device with one of these features is not asked.
    pub absent_features: Vec<String>,
    /// The manifest does not name it. Another permission brings it.
    pub implied: bool,
}

impl UsesPermission {
    fn read(name: String, element: &Element) -> Self {
        let a = &element.attributes;
        let features = |id, tag| {
            let children = element.children(tag).filter_map(|child| child.attributes.name(attr::NAME));
            a.name(id).into_iter().chain(children).map(str::to_owned).collect()
        };
        Self {
            name,
            min_sdk: sdk(a, attr::MIN_SDK_VERSION),
            max_sdk: a.int(attr::MAX_SDK_VERSION).filter(|sdk| *sdk != 0),
            flags: a.int(attr::USES_PERMISSION_FLAGS).unwrap_or(0),
            features: features(attr::REQUIRED_FEATURE, "required-feature"),
            absent_features: features(attr::REQUIRED_NOT_FEATURE, "required-not-feature"),
            implied: false,
        }
    }

    /// If a device is asked for it.
    pub fn is_for(&self, sdk: i32, has_feature: impl Fn(&str) -> bool) -> bool {
        self.min_sdk.is_none_or(|min| min <= sdk)
            && self.max_sdk.is_none_or(|max| max >= sdk)
            && self.features.iter().all(|name| has_feature(name))
            && !self.absent_features.iter().any(|name| has_feature(name))
    }
}

/// A permission, group or tree that the app defines.
#[derive(Clone, Debug, PartialEq)]
pub struct Permission {
    pub name: String,
    pub group: Option<String>,
    /// Level and flags, as `PermissionInfo.protectionLevel` has them.
    pub protection: i32,
    pub attributes: Attributes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Feature {
    /// Absent for a version of OpenGL ES.
    pub name: Option<String>,
    pub version: i32,
    pub gl_es: i32,
    pub required: bool,
}

/// A library outside of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsesLibrary {
    pub name: String,
    pub required: bool,
    /// A public library of machine code, not of classes.
    pub native: bool,
}

/// Other apps that the app wants to see.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Queries {
    pub packages: Vec<String>,
    pub intents: Vec<IntentFilter>,
    pub providers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Instrumentation {
    pub name: String,
    pub target_package: String,
    pub attributes: Attributes,
    pub meta_data: Vec<MetaData>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Application {
    /// Class name of the `Application`, if the app has its own.
    pub name: Option<String>,
    pub process: String,
    pub permission: Option<String>,
    pub enabled: bool,
    pub debuggable: bool,
    /// Whether the APK has DEX files.
    pub has_code: bool,
    /// Whether libraries are unpacked, or `None` when the app leaves it to the platform.
    pub extract_native_libs: Option<bool>,
    pub component_factory: Option<String>,
    pub backup_agent: Option<String>,
    pub libraries: Vec<UsesLibrary>,
    pub meta_data: Vec<MetaData>,
    pub properties: Vec<MetaData>,
    pub attributes: Attributes,
}

/// A package: the base APK, together with the components of its splits.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Manifest {
    pub package: String,
    /// Name of a split APK. `None` for the base.
    pub split: Option<String>,
    pub config_for: Option<String>,
    pub version_code: i64,
    pub version_name: Option<String>,
    pub shared_user: Option<String>,
    pub min_sdk: i32,
    pub target_sdk: i32,
    pub max_sdk: Option<i32>,
    pub compile_sdk: i32,
    /// Not all of them are for each device: see [`UsesPermission::is_for`].
    pub permissions: Vec<UsesPermission>,
    pub defined_permissions: Vec<Permission>,
    pub permission_groups: Vec<Permission>,
    pub features: Vec<Feature>,
    pub queries: Queries,
    pub protected_broadcasts: Vec<String>,
    pub instrumentation: Vec<Instrumentation>,
    pub application: Application,
    pub activities: Vec<Component>,
    pub services: Vec<Component>,
    pub receivers: Vec<Component>,
    pub providers: Vec<Component>,
    /// Everything that `<manifest>` and `<supports-screens>` say.
    pub attributes: Attributes,
    pub screens: Attributes,
}

/// An SDK version. A code name of a platform in development counts as newer than all.
fn sdk(a: &Attributes, id: u32) -> Option<i32> {
    const DEVELOPMENT: i32 = 10_000;
    a.int(id).or_else(|| a.name(id).map(|_| DEVELOPMENT))
}

impl Manifest {
    /// Reads the manifest of an APK in the list of the asset manager, with texts for its configuration.
    pub fn read(assets: &mut AssetManager, cookie: Cookie) -> Result<Self> {
        Self::from_element(&Element::read(assets, cookie)?)
    }

    pub fn from_element(root: &Element) -> Result<Self> {
        let bad = |detail: String| Error::malformed(WHAT, detail);
        if root.name != "manifest" {
            return Err(bad(format!("the root element is <{}>", root.name)));
        }
        let a = &root.attributes;
        let package = a.plain("package").unwrap_or_default().to_owned();
        let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.');
        if package.is_empty() || !package.chars().all(allowed) || package.contains("..") {
            return Err(bad(format!("the package name {package:?} is not allowed")));
        }
        let mut out = Self {
            split: a.plain("split").filter(|s| !s.is_empty()).map(str::to_owned),
            config_for: a.plain("configForSplit").filter(|s| !s.is_empty()).map(str::to_owned),
            version_code: i64::from(a.int(attr::VERSION_CODE).unwrap_or(0) as u32)
                | i64::from(a.int(attr::VERSION_CODE_MAJOR).unwrap_or(0)) << 32,
            version_name: a.text(attr::VERSION_NAME),
            shared_user: a.name(attr::SHARED_USER_ID).map(str::to_owned),
            compile_sdk: a.int(attr::COMPILE_SDK_VERSION).unwrap_or(0),
            min_sdk: 1,
            attributes: a.clone(),
            package,
            ..Self::default()
        };
        if let Some(uses) = root.child("uses-sdk") {
            out.min_sdk = sdk(&uses.attributes, attr::MIN_SDK_VERSION).unwrap_or(1);
            out.max_sdk = sdk(&uses.attributes, attr::MAX_SDK_VERSION);
            out.target_sdk = sdk(&uses.attributes, attr::TARGET_SDK_VERSION).unwrap_or(0);
        }
        // Without a target, or with 0, the app is made for its oldest platform.
        if out.target_sdk == 0 {
            out.target_sdk = out.min_sdk;
        }
        for element in &root.children {
            out.read_child(element);
        }
        let application = root.child("application");
        if let Some(element) = application {
            out.read_application(element);
        }
        Ok(out)
    }

    /// The same permission can be there more than once, for different devices.
    fn add_permission(&mut self, permission: UsesPermission) {
        if !self.permissions.contains(&permission) {
            self.permissions.push(permission);
        }
    }

    fn read_child(&mut self, element: &Element) {
        let a = &element.attributes;
        let name = || a.name(attr::NAME).map(str::to_owned);
        match element.name.as_str() {
            "uses-permission" | "uses-permission-sdk-23" | "uses-permission-sdk-m" => {
                if let Some(name) = name() {
                    self.add_permission(UsesPermission::read(name, element));
                }
            }
            "permission" | "permission-tree" | "permission-group" => {
                let Some(name) = name() else { return };
                let one = Permission {
                    name,
                    group: a.name(attr::PERMISSION_GROUP).map(str::to_owned),
                    protection: a.int(attr::PROTECTION_LEVEL).unwrap_or(0),
                    attributes: a.clone(),
                };
                let list = if element.name == "permission-group" {
                    &mut self.permission_groups
                } else {
                    &mut self.defined_permissions
                };
                list.push(one);
            }
            "uses-feature" => {
                self.features.push(Feature {
                    name: name(),
                    version: a.int(attr::VERSION).unwrap_or(0),
                    gl_es: a.int(attr::GL_ES_VERSION).unwrap_or(0),
                    required: a.bool(attr::REQUIRED).unwrap_or(true),
                });
            }
            "queries" => {
                for child in &element.children {
                    let a = &child.attributes;
                    match child.name.as_str() {
                        "package" => self.queries.packages.extend(a.name(attr::NAME).map(str::to_owned)),
                        "intent" => self.queries.intents.push(IntentFilter::read(child)),
                        "provider" => {
                            let names = a.name(attr::AUTHORITIES).unwrap_or_default();
                            self.queries.providers.extend(names.split(';').map(str::to_owned));
                        }
                        _ => {}
                    }
                }
            }
            "protected-broadcast" => self.protected_broadcasts.extend(name()),
            "supports-screens" => self.screens = a.clone(),
            "instrumentation" => {
                if let Some(name) = name() {
                    self.instrumentation.push(Instrumentation {
                        name: class_name(&self.package, &name),
                        target_package: a.name(attr::TARGET_PACKAGE).unwrap_or(&self.package).to_owned(),
                        attributes: a.clone(),
                        meta_data: meta_data(element, "meta-data"),
                    });
                }
            }
            _ => {}
        }
    }

    fn read_application(&mut self, element: &Element) {
        let a = &element.attributes;
        let class = |id| a.name(id).map(|name| class_name(&self.package, name));
        let app = Application {
            name: class(attr::NAME),
            process: a
                .name(attr::PROCESS)
                .map_or_else(|| self.package.clone(), |name| process_name(&self.package, name)),
            permission: a.name(attr::PERMISSION).map(str::to_owned),
            enabled: a.bool(attr::ENABLED).unwrap_or(true),
            debuggable: a.bool(attr::DEBUGGABLE).unwrap_or(false),
            has_code: a.bool(attr::HAS_CODE).unwrap_or(true),
            extract_native_libs: a.bool(attr::EXTRACT_NATIVE_LIBS),
            component_factory: class(attr::APP_COMPONENT_FACTORY),
            backup_agent: class(attr::BACKUP_AGENT),
            libraries: libraries(element),
            meta_data: meta_data(element, "meta-data"),
            properties: meta_data(element, "property"),
            attributes: a.clone(),
        };
        let context = Context {
            package: &self.package,
            process: &app.process,
            permission: app.permission.as_deref(),
            split: self.split.as_deref(),
            target_sdk: self.target_sdk,
        };
        let read = |kind, tag| -> Vec<Component> {
            element.children(tag).filter_map(|child| Component::read(kind, child, &context)).collect()
        };
        let mut activities = read(ComponentKind::Activity, "activity");
        let mut aliases = read(ComponentKind::Activity, "activity-alias");
        // An alias of an activity that does not exist is an error of the app, and the platform leaves it out.
        aliases.retain_mut(|alias| {
            let target = activities.iter().find(|a| Some(&a.name) == alias.target.as_ref());
            target.map(|target| alias.inherit(target)).is_some()
        });
        activities.extend(aliases);
        self.services = read(ComponentKind::Service, "service");
        self.receivers = read(ComponentKind::Receiver, "receiver");
        self.providers = read(ComponentKind::Provider, "provider");
        self.activities = activities;
        self.application = app;
    }

    /// Adds the components of a split APK.
    pub fn add_split(&mut self, split: Self) {
        for (list, more) in [
            (&mut self.activities, split.activities),
            (&mut self.services, split.services),
            (&mut self.receivers, split.receivers),
            (&mut self.providers, split.providers),
        ] {
            for component in more {
                if !list.iter().any(|c| c.name == component.name) {
                    list.push(component);
                }
            }
        }
        split.permissions.into_iter().for_each(|permission| self.add_permission(permission));
        for library in split.application.libraries {
            if !self.application.libraries.iter().any(|l| l.name == library.name) {
                self.application.libraries.push(library);
            }
        }
        self.application.meta_data.extend(split.application.meta_data);
    }

    /// The activity that opens when the user taps the icon of the app.
    pub fn main_activity(&self) -> Option<&Component> {
        self.activities.iter().find(|a| a.enabled && a.is_launcher())
    }

    pub fn components(&self) -> impl Iterator<Item = &Component> {
        self.activities.iter().chain(&self.services).chain(&self.receivers).chain(&self.providers)
    }
}

fn libraries(application: &Element) -> Vec<UsesLibrary> {
    let mut out: Vec<UsesLibrary> = Vec::new();
    for element in &application.children {
        let native = match element.name.as_str() {
            "uses-library" => false,
            "uses-native-library" => true,
            _ => continue,
        };
        let a = &element.attributes;
        let Some(name) = a.name(attr::NAME).map(str::to_owned) else { continue };
        let required = a.bool(attr::REQUIRED).unwrap_or(true);
        match out.iter_mut().find(|l| l.name == name && l.native == native) {
            // Once required, always required.
            Some(known) => known.required |= required,
            None => out.push(UsesLibrary { name, required, native }),
        }
    }
    out
}
