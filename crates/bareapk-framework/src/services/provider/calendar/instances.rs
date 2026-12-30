//! When the events take place: each repetition of an event with its days, as the table `instances` shows them.

use std::collections::BTreeSet;

use bareapk_vm::{Env, Ref, Thrown};

use super::rule::{DAY, Rule, Until, parse_time};

/// Julian day of 1 January 1970, which `Time.getJulianDay` counts from.
const JULIAN_1970: i64 = 2_440_588;
const DAY_MS: i64 = DAY * 1000;
/// More times of one event than a calendar can show.
const MOST_TIMES: usize = 100_000;

/// Clocks of the time zones.
pub(super) trait Clocks {
    /// Milliseconds between UTC and the clock of a zone at a time.
    fn offset(&self, zone: &str, time: i64) -> Result<i64, Thrown>;

    /// Seconds since 1970 on the clock of a zone.
    fn local(&self, zone: &str, time: i64) -> Result<i64, Thrown> {
        Ok((time + self.offset(zone, time)?).div_euclid(1000))
    }

    /// The time at which the clock of a zone shows something. A time that it shows twice is the first one, and a time that it
    /// skips is as much later.
    fn time(&self, zone: &str, local: i64) -> Result<i64, Thrown> {
        let local = local * 1000;
        let before = self.offset(zone, local - DAY_MS)?;
        for offset in [before, self.offset(zone, local + DAY_MS)?] {
            if self.offset(zone, local - offset)? == offset {
                return Ok(local - offset);
            }
        }
        Ok(local - before)
    }
}

/// The clocks of `java.util.TimeZone`.
pub(super) struct JavaClocks<'a>(pub &'a Env);

impl Clocks for JavaClocks<'_> {
    fn offset(&self, zone: &str, time: i64) -> Result<i64, Thrown> {
        if zone == "UTC" {
            return Ok(0);
        }
        let class = "java/util/TimeZone";
        let name = self.0.new_string(zone)?;
        let types = "(Ljava/lang/String;)Ljava/util/TimeZone;";
        let zone: Ref = self.0.call_static(class, "getTimeZone", types, (name,))?;
        self.0.call::<i32>(zone, "getOffset", "(J)I", (time,)).map(i64::from)
    }
}

/// The name of the time zone of the device.
pub(super) fn device_zone(env: &Env) -> Result<String, Thrown> {
    let zone: Ref = env.call_static("java/util/TimeZone", "getDefault", "()Ljava/util/TimeZone;", ())?;
    let name: Ref = env.call(zone, "getID", "()Ljava/lang/String;", ())?;
    env.string(name)
}

/// What a row of the table `events` says about its times.
#[derive(Clone, Debug, Default)]
pub(super) struct Event {
    pub id: i64,
    pub start: i64,
    pub end: Option<i64>,
    pub duration: Option<String>,
    pub zone: Option<String>,
    pub all_day: bool,
    pub rules: Option<String>,
    pub dates: Option<String>,
    pub not_rules: Option<String>,
    pub not_dates: Option<String>,
}

/// Milliseconds of a duration such as `P1D`, `PT1H30M` or `P3600S`.
pub(super) fn parse_duration(text: &str) -> Option<i64> {
    let text = text.trim();
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    let mut seconds = 0i64;
    let mut number: Option<i64> = None;
    for c in text.strip_prefix('P')?.chars() {
        let unit = match c {
            'T' => continue,
            '0'..='9' => {
                let digit = i64::from(c.to_digit(10)?);
                number = Some(number.unwrap_or(0).checked_mul(10)?.checked_add(digit)?);
                continue;
            }
            'W' => 7 * DAY,
            'D' => DAY,
            'H' => 3600,
            'M' => 60,
            'S' => 1,
            _ => return None,
        };
        seconds = seconds.checked_add(number.take()?.checked_mul(unit)?)?;
    }
    if number.is_some() { None } else { seconds.checked_mul(1000 * sign) }
}

/// Lists of dates: `20240105T090000Z,20240106T090000Z` or `Europe/Berlin;20240105T090000`, one or more lines.
fn dates(text: &str, zone: &str, clocks: &dyn Clocks) -> Result<Vec<i64>, Thrown> {
    let mut out = Vec::new();
    for line in text.lines() {
        let (zone, list) = line.split_once(';').unwrap_or((zone, line));
        for date in list.split(',') {
            match parse_time(date) {
                Some(Until::Utc(at)) => out.push(at * 1000),
                Some(Until::Local(at)) => out.push(clocks.time(zone.trim(), at)?),
                None => {}
            }
        }
    }
    Ok(out)
}

impl Event {
    pub fn repeats(&self) -> bool {
        let has = |text: &Option<String>| text.as_deref().is_some_and(|t| !t.trim().is_empty());
        has(&self.rules) || has(&self.dates)
    }

