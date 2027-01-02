//! The cookies of an app. They outlive the browser, which gets them when it starts and gives them back when it ends.

use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
#[cfg(feature = "browser")]
use serde_json::{Value, json};

use crate::url;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// Without a dot before it.
    pub domain: String,
    /// Not for parts of the domain.
    pub is_host_only: bool,
    pub path: String,
    /// Seconds since 1970. None for one that ends with the session.
    pub expires: Option<f64>,
    pub is_secure: bool,
    pub is_http_only: bool,
    pub same_site: Option<String>,
}

/// All cookies, in the order in which they were made.
pub struct Jar {
    file: Option<PathBuf>,
    cookies: Mutex<Vec<Cookie>>,
    /// Milliseconds that the clock of the app is ahead of that of the browser.
    ahead: AtomicI64,
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |t| t.as_secs_f64())
}

impl Cookie {
    /// Reads the value of a `Set-Cookie` header, as if it came from `url`. None if a browser would refuse it. Its dates are by a
    /// clock that is so many seconds ahead.
    pub fn parse(url: &str, header: &str, ahead: f64) -> Option<Cookie> {
        let (kind, host, path) = parts(url)?;
        let mut pieces = header.split(';');
        let first = pieces.next()?.trim();
        let (name, value) = first.split_once('=').unwrap_or(("", first));
        let (name, value) = (name.trim(), value.trim());
        if name.is_empty() && value.is_empty() || first.contains(['\r', '\n', '\0']) {
            return None;
        }
        let folder = path.rfind('/').filter(|at| *at > 0).map_or("/", |at| &path[..at]);
        let mut cookie = Cookie {
            name: name.to_owned(),
            value: value.to_owned(),
            domain: host.clone(),
            is_host_only: true,
            path: folder.to_owned(),
            ..Cookie::default()
        };
        let mut has_age = false;
        for piece in pieces {
            let (key, value) = piece.split_once('=').unwrap_or((piece, ""));
            let value = value.trim();
            match key.trim().to_ascii_lowercase().as_str() {
                "domain" if !value.is_empty() => {
                    let domain = value.trim_start_matches('.').to_ascii_lowercase();
                    let is_own = host == domain || host.ends_with(&format!(".{domain}"));
                    if !is_own || !domain.contains('.') && host != domain {
                        return None;
                    }
                    cookie.is_host_only = false;
                    cookie.domain = domain;
                }
                "path" if value.starts_with('/') => value.clone_into(&mut cookie.path),
                "max-age" => {
                    if let Ok(seconds) = value.parse::<f64>() {
                        has_age = true;
                        cookie.expires = Some(if seconds > 0.0 { now() + seconds } else { 0.0 });
                    }
                }
                "expires" if !has_age => {
                    cookie.expires = read_date(value).map(|end| end - ahead).or(cookie.expires)
                }
                "secure" => cookie.is_secure = true,
                "httponly" => cookie.is_http_only = true,
                "samesite" => {
                    let known = ["Strict", "Lax", "None"].into_iter().find(|k| k.eq_ignore_ascii_case(value));
                    cookie.same_site = known.map(str::to_owned);
                }
                _ => {}
            }
        }
        if cookie.is_secure && kind != "https" {
            return None;
        }
        let secure_only = name.starts_with("__Secure-") || name.starts_with("__Host-");
        (!secure_only || cookie.is_secure).then_some(cookie)
    }

    fn fits(&self, kind: &str, host: &str, path: &str) -> bool {
        let is_host =
            host == self.domain || !self.is_host_only && host.ends_with(&format!(".{}", self.domain));
        let is_path = path == self.path
            || path
                .strip_prefix(&self.path)
                .is_some_and(|rest| self.path.ends_with('/') || rest.starts_with('/'));
        is_host && is_path && (!self.is_secure || kind == "https")
    }

    fn is_alive(&self) -> bool {
        self.expires.is_none_or(|end| end > now())
    }

    fn is_same(&self, other: &Cookie) -> bool {
        (&self.name, &self.domain, &self.path) == (&other.name, &other.domain, &other.path)
    }

    /// In the form of the DevTools protocol.
    #[cfg(feature = "browser")]
    fn for_browser(&self) -> Value {
        let domain = if self.is_host_only { self.domain.clone() } else { format!(".{}", self.domain) };
        let mut out = json!({ "name": self.name, "value": self.value, "path": self.path, "domain": domain,
            "secure": self.is_secure, "httpOnly": self.is_http_only });
        if let Some(end) = self.expires {
            out["expires"] = end.into();
        }
        if let Some(kind) = &self.same_site {
            out["sameSite"] = kind.as_str().into();
        }
        out
    }

