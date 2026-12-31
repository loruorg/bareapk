//! What a run of the scripts prints.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;

use super::stops::Stops;

/// What an app may use before the report names it.
pub struct Limits {
    pub first_ms: u64,
    pub private_mb: u64,
    pub resident_mb: u64,
    pub cpu_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self { first_ms: 110, private_mb: 8, resident_mb: 14, cpu_ms: 120 }
    }
}

/// What an app uses that nobody touches.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Use {
    pub private_mb: u64,
    pub resident_mb: u64,
    pub cpu_ms: u64,
}

/// The result of one app.
#[derive(Debug, Default)]
pub struct Row {
    pub name: String,
    /// The first line that failed, and why.
    pub failure: Option<String>,
    pub first_ms: Option<u64>,
    pub used: Option<Use>,
    pub missing: Vec<String>,
}

impl Row {
    /// Names of the limits that it does not keep.
    pub fn over(&self, limits: &Limits) -> Vec<&'static str> {
        let used = self.used.unwrap_or_default();
        let all = [
            ("first picture", self.first_ms.unwrap_or(0), limits.first_ms),
            ("private memory", used.private_mb, limits.private_mb),
            ("resident memory", used.resident_mb, limits.resident_mb),
            ("processor time", used.cpu_ms, limits.cpu_ms),
        ];
        all.iter().filter(|(_, value, limit)| value > limit).map(|(name, _, _)| *name).collect()
    }

    pub fn line(&self, limits: &Limits) -> String {
        let number = |value: Option<u64>| value.map_or("-".to_owned(), |v| v.to_string());
        let mut out = format!(
            "{:46.46} {:6} {:>5} ms {:>4} MB {:>4} MB {:>5} ms",
            self.name,
            if self.failure.is_some() { "FAILED" } else { "passed" },
            number(self.first_ms),
            number(self.used.map(|u| u.private_mb)),
            number(self.used.map(|u| u.resident_mb)),
            number(self.used.map(|u| u.cpu_ms)),
        );
        let over = self.over(limits);
        if !over.is_empty() {
            out += &format!("  over: {}", over.join(", "));
        }
        if let Some(failure) = &self.failure {
            let short: String = failure.chars().take(700).collect();
            out += &format!("\n    {}", short.replace('\n', "\n    "));
        }
        for name in &self.missing {
            out += &format!("\n    missing: {name}");
        }
        out
    }
}

/// The names of natives and services that nobody has written.
pub fn missing(events: &[Value]) -> Vec<String> {
    let lines = events.iter().filter(|e| e["event"] == "log" && e["tag"] == "BareAPK");
    let mut out: Vec<String> =
        lines.filter_map(|e| Some(e["message"].as_str()?.strip_prefix("missing: ")?.to_owned())).collect();
    out.sort();
    out.dedup();
    out
}

/// A first picture takes longer than so many milliseconds only on a busy computer.
const SLOW: u64 = 3000;

/// How long the platform waits for the first drawing of a window, in milliseconds.
const WINDOW: u64 = 1000;
/// A stop of the computer in that time that can make a drawing late.
const STOP: Duration = Duration::from_millis(300);

/// The first exception in the log that a phone would not have.
pub fn exception(events: &[Value], allowed: &[String], stops: &Stops) -> Option<String> {
    let lines = events.iter().filter(|e| e["event"] == "log");
    let mut texts = lines.filter_map(|e| Some((e["tag"].as_str()?, e["message"].as_str()?, &e["time_ms"])));
    // The platform waits in vain for the first drawing of a window. When the first picture of the app took that long too, or
    // when the computer stood still just then, the drawing came later.
    let is_slow =
        |e: &Value| e["event"] == "first_frame" && e["after_ms"].as_u64().is_some_and(|ms| ms > SLOW);
    let is_busy = events.iter().any(is_slow);
    let stood_still =
        |time: &Value| time.as_u64().is_some_and(|ms| stops.between(ms.saturating_sub(WINDOW), ms) >= STOP);
    let hangs = |tag: &str, message: &str, time: &Value| {
        let is_late = tag == "SurfaceSyncGroup" && message.starts_with("Failed to receive");
        is_late && !is_busy && !stood_still(time)
    };
    let found = texts.find(|(tag, message, time)| {
        // A long message has several parts, and the first one tells what it is.
        let is_trace = message.contains("\n\tat ") && !message.starts_with("\tat ");
        let is_fault = is_trace || hangs(tag, message, time);
        is_fault && !allowed.iter().any(|a| message.contains(a) || tag.contains(a))
    });
    found.map(|(tag, message, _)| format!("the log has an exception: {tag}: {message}"))
}