    /// Days have no time zone, so those of a whole day count in UTC.
    fn clock(&self) -> &str {
        if self.all_day { "UTC" } else { self.zone.as_deref().unwrap_or("UTC") }
    }

    /// Milliseconds between start and end.
    pub fn length(&self) -> i64 {
        let given = self.duration.as_deref().and_then(parse_duration);
        let whole = if self.all_day { DAY_MS } else { 0 };
        given.or(self.end.map(|end| end - self.start)).unwrap_or(whole).max(0)
    }

    /// Local times of rules between two local times.
    fn expand(
        &self,
        rules: &str,
        clocks: &dyn Clocks,
        (low, high): (i64, i64),
    ) -> Result<(i64, Vec<i64>, Vec<Rule>), Thrown> {
        let first = clocks.local(self.clock(), self.start)?;
        let mut times = Vec::new();
        let rules: Vec<Rule> = rules.lines().filter_map(Rule::parse).collect();
        for rule in &rules {
            let last = match rule.until {
                Some(Until::Utc(at)) => Some(clocks.local(self.clock(), at * 1000)?),
                // A date without a time stands for all of this day.
                Some(Until::Local(at)) if at % DAY == 0 => Some(at + DAY - 1),
                Some(Until::Local(at)) => Some(at),
                None => None,
            };
            rule.expand(first, last, |time| {
                if time >= low && time <= high {
                    times.push(time);
                }
                time <= high && times.len() < MOST_TIMES
            });
        }
        Ok((first, times, rules))
    }

    /// The starts of the event that lie between two times, in order.
    pub fn starts(&self, clocks: &dyn Clocks, from: i64, to: i64) -> Result<Vec<i64>, Thrown> {
        let within = |time: &i64| (from..=to).contains(time);
        if !self.repeats() {
            return Ok(Some(self.start).filter(within).into_iter().collect());
        }
        // A clock is never more than a day away from UTC.
        let range = (from.div_euclid(1000).saturating_sub(DAY), to.div_euclid(1000).saturating_add(DAY));
        let zone = self.clock();
        let mut all = BTreeSet::new();
        let (first, mut times, rules) =
            self.expand(self.rules.as_deref().unwrap_or_default(), clocks, range)?;
        if rules.is_empty() {
            times.push(first);
        }
        if let Some(not) = self.not_rules.as_deref() {
            let (_, not, rules) = self.expand(not, clocks, range)?;
            // The first time belongs to each rule, but only a rule that fits it takes it away.
            let first_fits = rules.iter().any(|r| r.fits(first));
            times.retain(|t| !not.contains(t) || *t == first && !first_fits);
        }
        for time in times {
            all.insert(clocks.time(zone, time)?);
        }
        all.extend(dates(self.dates.as_deref().unwrap_or_default(), zone, clocks)?);
        for time in dates(self.not_dates.as_deref().unwrap_or_default(), zone, clocks)? {
            all.remove(&time);
        }
        Ok(all.into_iter().filter(within).collect())
    }

    /// The end of the last repetition. None stands for an event that has no last one.
    pub fn last_end(&self, clocks: &dyn Clocks) -> Result<Option<i64>, Thrown> {
        let rules = self.rules.as_deref().unwrap_or_default();
        if rules.lines().filter_map(Rule::parse).any(|r| !r.ends()) {
            return Ok(None);
        }
        // No calendar goes beyond the year 10000.
        let starts = self.starts(clocks, i64::MIN / 4, 253_402_300_800_000)?;
        Ok(starts.last().filter(|_| starts.len() < MOST_TIMES).map(|last| last + self.length()))
    }

    /// If each rule can be read.
    pub fn is_valid(&self) -> bool {
        let good = |text: &Option<String>| {
            text.iter()
                .flat_map(|t| t.lines())
                .filter(|l| !l.trim().is_empty())
                .all(|l| Rule::parse(l).is_some())
        };
        good(&self.rules) && good(&self.not_rules)
    }
}

/// The part of a row of `instances` that depends on the time zone of the device.
#[derive(Debug, PartialEq)]
pub(super) struct Days {
    pub start_day: i64,
    pub end_day: i64,
    pub start_minute: i64,
    pub end_minute: i64,
}

pub(super) fn days(clocks: &dyn Clocks, zone: &str, begin: i64, end: i64) -> Result<Days, Thrown> {
    let split = |time| {
        let local = clocks.local(zone, time)?;
        Ok((local.div_euclid(DAY) + JULIAN_1970, local.rem_euclid(DAY) / 60))
    };
    let (start_day, start_minute) = split(begin)?;
    let (mut end_day, mut end_minute) = split(end)?;
    if end_minute == 0 && end_day > start_day {
        // An end at midnight belongs to the day before.
        (end_day, end_minute) = (end_day - 1, 24 * 60);
    }
    Ok(Days { start_day, end_day, start_minute, end_minute })
}

