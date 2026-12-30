//! Dates and times.

use super::{Context, Functions};
use crate::error::Result;
use crate::number;
use crate::value::Value;

const DAY: i64 = 86_400_000;
/// 1970-01-01 in milliseconds since the start of the Julian days.
const EPOCH: i64 = 210_866_760_000_000;
/// The end of the year 9999.
const LAST: i64 = 464_269_060_799_999;

#[derive(Clone, Copy, Debug, Default)]
struct Moment {
    /// Milliseconds since the start of the Julian days.
    ms: i64,
    /// A number that a modifier such as `unixepoch` can still give another meaning.
    raw: Option<f64>,
    is_utc: bool,
    is_local: bool,
    /// Show parts of seconds.
    subsec: bool,
}

struct Parts {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    ms: i64,
}

/// Days since the start of the Julian days, times 86400000, at noon of the day before.
fn day_ms(year: i64, month: i64, day: i64) -> i64 {
    let (y, m) = if month <= 2 { (year - 1, month + 12) } else { (year, month) };
    let century = (y + 4800) / 100;
    let leap = 38 - century + century / 4;
    let days = 36525 * (y + 4716) / 100 + 306_001 * (m + 1) / 10_000 + day + leap;
    ((days as f64 - 1524.5) * DAY as f64) as i64
}

impl Moment {
    fn of_parts(p: &Parts) -> Moment {
        let ms = day_ms(p.year, p.month, p.day) + p.hour * 3_600_000 + p.minute * 60_000 + p.ms;
        Moment { ms, ..Moment::default() }
    }

    fn parts(&self) -> Parts {
        let z = (self.ms + DAY / 2).div_euclid(DAY);
        let alpha = ((z as f64 + 32044.75) / 36524.25) as i64 - 52;
        let a = z + 1 + alpha - (alpha + 100) / 4 + 25;
        let b = a + 1524;
        let c = ((b as f64 - 122.1) / 365.25) as i64;
        let d = 36525 * (c & 32767) / 100;
        let e = ((b - d) as f64 / 30.6001) as i64;
        let x = (30.6001 * e as f64) as i64;
        let month = if e < 14 { e - 1 } else { e - 13 };
        let time = (self.ms + DAY / 2).rem_euclid(DAY);
        Parts {
            day: b - d - x,
            month,
            year: if month > 2 { c - 4716 } else { c - 4715 },
            hour: time / 3_600_000,
            minute: time / 60_000 % 60,
            ms: time % 60_000,
        }
    }

    fn is_valid(&self) -> bool {
        (0..=LAST).contains(&self.ms)
    }

    fn seconds(&self) -> i64 {
        (self.ms - EPOCH).div_euclid(1000)
    }
}

/// Two digits, and what comes after them.
fn digits(s: &[u8], count: usize) -> Option<(i64, &[u8])> {
    let own = s.get(..count)?;
    if !own.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let value = own.iter().fold(0, |v, d| v * 10 + i64::from(d - b'0'));
    Some((value, &s[count..]))
}

fn skip_blanks(s: &[u8]) -> &[u8] {
    &s[s.iter().take_while(|c| number::is_space(**c)).count()..]
}

/// `HH:MM[:SS[.SSS]]` with a zone. Gives milliseconds of the day, and whether there was a zone.
fn time(s: &[u8]) -> Option<(i64, bool)> {
    let (hour, rest) = digits(s, 2)?;
    let (minute, mut rest) = digits(rest.strip_prefix(b":")?, 2)?;
    if hour > 24 || minute > 59 {
        return None;
    }
    let mut ms = 0;
    if let Some(more) = rest.strip_prefix(b":") {
        let (second, more) = digits(more, 2)?;
        if second > 59 {
            return None;
        }
        ms = second * 1000;
        rest = more;
        if let Some(fraction) = more.strip_prefix(b".").filter(|f| f.first().is_some_and(u8::is_ascii_digit))
        {
            let len = fraction.iter().take_while(|c| c.is_ascii_digit()).count();
            let text = format!("0.{}", String::from_utf8_lossy(&fraction[..len]));
            ms += (text.parse::<f64>().unwrap_or(0.0) * 1000.0 + 0.5) as i64;
            rest = &fraction[len..];
        }
    }
    let own = hour * 3_600_000 + minute * 60_000 + ms;
    let rest = skip_blanks(rest);
    let (sign, zone) = match rest.first() {
        None => return Some((own, false)),
        Some(b'Z' | b'z') => return skip_blanks(&rest[1..]).is_empty().then_some((own, true)),
        Some(b'+') => (-1, &rest[1..]),
        Some(b'-') => (1, &rest[1..]),
        _ => return None,
    };
    let (hours, zone) = digits(zone, 2)?;
    let (minutes, zone) = digits(zone.strip_prefix(b":")?, 2)?;
    if hours > 14 || minutes > 59 || !skip_blanks(zone).is_empty() {
        return None;
    }
    Some((own + sign * (hours * 60 + minutes) * 60_000, true))
}

