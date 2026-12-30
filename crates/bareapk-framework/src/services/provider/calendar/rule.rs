//! `RRULE` and `EXRULE` of RFC 5545: the times at which something repeats.
//!
//! Times here are seconds since 1970 on the clock of the event's time zone, so that each day has the same length.

use std::collections::BTreeSet;

pub(super) const DAY: i64 = 86_400;
/// Periods without any fitting time after which a rule counts as finished, such as one for each 30 February.
const EMPTY_PERIODS: u32 = 2000;

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
enum Frequency {
    Secondly,
    Minutely,
    Hourly,
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

/// The last possible time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Until {
    /// On the clock of the event.
    Local(i64),
    /// Seconds since 1970 in UTC.
    Utc(i64),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Rule {
    frequency: Frequency,
    pub until: Option<Until>,
    count: Option<u32>,
    interval: i64,
    seconds: Vec<i64>,
    minutes: Vec<i64>,
    hours: Vec<i64>,
    /// Which one in the month or year (0 for each), and the day of the week from 0 for Monday.
    week_days: Vec<(i64, i64)>,
    month_days: Vec<i64>,
    year_days: Vec<i64>,
    weeks: Vec<i64>,
    months: Vec<i64>,
    positions: Vec<i64>,
    /// First day of the week, from 0 for Monday.
    week_start: i64,
}

/// Days since 1970 of a date in the Gregorian calendar.
pub(super) fn days_of(year: i64, month: i64, day: i64) -> i64 {
    // Years begin in March here, so that a leap day is the last one.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// Year, month and day of days since 1970.
pub(super) fn date_of(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    (year + era * 400 + i64::from(month <= 2), month, day)
}

/// From 0 for Monday.
fn week_day(days: i64) -> i64 {
    (days + 3).rem_euclid(7)
}

fn month_length(year: i64, month: i64) -> i64 {
    let (next_year, next) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    days_of(next_year, next, 1) - days_of(year, month, 1)
}

fn year_length(year: i64) -> i64 {
    days_of(year + 1, 1, 1) - days_of(year, 1, 1)
}

/// `20301231`, `20301231T235959` or `20301231T235959Z`.
pub(super) fn parse_time(text: &str) -> Option<Until> {
    let text = text.trim();
    let (text, utc) = text.strip_suffix(['Z', 'z']).map_or((text, false), |t| (t, true));
    let (date, time) = text.split_once(['T', 't']).unwrap_or((text, "000000"));
    if date.len() != 8 || time.len() != 6 || !date.bytes().chain(time.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let part = |text: &str, from: usize, to: usize| text[from..to].parse::<i64>().ok();
    let (year, month, day) = (part(date, 0, 4)?, part(date, 4, 6)?, part(date, 6, 8)?);
    if !(1..=12).contains(&month) || !(1..=month_length(year, month)).contains(&day) {
        return None;
    }
    let seconds = part(time, 0, 2)? * 3600 + part(time, 2, 4)? * 60 + part(time, 4, 6)?;
    let at = days_of(year, month, day) * DAY + seconds;
    Some(if utc { Until::Utc(at) } else { Until::Local(at) })
}

fn day_name(name: &str) -> Option<i64> {
    ["MO", "TU", "WE", "TH", "FR", "SA", "SU"].iter().position(|d| *d == name).map(|d| d as i64)
}

fn numbers(text: &str, least: i64, most: i64, negative: bool) -> Option<Vec<i64>> {
    let fits = |n: &i64| (least..=most).contains(n) || negative && (least..=most).contains(&-n);
    let mut all: Vec<i64> =
        text.split(',').map(|n| n.trim().parse().ok().filter(fits)).collect::<Option<_>>()?;
    all.sort_unstable();
    all.dedup();
    Some(all)
}

impl Rule {
    /// Reads the value of an `RRULE`. None stands for a rule that is not valid.
    pub fn parse(text: &str) -> Option<Rule> {
        let mut rule = Rule {
            frequency: Frequency::Yearly,
            until: None,
            count: None,
            interval: 1,
            seconds: Vec::new(),
            minutes: Vec::new(),
            hours: Vec::new(),
            week_days: Vec::new(),
            month_days: Vec::new(),
            year_days: Vec::new(),
            weeks: Vec::new(),
            months: Vec::new(),
            positions: Vec::new(),
            week_start: 0,
        };
        let mut has_frequency = false;
        for part in text.trim().to_uppercase().split(';').filter(|p| !p.trim().is_empty()) {
            let (name, value) = part.split_once('=')?;
            match name.trim() {
                "FREQ" => {
                    has_frequency = true;
                    rule.frequency = match value.trim() {
                        "SECONDLY" => Frequency::Secondly,
                        "MINUTELY" => Frequency::Minutely,
                        "HOURLY" => Frequency::Hourly,
                        "DAILY" => Frequency::Daily,
                        "WEEKLY" => Frequency::Weekly,
                        "MONTHLY" => Frequency::Monthly,
                        "YEARLY" => Frequency::Yearly,
                        _ => return None,
                    };
                }
                "UNTIL" => rule.until = Some(parse_time(value)?),
                // Android takes a count below 1 as 1.
                "COUNT" => rule.count = Some(value.trim().parse::<i64>().ok()?.clamp(1, 1 << 30) as u32),
                "INTERVAL" => rule.interval = value.trim().parse::<i64>().ok()?.clamp(1, 1 << 20),
                "BYSECOND" => rule.seconds = numbers(value, 0, 59, false)?,
                "BYMINUTE" => rule.minutes = numbers(value, 0, 59, false)?,
                "BYHOUR" => rule.hours = numbers(value, 0, 23, false)?,
                "BYDAY" => {
                    for day in value.split(',').map(str::trim) {
                        let (which, name) = day.split_at_checked(day.len().checked_sub(2)?)?;
                        let which = if which.is_empty() { 0 } else { which.parse().ok()? };
                        rule.week_days.push((which, day_name(name)?));
                    }
                }
                "BYMONTHDAY" => rule.month_days = numbers(value, 1, 31, true)?,
                "BYYEARDAY" => rule.year_days = numbers(value, 1, 366, true)?,
                "BYWEEKNO" => rule.weeks = numbers(value, 1, 53, true)?,
                "BYMONTH" => rule.months = numbers(value, 1, 12, false)?,
                "BYSETPOS" => rule.positions = numbers(value, 1, 366, true)?,
                "WKST" => rule.week_start = day_name(value.trim())?,
                // Names that begin with `X-` are allowed to anybody.
                other if other.starts_with("X-") => {}
                _ => return None,
            }
        }
        (has_frequency && !(rule.count.is_some() && rule.until.is_some())).then_some(rule)
    }

    /// If the repetition ends at some time.
    pub fn ends(&self) -> bool {
        self.count.is_some() || self.until.is_some()
    }

    /// If the first time of an event is one of the times of the rule.
    pub fn fits(&self, first: i64) -> bool {
        self.period(first, 0).is_some_and(|times| times.contains(&first))
    }

    /// Calls `take` for each time from the first one on, in order, until it gives false.
    ///
    /// `last` is the end of the rule on the clock of the event. The first time counts also if it does not fit the rule.
    pub fn expand(&self, first: i64, last: Option<i64>, mut take: impl FnMut(i64) -> bool) {
        let mut left = self.count.unwrap_or(u32::MAX);
        let mut empty = 0;
        if last.is_some_and(|last| first > last) || !take(first) {
            return;
        }
        left -= 1;
        for period in 0.. {
            if left == 0 || empty > EMPTY_PERIODS {
                return;
            }
            let Some(times) = self.period(first, period) else { return };
            empty += 1;
            for time in times.into_iter().filter(|t| *t > first) {
                if left == 0 || last.is_some_and(|last| time > last) || !take(time) {
                    return;
                }
                empty = 0;
                left -= 1;
            }
        }
    }

    /// The fitting times of the period with a number, in order. None after the end of all times.
    fn period(&self, first: i64, number: i64) -> Option<Vec<i64>> {
        let step = number.checked_mul(self.interval)?;
        let (day, second) = (first.div_euclid(DAY), first.rem_euclid(DAY));
        let (year, month, month_day) = date_of(day);
        let short = |unit: i64| {
            // These periods lie within one day.
            let start = first.div_euclid(unit).checked_add(step)?.checked_mul(unit)?;
            let day = start.div_euclid(DAY);
            if !self.is_day(day) {
                return Some(Vec::new());
            }
            let all = self.times(day, second).into_iter();
            Some(all.filter(|t| (start..start + unit).contains(t)).collect::<Vec<_>>())
        };
        // A year with more than 6 digits has no number of milliseconds that Java can show.
        const LAST_YEAR: i64 = 200_000;
        let days: Vec<i64> = match self.frequency {
            Frequency::Secondly => return short(1).map(|t| self.positioned(t)),
            Frequency::Minutely => return short(60).map(|t| self.positioned(t)),
            Frequency::Hourly => return short(3600).map(|t| self.positioned(t)),
            Frequency::Daily => vec![day.checked_add(step)?],
            Frequency::Weekly => {
                let start = day - (week_day(day) - self.week_start).rem_euclid(7);
                let start = start.checked_add(step.checked_mul(7)?)?;
                let wanted = |d: &i64| {
                    if self.week_days.is_empty() { week_day(*d) == week_day(day) } else { true }
                };
                (start..start + 7).filter(wanted).collect()
            }
            Frequency::Monthly => {
                let index = (year * 12 + month - 1).checked_add(step)?;
                let (year, month) = (index.div_euclid(12), index.rem_euclid(12) + 1);
                if year > LAST_YEAR {
                    return None;
                }
                let start = days_of(year, month, 1);
                let end = start + month_length(year, month);
                let by_date = self.week_days.is_empty() && self.month_days.is_empty();
                (start..end).filter(|d| !by_date || d - start + 1 == month_day).collect()
            }
            Frequency::Yearly => {
                let year = year.checked_add(step)?;
                if year > LAST_YEAR {
                    return None;
                }
                self.days_of_year(year, month, month_day, week_day(day))
            }
        };
        let times = days.into_iter().filter(|d| self.is_day(*d)).flat_map(|d| self.times(d, second));
        Some(self.positioned(times.collect()))
    }

    /// The days of a year before the filters of `is_day`.
    fn days_of_year(&self, year: i64, month: i64, month_day: i64, day_of_week: i64) -> Vec<i64> {
        let start = days_of(year, 1, 1);
        if !self.weeks.is_empty() {
            let in_week = |d: &i64| !self.week_days.is_empty() || week_day(*d) == day_of_week;
            // The first and the last week can have days of the years beside this one.
            return (start - 6..start + year_length(year) + 6)
                .filter(|d| self.is_week(year, *d))
                .filter(in_week)
                .collect();
        }
        let all = start..start + year_length(year);
        if !self.year_days.is_empty() || !self.month_days.is_empty() || !self.week_days.is_empty() {
            return all.collect();
        }
        let months = if self.months.is_empty() { vec![month] } else { self.months.clone() };
        let days = months.into_iter().filter(|m| month_day <= month_length(year, *m));
        days.map(|m| days_of(year, m, month_day)).collect()
    }

    /// If a day lies in one of the numbered weeks of a year.
    fn is_week(&self, year: i64, day: i64) -> bool {
        // The first week is the first one with 4 days in the year.
        let first_week = |year: i64| {
            let fourth = days_of(year, 1, 4);
            fourth - (week_day(fourth) - self.week_start).rem_euclid(7)
        };
        let (start, end) = (first_week(year), first_week(year + 1));
        let count = (end - start) / 7;
        (start..end).contains(&day)
            && self.weeks.iter().any(|w| (day - start) / 7 + 1 == if *w < 0 { count + w + 1 } else { *w })
    }

    fn is_day(&self, day: i64) -> bool {
        let (year, month, month_day) = date_of(day);
        let has = |list: &[i64], from_start: i64, length: i64| {
            list.is_empty() || list.contains(&from_start) || list.contains(&(from_start - length - 1))
        };
        let year_day = day - days_of(year, 1, 1) + 1;
        let (days_in_month, days_in_year) = (month_length(year, month), year_length(year));
        let fits_week_day = |&(which, name): &(i64, i64)| {
            // Numbers count in the month, and in the year if the rule names no month.
            let (from_start, length) = match self.frequency {
                Frequency::Yearly if self.months.is_empty() && self.weeks.is_empty() => {
                    (year_day, days_in_year)
                }
                Frequency::Yearly | Frequency::Monthly => (month_day, days_in_month),
                _ => (0, 0),
            };
            name == week_day(day)
                && (which == 0
                    || length == 0
                    || which == (from_start - 1) / 7 + 1
                    || which == -((length - from_start) / 7 + 1))
        };
        (self.months.is_empty() || self.months.contains(&month))
            && has(&self.month_days, month_day, days_in_month)
            && has(&self.year_days, year_day, days_in_year)
            && (self.week_days.is_empty() || self.week_days.iter().any(fits_week_day))
    }

    /// The times of a day, from the lists of the rule or from the first time.
    fn times(&self, day: i64, second: i64) -> Vec<i64> {
        let or = |list: &[i64], all: std::ops::Range<i64>, own: i64, unit: Frequency| {
            if !list.is_empty() {
                list.to_vec()
            } else if self.frequency <= unit {
                all.collect()
            } else {
                vec![own]
            }
        };
        let hours = or(&self.hours, 0..24, second / 3600, Frequency::Hourly);
        let minutes = or(&self.minutes, 0..60, second / 60 % 60, Frequency::Minutely);
        let seconds = or(&self.seconds, 0..60, second % 60, Frequency::Secondly);
        let mut out = Vec::with_capacity(hours.len() * minutes.len() * seconds.len());
        for hour in &hours {
            for minute in &minutes {
                out.extend(seconds.iter().map(|s| day * DAY + hour * 3600 + minute * 60 + s));
            }
        }
        out
    }

    /// Only the wanted ones of a period.
    fn positioned(&self, times: Vec<i64>) -> Vec<i64> {
        if self.positions.is_empty() {
            return times;
        }
        let count = times.len() as i64;
        let at = |p: &i64| if *p > 0 { p - 1 } else { count + p };
        let wanted: BTreeSet<i64> =
            self.positions.iter().map(at).filter(|p| (0..count).contains(p)).collect();
        wanted.into_iter().map(|p| times[p as usize]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(text: &str) -> i64 {
        match parse_time(text) {
            Some(Until::Local(at) | Until::Utc(at)) => at,
            None => panic!("{text}"),
        }
    }

    fn dates(first: &str, rule: &str, most: usize) -> Vec<String> {
        let rule = Rule::parse(rule).unwrap();
        let last = rule.until.map(|u| match u {
            Until::Local(at) | Until::Utc(at) => at,
        });
        let mut out = Vec::new();
        rule.expand(local(first), last, |time| {
            let (y, m, d) = date_of(time.div_euclid(DAY));
            let s = time.rem_euclid(DAY);
            let clock =
                if s == 9 * 3600 { String::new() } else { format!("T{:02}{:02}", s / 3600, s / 60 % 60) };
            out.push(format!("{y}{m:02}{d:02}{clock}"));
            out.len() < most
        });
        out
    }

    #[test]
    fn counts_days() {
        assert_eq!(days_of(1970, 1, 1), 0);
        assert_eq!(date_of(days_of(2000, 2, 29)), (2000, 2, 29));
        for day in (-800_000..800_000).step_by(37) {
            let (y, m, d) = date_of(day);
            assert_eq!(days_of(y, m, d), day);
        }
        // 1 January 1970 was a Thursday.
        assert_eq!(week_day(0), 3);
        assert_eq!((month_length(2024, 2), month_length(2100, 2)), (29, 28));
    }

    /// Examples of RFC 5545.
    #[test]
    fn follows_the_examples() {
        let first = "19970902T090000";
        assert_eq!(dates(first, "FREQ=DAILY;COUNT=3", 9), ["19970902", "19970903", "19970904"]);
        assert_eq!(dates(first, "FREQ=DAILY;INTERVAL=10;COUNT=3", 9), ["19970902", "19970912", "19970922"]);
        assert_eq!(
            dates(first, "FREQ=WEEKLY;INTERVAL=2;WKST=SU;BYDAY=TU,TH;COUNT=5", 9),
            ["19970902", "19970904", "19970916", "19970918", "19970930"]
        );
        let wkst = |start| {
            dates("19970805T090000", &format!("FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST={start}"), 9)
        };
        assert_eq!(wkst("MO"), ["19970805", "19970810", "19970819", "19970824"]);
        assert_eq!(wkst("SU"), ["19970805", "19970817", "19970819", "19970831"]);
        assert_eq!(
            dates("19970905T090000", "FREQ=MONTHLY;COUNT=4;BYDAY=1FR", 9),
            ["19970905", "19971003", "19971107", "19971205"]
        );
        assert_eq!(
            dates("19970922T090000", "FREQ=MONTHLY;COUNT=3;BYDAY=-2MO", 9),
            ["19970922", "19971020", "19971117"]
        );
        assert_eq!(
            dates("19970928T090000", "FREQ=MONTHLY;BYMONTHDAY=-3", 4),
            ["19970928", "19971029", "19971128", "19971229"]
        );
        assert_eq!(
            dates("19970610T090000", "FREQ=YEARLY;COUNT=4;BYMONTH=6,7", 9),
            ["19970610", "19970710", "19980610", "19980710"]
        );
        assert_eq!(
            dates("19970101T090000", "FREQ=YEARLY;INTERVAL=3;COUNT=4;BYYEARDAY=1,100,200", 9),
            ["19970101", "19970410", "19970719", "20000101"]
        );
        assert_eq!(
            dates("19970519T090000", "FREQ=YEARLY;BYDAY=20MO", 3),
            ["19970519", "19980518", "19990517"]
        );
        assert_eq!(
            dates("19970512T090000", "FREQ=YEARLY;BYWEEKNO=20;BYDAY=MO", 3),
            ["19970512", "19980511", "19990517"]
        );
        assert_eq!(
            dates("19970313T090000", "FREQ=YEARLY;BYMONTH=3;BYDAY=TH", 4),
            ["19970313", "19970320", "19970327", "19980305"]
        );
        assert_eq!(
            dates("19970904T090000", "FREQ=MONTHLY;COUNT=3;BYDAY=TU,WE,TH;BYSETPOS=3", 9),
            ["19970904", "19971007", "19971106"]
        );
        assert_eq!(
            dates("19970929T090000", "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-2", 4),
            ["19970929", "19971030", "19971127", "19971230"]
        );
        assert_eq!(
            dates(first, "FREQ=HOURLY;INTERVAL=3;UNTIL=19970902T170000Z", 9),
            ["19970902", "19970902T1200", "19970902T1500"]
        );
        assert_eq!(
            dates(first, "FREQ=MINUTELY;INTERVAL=90;COUNT=3", 9),
            ["19970902", "19970902T1030", "19970902T1200"]
        );
        assert_eq!(
            dates("20070115T090000", "FREQ=MONTHLY;BYMONTHDAY=15,30;COUNT=4", 9),
            ["20070115", "20070130", "20070215", "20070315"]
        );
    }

    #[test]
    fn keeps_the_first_time() {
        // The first time counts although it is no Friday.
        assert_eq!(dates("19970902T090000", "FREQ=WEEKLY;BYDAY=FR;COUNT=2", 9), ["19970902", "19970905"]);
        // The 29 February comes only in leap years.
        assert_eq!(dates("20240229T090000", "FREQ=YEARLY", 3), ["20240229", "20280229", "20320229"]);
    }

    #[test]
    fn refuses_bad_rules_and_ends() {
        for bad in [
            "",
            "COUNT=2",
            "FREQ=OFTEN",
            "FREQ=DAILY;COUNT=x",
            "FREQ=DAILY;BYHOUR=24",
            "FREQ=WEEKLY;BYDAY=XX",
        ] {
            assert!(Rule::parse(bad).is_none(), "{bad}");
        }
        assert!(Rule::parse("FREQ=DAILY;COUNT=2;UNTIL=20300101").is_none());
        assert_eq!(dates("20240101T090000", "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30", 9), ["20240101"]);
        assert!(
            parse_time("20230229").is_none() && parse_time("2023").is_none() && parse_time("äöüäö").is_none()
        );
    }
}