/// The time at which a Julian day begins on the clock of a zone.
pub(super) fn start_of_day(clocks: &dyn Clocks, zone: &str, day: i64) -> Result<i64, Thrown> {
    clocks.time(zone, day.saturating_sub(JULIAN_1970).clamp(-10_000_000, 10_000_000) * DAY)
}

#[cfg(test)]
mod tests {
    use super::super::rule::days_of;
    use super::*;

    /// Central Europe in 2024: summer time from 31 March to 27 October, 01:00 UTC.
    struct Berlin;

    impl Clocks for Berlin {
        fn offset(&self, zone: &str, time: i64) -> Result<i64, Thrown> {
            let change = |month, day| (days_of(2024, month, day) * DAY + 3600) * 1000;
            let summer = (change(3, 31)..change(10, 27)).contains(&time);
            Ok(if zone == "UTC" { 0 } else { 3_600_000 * (1 + i64::from(summer)) })
        }
    }

    fn utc(month: i64, day: i64, hour: i64) -> i64 {
        (days_of(2024, month, day) * DAY + hour * 3600) * 1000
    }

    fn weekly() -> Event {
        Event {
            start: utc(3, 22, 8),
            duration: Some("PT1H".into()),
            zone: Some("Europe/Berlin".into()),
            rules: Some("FREQ=WEEKLY;COUNT=4".into()),
            ..Event::default()
        }
    }

    #[test]
    fn keeps_the_hour_of_the_clock() {
        let all = weekly().starts(&Berlin, 0, utc(12, 31, 0)).unwrap_or_default();
        // 9 o'clock is one hour earlier in UTC in summer.
        assert_eq!(all, [utc(3, 22, 8), utc(3, 29, 8), utc(4, 5, 7), utc(4, 12, 7)]);
        assert_eq!(weekly().last_end(&Berlin).unwrap_or_default(), Some(utc(4, 12, 8)));
        let some = weekly().starts(&Berlin, utc(3, 29, 9), utc(4, 6, 0)).unwrap_or_default();
        assert_eq!(some, [utc(4, 5, 7)]);
    }

    #[test]
    fn adds_and_removes_dates() {
        let event = Event {
            dates: Some("Europe/Berlin;20240401T090000".into()),
            not_dates: Some("20240329T080000Z".into()),
            not_rules: Some("FREQ=YEARLY;BYMONTH=4;BYMONTHDAY=12".into()),
            ..weekly()
        };
        let all = event.starts(&Berlin, 0, utc(12, 31, 0)).unwrap_or_default();
        assert_eq!(all, [utc(3, 22, 8), utc(4, 1, 7), utc(4, 5, 7)]);
        let only = Event { rules: None, dates: Some("20240401T070000Z".into()), ..weekly() };
        assert_eq!(
            only.starts(&Berlin, 0, utc(12, 31, 0)).unwrap_or_default(),
            [utc(3, 22, 8), utc(4, 1, 7)]
        );
    }

    #[test]
    fn finds_skipped_and_doubled_times() {
        let at = |month: i64, day: i64, hour: i64| days_of(2024, month, day) * DAY + hour * 3600 + 1800;
        // 02:30 does not exist on 31 March, and exists twice on 27 October.
        assert_eq!(Berlin.time("x", at(3, 31, 2)).unwrap_or_default(), utc(3, 31, 1) + 1_800_000);
        assert_eq!(Berlin.time("x", at(10, 27, 2)).unwrap_or_default(), utc(10, 27, 0) + 1_800_000);
    }

    #[test]
    fn counts_the_days() {
        let of = |begin, end| days(&Berlin, "x", begin, end).ok();
        let day = 2_460_311;
        // 1 January 2024, 23:00 to midnight, and one hour longer.
        let night = Days { start_day: day, end_day: day, start_minute: 1380, end_minute: 1440 };
        assert_eq!(of(utc(1, 1, 22), utc(1, 1, 23)), Some(night));
        let next = Days { start_day: day, end_day: day + 1, start_minute: 1380, end_minute: 60 };
        assert_eq!(of(utc(1, 1, 22), utc(1, 2, 0)), Some(next));
        assert_eq!(start_of_day(&Berlin, "x", day).unwrap_or_default(), utc(1, 1, 0) - 3_600_000);
    }

    #[test]
    fn reads_durations() {
        let all = ["P1D", "PT1H30M", "P3600S", "P2W", "-PT5M"].map(parse_duration);
        assert_eq!(all, [Some(DAY_MS), Some(5_400_000), Some(3_600_000), Some(14 * DAY_MS), Some(-300_000)]);
        assert_eq!(["", "1D", "P1", "PD", "P1X", "P99999999999999999999D"].map(parse_duration), [None; 6]);
    }
}