fn date(s: &[u8]) -> Option<Moment> {
    let negative = s.first() == Some(&b'-');
    let (year, rest) = digits(&s[usize::from(negative)..], 4)?;
    let (month, rest) = digits(rest.strip_prefix(b"-")?, 2)?;
    let (day, rest) = digits(rest.strip_prefix(b"-")?, 2)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let year = if negative { -year } else { year };
    let blanks = rest.iter().take_while(|c| number::is_space(**c) || **c == b'T').count();
    let rest = &rest[blanks..];
    let (ms, is_utc) = if rest.is_empty() { (0, false) } else { time(rest)? };
    Some(Moment { ms: day_ms(year, month, day) + ms, is_utc, ..Moment::default() })
}

fn of_number(r: f64) -> Moment {
    let ms = if (0.0..5_373_484.5).contains(&r) { (r * DAY as f64 + 0.5) as i64 } else { -1 };
    Moment { ms, raw: Some(r), ..Moment::default() }
}

fn of_value(context: &mut Context<'_>, value: &Value) -> Option<Moment> {
    match value {
        Value::Null => None,
        Value::Int(i) => Some(of_number(*i as f64)),
        Value::Real(r) => Some(of_number(*r)),
        other => {
            let text = other.to_text();
            let bytes = text.bytes();
            if let Some(moment) = date(bytes) {
                return Some(moment);
            }
            if let Some((ms, is_utc)) = time(bytes) {
                return Some(Moment { ms: day_ms(2000, 1, 1) + ms, is_utc, ..Moment::default() });
            }
            if bytes.eq_ignore_ascii_case(b"now") {
                return Some(now(context));
            }
            if bytes.eq_ignore_ascii_case(b"subsec") || bytes.eq_ignore_ascii_case(b"subsecond") {
                return Some(Moment { subsec: true, ..now(context) });
            }
            match number::parse(bytes)? {
                Value::Int(i) => Some(of_number(i as f64)),
                other => Some(of_number(other.to_real())),
            }
        }
    }
}

fn now(context: &mut Context<'_>) -> Moment {
    Moment { ms: context.core.time() + EPOCH, is_utc: true, ..Moment::default() }
}

fn offset(context: &Context<'_>, moment: &Moment) -> i64 {
    i64::from(context.core.vfs.local_offset(moment.seconds())) * 60_000
}

fn modify(context: &Context<'_>, m: &mut Moment, text: &str, is_first: bool) -> Option<()> {
    let text = text.to_ascii_lowercase();
    let raw = m.raw.take();
    match text.as_str() {
        "auto" => {
            if let Some(r) = raw.filter(|_| is_first) {
                if !(0.0..5_373_484.5).contains(&r) {
                    if !(-210_866_760_000.0..=253_402_300_799.0).contains(&r) {
                        return None;
                    }
                    m.ms = (r * 1000.0 + if r < 0.0 { -0.5 } else { 0.5 }) as i64 + EPOCH;
                }
                return Some(());
            }
            return None;
        }
        "julianday" => return raw.filter(|r| is_first && (0.0..5_373_484.5).contains(r)).map(|_| ()),
        "unixepoch" => {
            let r = raw.filter(|_| is_first)? * 1000.0 + EPOCH as f64;
            if !(0.0..LAST as f64 + 1.0).contains(&r) {
                return None;
            }
            m.ms = (r + 0.5) as i64;
            return Some(());
        }
        "localtime" => {
            if !m.is_local {
                m.ms += offset(context, m);
                (m.is_local, m.is_utc) = (true, false);
            }
            return Some(());
        }
        "utc" => {
            if !m.is_utc {
                // The offset is that of the result, so a second look corrects the first.
                let first = Moment { ms: m.ms - offset(context, m), ..*m };
                m.ms -= offset(context, &first);
                (m.is_utc, m.is_local) = (true, false);
            }
            return Some(());
        }
        "subsec" | "subsecond" => {
            m.subsec = true;
            return Some(());
        }
        "ceiling" | "floor" => return Some(()),
        _ => {}
    }
    if let Some(what) = text.strip_prefix("start of ") {
        let mut p = m.parts();
        (p.hour, p.minute, p.ms) = (0, 0, 0);
        match what {
            "month" => p.day = 1,
            "year" => (p.month, p.day) = (1, 1),
            "day" => {}
            _ => return None,
        }
        m.ms = Moment::of_parts(&p).ms;
        return Some(());
    }
    if let Some(day) = text.strip_prefix("weekday ") {
        let Some(Value::Int(day @ 0..=6)) =
            number::parse(day.as_bytes()).map(|v| v.apply(crate::value::Affinity::Integer))
        else {
            return None;
        };
        let own = ((m.ms + 129_600_000) / DAY).rem_euclid(7);
        m.ms += (day - own).rem_euclid(7) * DAY;
        return Some(());
    }
    distance(m, &text)
}

