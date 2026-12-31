//! The servers of those who make browsers. A browser asks them for updates, dictionaries, search suggestions and much more, and
//! each version finds new reasons. The arguments of the start turn most of that off, and this is the net for the rest: such a
//! server is reached only when a page has asked for it.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use crate::url::host_and_port;

/// Domains of Google, Brave and Microsoft that their browsers contact.
const DOMAINS: [&str; 25] = [
    "google.com",
    "googleapis.com",
    "googleusercontent.com",
    "gstatic.com",
    "gvt1.com",
    "gvt2.com",
    "withgoogle.com",
    "chrome.com",
    "chromium.org",
    "brave.com",
    "bravesoftware.com",
    "microsoft.com",
    "microsoftonline.com",
    "windows.com",
    "windows.net",
    "bing.com",
    "bing.net",
    "msn.com",
    "msedge.net",
    "azureedge.net",
    "live.com",
    "office.com",
    "office.net",
    "skype.com",
    "trafficmanager.net",
];

/// The browser tells about a WebSocket at the same time as it connects, so the word of the page can come a moment later.
const PATIENCE: Duration = Duration::from_secs(2);

fn is_of_a_maker(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    DOMAINS
        .iter()
        .any(|domain| host.strip_suffix(domain).is_some_and(|rest| rest.is_empty() || rest.ends_with('.')))
}

/// Which of these servers pages have asked for.
#[derive(Default)]
pub(super) struct Wanted {
    hosts: Mutex<HashSet<String>>,
    news: Condvar,
}

impl Wanted {
    /// A page asks for an address.
    pub fn add(&self, url: &str) {
        let Some((host, _)) = host_and_port(url).filter(|(host, _)| is_of_a_maker(host)) else { return };
        if self.hosts.lock().insert(host.to_ascii_lowercase()) {
            self.news.notify_all();
        }
    }

    /// Whether the browser may connect to a server.
    pub fn allows(&self, host: &str) -> bool {
        if !is_of_a_maker(host) {
            return true;
        }
        let (host, end) = (host.to_ascii_lowercase(), Instant::now() + PATIENCE);
        let mut hosts = self.hosts.lock();
        while !hosts.contains(&host) {
            if self.news.wait_until(&mut hosts, end).timed_out() {
                return hosts.contains(&host);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_page_opens_the_way_to_a_maker() {
        for (host, is_theirs) in [
            ("www.google.com", true),
            ("GOOGLE.com", true),
            ("usage-ping.brave.com", true),
            ("notgoogle.com", false),
            ("google.com.example.org", false),
            ("127.0.0.1", false),
        ] {
            assert_eq!(is_of_a_maker(host), is_theirs, "{host}");
        }
        let wanted = Wanted::default();
        assert!(wanted.allows("example.org"));
        wanted.add("https://fonts.GStatic.com/a.woff2");
        assert!(wanted.allows("fonts.gstatic.com") && wanted.hosts.lock().len() == 1);
        std::thread::scope(|scope| {
            let late = scope.spawn(|| wanted.allows("www.bing.com"));
            std::thread::sleep(Duration::from_millis(50));
            wanted.add("wss://www.bing.com/socket");
            assert!(late.join().unwrap());
        });
        assert!(!wanted.allows("edge.microsoft.com"));
    }
}