    #[cfg(feature = "browser")]
    fn from_browser(value: &Value) -> Option<Cookie> {
        let text = |name: &str| value[name].as_str().map(str::to_owned);
        let is = |name: &str| value[name].as_bool().unwrap_or_default();
        let domain = text("domain")?;
        Some(Cookie {
            name: text("name")?,
            value: text("value")?,
            is_host_only: !domain.starts_with('.'),
            domain: domain.trim_start_matches('.').to_owned(),
            path: text("path").unwrap_or_else(|| "/".into()),
            expires: value["expires"].as_f64().filter(|_| !is("session")),
            is_secure: is("secure"),
            is_http_only: is("httpOnly"),
            same_site: text("sameSite"),
        })
    }
}

/// Scheme, host and path of an address. A text without a scheme is one of `http`, as in Android.
fn parts(address: &str) -> Option<(String, String, String)> {
    let address = if address.contains("://") { address.to_owned() } else { format!("http://{address}") };
    let kind = url::scheme(&address)?;
    let rest = address.split_once("://")?.1;
    let at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = rest[..at].rsplit('@').next()?.split(':').next()?.to_ascii_lowercase();
    let path = rest[at..].split(['?', '#']).next().filter(|p| !p.is_empty()).unwrap_or("/");
    (!host.is_empty()).then(|| (kind, host, path.to_owned()))
}

impl Jar {
    /// Opens the cookies in a file, which does not have to exist. Without a file they live as long as this value.
    pub fn open(file: Option<PathBuf>) -> Self {
        let text = file.as_ref().and_then(|f| std::fs::read(f).ok()).unwrap_or_default();
        let mut cookies: Vec<Cookie> = serde_json::from_slice(&text).unwrap_or_default();
        cookies.retain(Cookie::is_alive);
        Self { file, cookies: Mutex::new(cookies), ahead: AtomicI64::new(0) }
    }

    /// The app has another time than the browser from here on.
    pub fn set_clock_offset(&self, millis: i64) {
        self.ahead.store(millis, Relaxed);
    }

    /// Adds a cookie, or removes it if its time is over. False if a browser would refuse it.
    pub fn set(&self, url: &str, header: &str) -> bool {
        let ahead = self.ahead.load(Relaxed) as f64 / 1000.0;
        let Some(new) = Cookie::parse(url, header, ahead) else { return false };
        let mut cookies = self.cookies.lock();
        let old = cookies.iter().position(|c| c.is_same(&new));
        match (old, new.is_alive()) {
            (Some(at), true) => cookies[at] = new,
            (Some(at), false) => drop(cookies.remove(at)),
            (None, true) => cookies.push(new),
            (None, false) => {}
        }
        true
    }

    /// The value of the `Cookie` header for an address.
    pub fn get(&self, url: &str) -> Option<String> {
        let (kind, host, path) = parts(url)?;
        let cookies = self.cookies.lock();
        let mut fitting: Vec<&Cookie> =
            cookies.iter().filter(|c| c.is_alive() && c.fits(&kind, &host, &path)).collect();
        fitting.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        let pair =
            |c: &&Cookie| if c.name.is_empty() { c.value.clone() } else { format!("{}={}", c.name, c.value) };
        let all: Vec<String> = fitting.iter().map(pair).collect();
        (!all.is_empty()).then(|| all.join("; "))
    }

    pub fn is_empty(&self) -> bool {
        !self.cookies.lock().iter().any(Cookie::is_alive)
    }

    /// Removes all cookies, or those that end with the session. True if there were some.
    pub fn clear(&self, only_of_session: bool) -> bool {
        let mut cookies = self.cookies.lock();
        let before = cookies.len();
        cookies.retain(|c| only_of_session && c.expires.is_some());
        before != cookies.len()
    }

    pub fn remove_expired(&self) {
        self.cookies.lock().retain(Cookie::is_alive);
    }

    /// Writes the file. Cookies of the session are left out, as on a phone.
    pub fn save(&self) -> std::io::Result<()> {
        let Some(file) = &self.file else { return Ok(()) };
        let kept: Vec<Cookie> =
            self.cookies.lock().iter().filter(|c| c.expires.is_some() && c.is_alive()).cloned().collect();
        if kept.is_empty() && !file.exists() {
            return Ok(());
        }
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(file, serde_json::to_vec(&kept).map_err(std::io::Error::other)?)
    }

    #[cfg(feature = "browser")]
    pub(crate) fn for_browser(&self) -> Vec<Value> {
        self.cookies.lock().iter().filter(|c| c.is_alive()).map(Cookie::for_browser).collect()
    }