/// `+3 days`, `-02:30` or `+0001-02-03 04:05`
fn distance(m: &mut Moment, text: &str) -> Option<()> {
    let bytes = text.as_bytes();
    if !matches!(bytes.first(), Some(b'+' | b'-' | b'0'..=b'9' | b'.')) {
        return None;
    }
    let signed = matches!(bytes[0], b'+' | b'-');
    let sign = if bytes[0] == b'-' { -1 } else { 1 };
    let plain = &bytes[usize::from(signed)..];
    if signed && let Some((years, rest)) = digits(plain, 4).filter(|(_, r)| r.first() == Some(&b'-')) {
        let (months, rest) = digits(&rest[1..], 2)?;
        let (days, rest) = digits(rest.strip_prefix(b"-")?, 2)?;
        if months > 11 || days > 30 {
            return None;
        }
        add_months(m, sign * (years * 12 + months));
        m.ms += sign * days * DAY;
        let rest = skip_blanks(rest);
        if !rest.is_empty() {
            m.ms += sign * time(rest)?.0;
        }
        return Some(());
    }
    if let Some((ms, _)) = time(plain).filter(|_| plain.get(2) == Some(&b':')) {
        m.ms += sign * ms;
        return Some(());
    }
    let len =
        bytes.iter().enumerate().take_while(|(i, c)| c.is_ascii_digit() || **c == b'.' || *i == 0).count();
    let r: f64 = text[..len].trim_start_matches('+').parse().ok()?;
    let unit = text[len..].trim();
    let unit = unit.strip_suffix('s').unwrap_or(unit);
    let half = if r < 0.0 { -0.5 } else { 0.5 };
    let (limit, ms) = match unit {
        "second" => (4.6427e14, 1000.0),
        "minute" => (7.7379e12, 60_000.0),
        "hour" => (1.2897e11, 3_600_000.0),
        "day" => (5_373_485.0, DAY as f64),
        "month" | "year" => {
            let (limit, months, days) =
                if unit == "month" { (176_546.0, 1, 30.0) } else { (14713.0, 12, 365.0) };
            if r.abs() >= limit {
                return None;
            }
            add_months(m, r as i64 * months);
            let rest = r - r.trunc();
            if rest != 0.0 {
                m.ms += (rest * days * DAY as f64 + half) as i64;
            }
            return Some(());
        }
        _ => return None,
    };
    if r.abs() >= limit {
        return None;
    }
    m.ms += (r * ms + half) as i64;
    Some(())
}

fn add_months(m: &mut Moment, months: i64) {
    let mut p = m.parts();
    let all = p.year * 12 + p.month - 1 + months;
    (p.year, p.month) = (all.div_euclid(12), all.rem_euclid(12) + 1);
    // A day that the month does not have is one of the next month.
    m.ms = Moment::of_parts(&p).ms;
}

fn moment(context: &mut Context<'_>, args: &[Value]) -> Option<Moment> {
    let Some(first) = args.first() else { return Some(now(context)) };
    let mut m = of_value(context, first)?;
    for (i, modifier) in args[1..].iter().enumerate() {
        if modifier.is_null() {
            return None;
        }
        modify(context, &mut m, &modifier.to_text().text(), i == 0)?;
    }
    m.is_valid().then_some(m)
}

fn date_text(p: &Parts) -> String {
    let sign = if p.year < 0 { "-" } else { "" };
    format!("{sign}{:04}-{:02}-{:02}", p.year.abs(), p.month, p.day)
}

fn time_text(m: &Moment, p: &Parts) -> String {
    let (hour, minute, ms) = (p.hour, p.minute, p.ms);
    if m.subsec {
        format!("{hour:02}:{minute:02}:{:02}.{:03}", ms / 1000, ms % 1000)
    } else {
        format!("{hour:02}:{minute:02}:{:02}", ms / 1000)
    }
}

