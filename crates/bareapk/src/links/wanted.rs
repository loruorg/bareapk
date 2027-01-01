//! Which links an app takes from other programs.

use bareapk_apk::manifest::Manifest;
use serde::{Deserialize, Serialize};

const VIEW: &str = "android.intent.action.VIEW";
const BROWSABLE: &str = "android.intent.category.BROWSABLE";
/// What a browser opens itself, or what means something else on this computer than in the app.
const OTHERS: [&str; 7] = ["about", "blob", "content", "data", "file", "intent", "javascript"];
const LONGEST: usize = 64;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wanted {
    /// Schemes of its own, in lower case.
    pub schemes: Vec<String>,
    /// Hosts of its web addresses. A star at the start stands for everything before the rest.
    pub hosts: Vec<String>,
}

fn is_scheme(text: &str) -> bool {
    let rest = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.');
    text.len() <= LONGEST && text.starts_with(|c: char| c.is_ascii_alphabetic()) && text.chars().all(rest)
}

fn is_web(scheme: &str) -> bool {
    matches!(scheme, "http" | "https")
}

/// The scheme of a link, in lower case.
pub fn scheme_of(link: &str) -> Option<String> {
    let (scheme, _) = link.split_once(':')?;
    (is_scheme(scheme) && !link.chars().any(char::is_control)).then(|| scheme.to_ascii_lowercase())
}

fn host_of(link: &str) -> Option<String> {
    let rest = link.split_once("://")?.1;
    let place = rest.split(['/', '?', '#', '\\']).next()?;
    let host = place.rsplit('@').next()?.split(':').next()?;
    Some(host.to_ascii_lowercase())
}

impl Wanted {
    /// The links for which a browser may open an activity.
    pub fn of(manifest: &Manifest) -> Self {
        let mut wanted = Self::default();
        let open = manifest.activities.iter().filter(|a| a.enabled && a.exported);
        let filters = open.flat_map(|a| &a.filters);
        for filter in filters.filter(|f| f.has_action(VIEW) && f.has_category(BROWSABLE)) {
            let schemes: Vec<_> = filter.schemes.iter().map(|s| s.to_ascii_lowercase()).collect();
            if schemes.iter().any(|s| is_web(s)) {
                wanted.hosts.extend(filter.authorities.iter().map(|a| a.host.to_ascii_lowercase()));
            }
            let own = |s: &String| is_scheme(s) && !is_web(s) && !OTHERS.contains(&s.as_str());
            wanted.schemes.extend(schemes.into_iter().filter(own));
        }
        for list in [&mut wanted.schemes, &mut wanted.hosts] {
            list.sort_unstable();
            list.dedup();
        }
        wanted
    }

    pub fn is_empty(&self) -> bool {
        self.schemes.is_empty() && self.hosts.is_empty()
    }

    pub fn takes(&self, link: &str) -> bool {
        let Some(scheme) = scheme_of(link) else { return false };
        if !is_web(&scheme) {
            return self.schemes.contains(&scheme);
        }
        let Some(host) = host_of(link) else { return false };
        self.hosts
            .iter()
            .any(|known| known.strip_prefix('*').map_or(host == *known, |end| host.ends_with(end)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_told_apart_by_scheme_and_host() {
        let list = |all: &[&str]| all.iter().map(|one| (*one).to_owned()).collect();
        let wanted =
            Wanted { schemes: list(&["org.example", "ex+1"]), hosts: list(&["a.example", "*.b.example"]) };
        for good in [
            "org.example:/back?code=1",
            "ORG.example://x",
            "ex+1:",
            "https://a.example/x",
            "http://A.example:80",
            "https://me@x.b.example?q",
        ] {
            assert!(wanted.takes(good), "{good}");
        }
        for bad in [
            "",
            "org.example",
            "other:/x",
            "https://b.example/",
            "https://a.example.evil/",
            "https://evil/a.example",
            "https://evil\\a.example",
            "org.example:/a\nb",
            "-a:b",
        ] {
            assert!(!wanted.takes(bad), "{bad}");
        }
    }
}