    #[cfg(feature = "browser")]
    pub(crate) fn replace_from_browser(&self, all: &Value) {
        let Some(all) = all.as_array() else { return };
        *self.cookies.lock() = all.iter().filter_map(Cookie::from_browser).collect();
        // Without a file they still count until the end of the session.
        let _ = self.save();
    }
}

/// Reads a date such as `Wed, 21 Oct 2015 07:28:00 GMT` in all the forms that servers use.
fn read_date(text: &str) -> Option<f64> {
    const MONTHS: [&str; 12] =
        ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let (mut day, mut month, mut year, mut time) = (None, None, None, None);
    for word in text.split([' ', ',', '-', '/']).filter(|w| !w.is_empty()) {
        let lower = word.to_ascii_lowercase();
        if let Some((hour, rest)) = word.split_once(':') {
            let (minute, second) = rest.split_once(':').unwrap_or((rest, "0"));
            time =
                Some((hour.parse::<i64>().ok()?, minute.parse::<i64>().ok()?, second.parse::<i64>().ok()?));
        } else if let Ok(number) = word.parse::<i64>() {
            if day.is_none() && word.len() <= 2 {
                day = Some(number);
            } else if year.is_none() {
                year = Some(match number {
                    0..70 => number + 2000,
                    70..100 => number + 1900,
                    _ => number,
                });
            }
        } else if month.is_none() {
            month = MONTHS.iter().position(|m| lower.starts_with(m)).map(|m| m as i64 + 1);
        }
    }
    let ((hour, minute, second), day, month, year) = (time?, day?, month?, year?);
    if !(1601..=9999).contains(&year) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // Days since 1970 by the usual formula for years that begin in March.
    let (y, m) = if month <= 2 { (year - 1, month + 9) } else { (year, month - 3) };
    let era = y.div_euclid(400);
    let of_era = y - era * 400;
    let days =
        era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + (153 * m + 2) / 5 + day - 1 - 719_468;
    Some((days * 86_400 + hour * 3600 + minute * 60 + second) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(read_date("Wed, 21 Oct 2015 07:28:00 GMT"), Some(1_445_412_480.0));
        assert_eq!(read_date("Sunday, 06-Nov-94 08:49:37 GMT"), Some(784_111_777.0));
        assert_eq!(read_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0.0));
        assert_eq!(read_date("tomorrow"), None);
    }

    #[test]
    fn cookies_go_to_their_pages() {
        let jar = Jar::open(None);
        assert!(jar.is_empty());
        assert!(jar.set("https://www.a.com/x/y", "one=1; Path=/"));
        assert!(jar.set("https://www.a.com/x/y", "two=2; Domain=a.com; Secure"));
        assert!(jar.set("www.a.com", "three=3; Max-Age=100"));
        assert!(!jar.set("https://www.a.com", "no=1; Domain=b.com"));
        assert!(!jar.set("http://www.a.com", "no=1; Secure"));
        assert_eq!(jar.get("https://www.a.com/x/z").as_deref(), Some("two=2; one=1; three=3"));
        assert_eq!(jar.get("http://www.a.com/x/z").as_deref(), Some("one=1; three=3"));
        assert_eq!(jar.get("https://sub.a.com/x/").as_deref(), Some("two=2"));
        assert_eq!(jar.get("https://b.com/"), None);
        assert!(jar.set("https://www.a.com/", "one=; Max-Age=0"));
        assert_eq!(jar.get("http://www.a.com/").as_deref(), Some("three=3"));
        assert!(jar.clear(true));
        assert_eq!(jar.get("https://www.a.com/x/").as_deref(), Some("three=3"));
        assert!(jar.clear(false) && jar.is_empty());
    }

    /// The app computes the end of a cookie with its own clock.
    #[test]
    fn a_cookie_ends_by_the_clock_of_the_app() {
        let jar = Jar::open(None);
        let header = "one=1; Expires=Mon, 09 Sep 2002 01:46:40 GMT";
        assert!(jar.set("http://a.com", header));
        assert_eq!(jar.get("http://a.com"), None);
        // For the app it is the year 2001.
        jar.set_clock_offset((1_000_000_000 - now() as i64) * 1000);
        assert!(jar.set("http://a.com", header));
        assert_eq!(jar.get("http://a.com").as_deref(), Some("one=1"));
    }

    #[test]
    fn cookies_with_a_time_are_kept() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("web/cookies.json");
        let jar = Jar::open(Some(file.clone()));
        jar.set("http://a.com", "short=1");
        jar.set("http://a.com", "long=1; Max-Age=1000");
        jar.save().unwrap();
        assert_eq!(Jar::open(Some(file)).get("http://a.com").as_deref(), Some("long=1"));
    }
}