/// The day of the week, with Monday as 0.
fn weekday(m: &Moment) -> i64 {
    ((m.ms + 43_200_000) / DAY).rem_euclid(7)
}

fn day_of_year(m: &Moment, p: &Parts) -> i64 {
    let start = Moment { ms: day_ms(p.year, 1, 1), ..*m };
    (m.ms - start.ms).div_euclid(DAY)
}

fn strftime(m: &Moment, format: &str) -> Option<String> {
    let p = m.parts();
    let mut out = String::with_capacity(format.len() + 16);
    let mut chars = format.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let hour12 = (p.hour + 11) % 12 + 1;
        out += &match chars.next()? {
            'd' => format!("{:02}", p.day),
            'e' => format!("{:2}", p.day),
            'f' => format!("{:02}.{:03}", p.ms / 1000, p.ms % 1000),
            'F' => date_text(&p),
            'G' | 'g' | 'V' if format.contains('%') => {
                // The week belongs to the year that has its Thursday.
                let thursday = Moment { ms: m.ms + (3 - weekday(m)) * DAY, ..*m };
                let t = thursday.parts();
                let week = day_of_year(&thursday, &t) / 7 + 1;
                match format[..format.len() - chars.as_str().len()].chars().next_back() {
                    Some('V') => format!("{week:02}"),
                    Some('g') => format!("{:02}", t.year % 100),
                    _ => format!("{:04}", t.year),
                }
            }
            'H' => format!("{:02}", p.hour),
            'I' => format!("{hour12:02}"),
            'j' => format!("{:03}", day_of_year(m, &p) + 1),
            'J' => number::general(m.ms as f64 / DAY as f64, 16, false),
            'k' => format!("{:2}", p.hour),
            'l' => format!("{hour12:2}"),
            'm' => format!("{:02}", p.month),
            'M' => format!("{:02}", p.minute),
            'p' => if p.hour >= 12 { "PM" } else { "AM" }.to_owned(),
            'P' => if p.hour >= 12 { "pm" } else { "am" }.to_owned(),
            'R' => format!("{:02}:{:02}", p.hour, p.minute),
            's' if m.subsec => number::real_text((m.ms - EPOCH) as f64 / 1000.0),
            's' => m.seconds().to_string(),
            'S' => format!("{:02}", p.ms / 1000),
            'T' => format!("{:02}:{:02}:{:02}", p.hour, p.minute, p.ms / 1000),
            'u' => (weekday(m) + 1).to_string(),
            'U' => format!("{:02}", (day_of_year(m, &p) + 7 - (weekday(m) + 1) % 7) / 7),
            'w' => ((weekday(m) + 1) % 7).to_string(),
            'W' => format!("{:02}", (day_of_year(m, &p) + 7 - weekday(m)) / 7),
            'Y' => format!("{:04}", p.year),
            '%' => "%".to_owned(),
            _ => return None,
        };
    }
    Some(out)
}

pub(crate) fn register(f: &mut Functions) {
    const ANY: (usize, usize) = (0, usize::MAX);
    f.scalar("date", ANY, |c, a| Ok(moment(c, a).map(|m| date_text(&m.parts())).into()));
    f.scalar("time", ANY, |c, a| Ok(moment(c, a).map(|m| time_text(&m, &m.parts())).into()));
    f.scalar("datetime", ANY, |c, a| {
        Ok(moment(c, a)
            .map(|m| (m, m.parts()))
            .map(|(m, p)| format!("{} {}", date_text(&p), time_text(&m, &p)))
            .into())
    });
    f.scalar("julianday", ANY, |c, a| Ok(moment(c, a).map(|m| m.ms as f64 / DAY as f64).into()));
    f.scalar("unixepoch", ANY, |c, a| {
        let Some(m) = moment(c, a) else { return Ok(Value::Null) };
        Ok(if m.subsec { Value::Real((m.ms - EPOCH) as f64 / 1000.0) } else { Value::Int(m.seconds()) })
    });
    f.scalar("strftime", (1, usize::MAX), |c, a| {
        if a[0].is_null() {
            return Ok(Value::Null);
        }
        let Some(m) = moment(c, &a[1..]) else { return Ok(Value::Null) };
        Ok(strftime(&m, &a[0].to_text().text()).into())
    });
    for (name, format) in [
        ("current_date", "%Y-%m-%d"),
        ("current_time", "%H:%M:%S"),
        ("current_timestamp", "%Y-%m-%d %H:%M:%S"),
    ] {
        f.scalar(name, (0, 0), move |c, _| Ok(strftime(&now(c), format).into()));
    }
    f.make_volatile(&["current_date", "current_time", "current_timestamp"]);
}