/// All events as text.
pub fn log(events: &[Value]) -> String {
    let line = |e: &Value| {
        let text = |name: &str| e[name].as_str().unwrap_or_default().to_owned();
        if e["event"] == "log" {
            format!("{:5} {}: {}\n", text("level"), text("tag"), text("message"))
        } else {
            format!("event {e}\n")
        }
    };
    events.iter().map(line).collect()
}

pub fn summary(rows: &[Row], limits: &Limits) -> String {
    let mut out = format!("{:46} {:6} {:>8} {:>7} {:>7} {:>8}\n", "", "", "first", "private", "all", "time");
    out.extend(rows.iter().map(|row| row.line(limits) + "\n"));
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    rows.iter().flat_map(|r| &r.missing).for_each(|name| *counts.entry(name).or_default() += 1);
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    if !counts.is_empty() {
        out += "\nmissing, with the number of apps:\n";
        out.extend(counts.iter().map(|(name, count)| format!("{count:4} {name}\n")));
    }
    let passed = rows.iter().filter(|r| r.failure.is_none()).count();
    out += &format!("\n{passed} of {} apps passed", rows.len());
    let mut measured = rows.iter().filter(|r| r.used.is_some()).peekable();
    if measured.peek().is_some() {
        out += &format!(", {} within all limits", measured.filter(|r| r.over(limits).is_empty()).count());
    }
    out + "\n"
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_the_log() {
        let line = |tag: &str, message: &str| json!({ "event": "log", "level": "warn", "tag": tag, "message": message });
        let events = [
            line("BareAPK", "missing: a.B.c()V"),
            line("BareAPK", "missing: a.B.c()V"),
            line("App", "java.io.IOException: no\n\tat a.b"),
        ];
        assert_eq!(missing(&events), ["a.B.c()V"]);
        let exception = |events: &[Value], allowed: &[String]| exception(events, allowed, &Stops::default());
        assert!(exception(&events, &[]).unwrap().contains("App: java.io.IOException"));
        assert_eq!(exception(&events, &["java.io.IOException: no".into()]), None);
        assert_eq!(exception(&[line("App", "\tat a.b\n\tat a.c")], &[]), None);
        let hangs = line("SurfaceSyncGroup", "Failed to receive transaction ready in 1000ms. Marking");
        let start = |ms: u64| json!({ "event": "first_frame", "after_ms": ms });
        assert!(exception(&[start(200), hangs.clone()], &[]).is_some());
        assert_eq!(exception(&[hangs, start(14_000)], &[]), None);
        assert!(log(&events).ends_with("warn  App: java.io.IOException: no\n\tat a.b\n"));
    }

    #[test]
    fn a_window_is_late_when_the_computer_stands_still() {
        let message = "Failed to receive transaction ready in 1000ms. Marking";
        let late =
            [json!({ "event": "log", "tag": "SurfaceSyncGroup", "message": message, "time_ms": 50_000 })];
        let with = |stops: &[(u64, u64)]| exception(&late, &[], &Stops::of(stops));
        assert_eq!(with(&[(49_800, 4000)]), None);
        assert_eq!(with(&[(51_000, 1500)]), None);
        assert!(with(&[]).is_some());
        assert!(with(&[(30_000, 9000), (49_900, 100), (58_000, 7000)]).is_some());
    }

    #[test]
    fn names_limits() {
        let used = Some(Use { private_mb: 20, resident_mb: 1, cpu_ms: 1 });
        let row = Row { name: "a".into(), first_ms: Some(900), used, ..Row::default() };
        assert_eq!(row.over(&Limits::default()), ["first picture", "private memory"]);
        let text = summary(&[row], &Limits::default());
        assert!(text.ends_with("1 of 1 apps passed, 0 within all limits\n"), "{text}");
    }
}
