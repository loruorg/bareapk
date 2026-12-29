//! Intent filters.

use super::attr;
use super::element::{Attributes, Element};

/// How a path, or the part of an address behind its scheme, is compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Match {
    Literal,
    Prefix,
    /// `.` and `*`, as `PatternMatcher.PATTERN_SIMPLE_GLOB` has it.
    Glob,
    Advanced,
    Suffix,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    pub kind: Match,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authority {
    pub host: String,
    pub port: Option<u16>,
}

/// What a component can be started with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IntentFilter {
    pub priority: i32,
    pub order: i32,
    pub auto_verify: bool,
    pub actions: Vec<String>,
    pub categories: Vec<String>,
    pub schemes: Vec<String>,
    pub authorities: Vec<Authority>,
    pub paths: Vec<Pattern>,
    pub scheme_parts: Vec<Pattern>,
    pub types: Vec<String>,
    pub mime_groups: Vec<String>,
    /// Label and icon of the filter.
    pub attributes: Attributes,
}

fn add<T: PartialEq>(list: &mut Vec<T>, item: Option<T>) {
    if let Some(item) = item
        && !list.contains(&item)
    {
        list.push(item);
    }
}

impl IntentFilter {
    pub(super) fn read(element: &Element) -> Self {
        let a = &element.attributes;
        let mut out = Self {
            priority: a.int(attr::PRIORITY).unwrap_or(0),
            order: a.int(attr::ORDER).unwrap_or(0),
            auto_verify: a.bool(attr::AUTO_VERIFY).unwrap_or(false),
            attributes: a.clone(),
            ..Self::default()
        };
        for child in &element.children {
            let a = &child.attributes;
            let name = || a.name(attr::NAME).map(str::to_owned);
            match child.name.as_str() {
                "action" => add(&mut out.actions, name()),
                "category" => add(&mut out.categories, name()),
                "data" => out.add_data(a),
                _ => {}
            }
        }
        out
    }

    fn add_data(&mut self, a: &Attributes) {
        let text = |id| a.name(id).map(str::to_owned);
        let pattern = |kind, id| text(id).map(|text| Pattern { kind, text });
        add(&mut self.types, text(attr::MIME_TYPE));
        add(&mut self.mime_groups, text(attr::MIME_GROUP));
        add(&mut self.schemes, text(attr::SCHEME));
        for (kind, id) in [
            (Match::Literal, attr::SSP),
            (Match::Prefix, attr::SSP_PREFIX),
            (Match::Glob, attr::SSP_PATTERN),
            (Match::Advanced, attr::SSP_ADVANCED_PATTERN),
            (Match::Suffix, attr::SSP_SUFFIX),
        ] {
            add(&mut self.scheme_parts, pattern(kind, id));
        }
        let port = a.text(attr::PORT).and_then(|port| port.parse().ok());
        add(&mut self.authorities, text(attr::HOST).map(|host| Authority { host, port }));
        for (kind, id) in [
            (Match::Literal, attr::PATH),
            (Match::Prefix, attr::PATH_PREFIX),
            (Match::Glob, attr::PATH_PATTERN),
            (Match::Advanced, attr::PATH_ADVANCED_PATTERN),
            (Match::Suffix, attr::PATH_SUFFIX),
        ] {
            add(&mut self.paths, pattern(kind, id));
        }
    }

    pub fn has_action(&self, action: &str) -> bool {
        self.actions.iter().any(|a| a == action)
    }

    pub fn has_category(&self, category: &str) -> bool {
        self.categories.iter().any(|c| c == category)
    }
}
