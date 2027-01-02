//! Which apps of the phone an app sees. Since Android 11 it has to say in its manifest whom it looks for.

use bareapk_apk::manifest::{IntentFilter, Manifest};

use super::Listed;
use crate::app::InstalledApp;

/// The first version for which an app is made that sees only those that it names.
const ASKS_SINCE: i32 = 30;
const ALL: &str = "android.permission.QUERY_ALL_PACKAGES";

/// If an app with this manifest sees another one by itself.
pub(super) fn sees(own: &Manifest, other: &InstalledApp, listed: &Listed) -> bool {
    own.target_sdk < ASKS_SINCE
        || listed.is_open
        || own.permissions.iter().any(|permission| permission.name == ALL)
        || own.queries.packages.iter().any(|name| name == other.package())
        || has_provider(own, other)
        || own.queries.intents.iter().any(|intent| answers(other, intent))
}

fn has_provider(own: &Manifest, other: &InstalledApp) -> bool {
    let mut offered = other.manifest.providers.iter().flat_map(|provider| &provider.authorities);
    offered.any(|authority| own.queries.providers.contains(authority))
}

/// If a part of an app that others can use accepts an intent of `<queries>`.
fn answers(other: &InstalledApp, intent: &IntentFilter) -> bool {
    let parts = other.manifest.components().filter(|part| part.exported);
    parts.flat_map(|part| &part.filters).any(|filter| fits(filter, intent))
}

/// `IntentFilter.match` with the wildcards that `<queries>` can have.
fn fits(filter: &IntentFilter, intent: &IntentFilter) -> bool {
    const ANY: &str = "*";
    let has_action = intent.actions.iter().all(|action| action == ANY || filter.has_action(action));
    let has_categories = intent.categories.iter().all(|category| filter.has_category(category));
    let scheme = intent.schemes.first().map(String::as_str);
    let mime = intent.types.first().map(String::as_str);
    has_action && !filter.actions.is_empty() && has_categories && has_data(filter, scheme, mime, intent)
}

fn has_data(filter: &IntentFilter, scheme: Option<&str>, mime: Option<&str>, intent: &IntentFilter) -> bool {
    let has_scheme = match scheme {
        Some("*") => !filter.schemes.is_empty(),
        Some(scheme) if filter.schemes.is_empty() => {
            // A filter with types alone takes files, and one without anything takes no address.
            !filter.types.is_empty() && ["content", "file"].contains(&scheme)
        }
        Some(scheme) => filter.schemes.iter().any(|own| own == scheme),
        None => {
            filter.schemes.is_empty() || (mime.is_some() && filter.schemes.iter().any(|own| own == "content"))
        }
    };
    let has_host = match intent.authorities.first() {
        Some(wanted) if !filter.authorities.is_empty() && wanted.host != "*" => {
            filter.authorities.iter().any(|own| own.host == wanted.host)
        }
        _ => true,
    };
    let has_type = match mime {
        Some(mime) => filter.types.iter().any(|own| is_type(own, mime)),
        None => filter.types.is_empty(),
    };
    has_scheme && has_host && has_type
}

/// If one of two types has the other in it, as `image/*` has `image/png`.
fn is_type(one: &str, other: &str) -> bool {
    let (Some((one, one_kind)), Some((other, other_kind))) = (one.split_once('/'), other.split_once('/'))
    else {
        return false;
    };
    let same = |a: &str, b: &str| a == b || a == "*" || b == "*";
    same(one, other) && same(one_kind, other_kind)
}

#[cfg(test)]
mod tests {
    use bareapk_apk::manifest::Authority;

    use super::*;

    fn filter(action: &str, schemes: &[&str], types: &[&str]) -> IntentFilter {
        let all = |texts: &[&str]| texts.iter().map(|text| (*text).to_owned()).collect();
        IntentFilter {
            actions: vec![format!("android.intent.action.{action}")],
            schemes: all(schemes),
            types: all(types),
            ..IntentFilter::default()
        }
    }

    #[test]
    fn a_question_finds_the_filters_of_others() {
        let browser = filter("VIEW", &["http", "https"], &[]);
        assert!(fits(&browser, &filter("VIEW", &["https"], &[])));
        assert!(fits(&browser, &filter("VIEW", &["*"], &[])));
        assert!(!fits(&browser, &filter("VIEW", &["tel"], &[])));
        assert!(!fits(&browser, &filter("SEND", &["https"], &[])));
        assert!(!fits(&browser, &filter("VIEW", &[], &["text/plain"])));
        let host = |name: &str| vec![Authority { host: name.to_owned(), port: None }];
        let page = IntentFilter { authorities: host("example.com"), ..filter("VIEW", &["https"], &[]) };
        assert!(fits(&browser, &page) && fits(&page, &page));
        assert!(!fits(&page, &IntentFilter { authorities: host("example.org"), ..page.clone() }));

        let share = filter("SEND", &[], &["image/*", "text/plain"]);
        assert!(fits(&share, &filter("SEND", &[], &["image/png"])));
        assert!(fits(&share, &filter("SEND", &[], &["*/*"])));
        assert!(
            !fits(&share, &filter("SEND", &[], &["audio/mpeg"])) && !fits(&share, &filter("SEND", &[], &[]))
        );

        let any = IntentFilter { actions: vec!["*".to_owned()], ..IntentFilter::default() };
        assert!(fits(&filter("MAIN", &[], &[]), &any));
    }
}
