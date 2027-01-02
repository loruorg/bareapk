//! Dates in the time zone of the device.

use std::sync::Arc;

use bareapk_os::Os;
use bareapk_os::abi::{O_CLOEXEC, O_RDONLY};

/// A moment as a calendar shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Date {
    /// Seconds since 1970 in UTC.
    pub at: i64,
    pub nanos: u32,
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// 0 is Sunday.
    pub weekday: u32,
    /// Day in the year from 0 on.
    pub yearday: u32,
    /// Seconds east of UTC, and the short name of the zone.
    pub offset: i64,
    pub zone: String,
}

const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Days since 1970 of a date. Months and days outside of their range count on.
pub(crate) fn days_of(year: i64, month: i64, day: i64) -> i64 {
    let (year, month) = (year + (month - 1).div_euclid(12), (month - 1).rem_euclid(12) + 1);
    // Years that begin in March have the day that is sometimes missing at their end.
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let of_era = shifted.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// Year, month and day of a number of days since 1970.
fn date_of(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    (era * 400 + year + i64::from(month <= 2), month as u32, day as u32)
}

impl Date {
    pub fn new(at: i64, offset: i64, zone: &str) -> Date {
        let local = at.saturating_add(offset);
        let (days, seconds) = (local.div_euclid(86_400), local.rem_euclid(86_400) as u32);
        let (year, month, day) = date_of(days);
        Date {
            at,
            nanos: 0,
            year,
            month,
            day,
            hour: seconds / 3600,
            minute: seconds / 60 % 60,
            second: seconds % 60,
            weekday: (days + 4).rem_euclid(7) as u32,
            yearday: (days - days_of(year, 1, 1)) as u32,
            offset,
            zone: zone.to_owned(),
        }
    }

    /// Writes the date as `strftime` does.
    pub fn format(&self, format: &str) -> String {
        let mut out = String::new();
        let mut letters = format.chars();
        while let Some(letter) = letters.next() {
            if letter != '%' {
                out.push(letter);
                continue;
            }
            let mut kind = letters.next();
            // `%-d` and `%_d` write numbers without zeros in front, or with blanks.
            let fill = kind.filter(|c| "-_0^#".contains(*c));
            if fill.is_some() {
                kind = letters.next();
            }
            let number = |n: i64, width: usize| match fill {
                Some('-') => n.to_string(),
                Some('_') => format!("{n:>width$}"),
                _ => format!("{n:0>width$}"),
            };
            let hour = if self.hour.is_multiple_of(12) { 12 } else { self.hour % 12 };
            let text = match kind {
                Some('Y') => self.year.to_string(),
                Some('C') => number(self.year.div_euclid(100), 2),
                Some('y') => number(self.year.rem_euclid(100), 2),
                Some('m') => number(self.month.into(), 2),
                Some('d') => number(self.day.into(), 2),
                Some('e') => format!("{:>2}", self.day),
                Some('H') => number(self.hour.into(), 2),
                Some('k') => format!("{:>2}", self.hour),
                Some('I') => number(hour.into(), 2),
                Some('l') => format!("{hour:>2}"),
                Some('M') => number(self.minute.into(), 2),
                Some('S') => number(self.second.into(), 2),
                Some('N') => format!("{:09}", self.nanos),
                Some('s') => self.at.to_string(),
                Some('j') => number(i64::from(self.yearday) + 1, 3),
                Some('u') => (if self.weekday == 0 { 7 } else { self.weekday }).to_string(),
                Some('w') => self.weekday.to_string(),
                Some('U') => number(i64::from((self.yearday + 7 - self.weekday) / 7), 2),
                Some('W') => number(i64::from((self.yearday + 7 - (self.weekday + 6) % 7) / 7), 2),
                Some('a') => DAYS[self.weekday as usize][..3].to_owned(),
                Some('A') => DAYS[self.weekday as usize].to_owned(),
                Some('b' | 'h') => MONTHS[self.month as usize - 1][..3].to_owned(),
                Some('B') => MONTHS[self.month as usize - 1].to_owned(),
                Some('p') => if self.hour < 12 { "AM" } else { "PM" }.to_owned(),
                Some('P') => if self.hour < 12 { "am" } else { "pm" }.to_owned(),
                Some('F') => self.format("%Y-%m-%d"),
                Some('T') => self.format("%H:%M:%S"),
                Some('R') => self.format("%H:%M"),
                Some('r') => self.format("%I:%M:%S %p"),
                Some('D' | 'x') => self.format("%m/%d/%y"),
                Some('X') => self.format("%H:%M:%S"),
                Some('c') => self.format("%a %b %e %H:%M:%S %Y"),
                Some('z') => {
                    let minutes = self.offset.abs() / 60;
                    format!(
                        "{}{:02}{:02}",
                        if self.offset < 0 { '-' } else { '+' },
                        minutes / 60,
                        minutes % 60
                    )
                }
                Some('Z') => self.zone.clone(),
                Some('n') => "\n".into(),
                Some('t') => "\t".into(),
                Some('%') => "%".into(),
                Some(other) => format!("%{other}"),
                None => "%".into(),
            };
            out += &text;
        }
        out
    }
}

/// Where a device keeps the rules of all zones.
const FILES: [&str; 3] = [
    "/apex/com.android.tzdata/etc/tz/tzdata",
    "/data/misc/zoneinfo/current/tzdata",
    "/system/usr/share/zoneinfo/tzdata",
];

fn read(os: &Arc<Os>, path: &str) -> Option<Vec<u8>> {
    let fd = os.open(path, O_RDONLY | O_CLOEXEC, 0).ok()?;
    let data = crate::io::Input::file(os, fd).all().ok()?;
    (!data.is_empty()).then_some(data)
}

fn word(data: &[u8], at: usize) -> Option<i64> {
    Some(i32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?).into())
}

/// The rules of one zone from the file with all of them.
fn rules(data: &[u8], name: &str) -> Option<Vec<u8>> {
    let (index, start) = (word(data, 12)? as usize, word(data, 16)? as usize);
    for entry in data.get(index..start)?.as_chunks::<52>().0 {
        let end = entry[..40].iter().position(|b| *b == 0).unwrap_or(40);
        if &entry[..end] == name.as_bytes() {
            let (at, length) = (word(entry, 40)? as usize, word(entry, 44)? as usize);
            return data.get(start + at..start + at + length).map(<[u8]>::to_vec);
        }
    }
    None
}

/// Offset and short name of a zone at a moment, from its rules in the form of TZif.
fn offset(data: &[u8], at: i64) -> Option<(i64, String)> {
    let count = |place: usize| word(data, 20 + place * 4).and_then(|n| usize::try_from(n).ok());
    if !data.starts_with(b"TZif") {
        return None;
    }
    let (utc, std, leap, times, types, letters) =
        (count(0)?, count(1)?, count(2)?, count(3)?, count(4)?, count(5)?);
    let mut start = 44;
    let mut size = 4;
    let (mut times, mut types, mut letters) = (times, types, letters);
    if data[4] >= b'2' {
        // The second part has times with 64 bits.
        start += times * 5 + types * 6 + letters + leap * 8 + std + utc;
        let count = |place: usize| word(data, start + 20 + place * 4).and_then(|n| usize::try_from(n).ok());
        (times, types, letters) = (count(3)?, count(4)?, count(5)?);
        start += 44;
        size = 8;
    }
    let time = |i: usize| -> Option<i64> {
        let place = start + i * size;
        if size == 4 {
            word(data, place)
        } else {
            Some(i64::from_be_bytes(data.get(place..place + 8)?.try_into().ok()?))
        }
    };
    let mut kind = 0;
    for i in 0..times {
        if time(i)? > at {
            break;
        }
        kind = usize::from(*data.get(start + times * size + i)?);
    }
    let kinds = start + times * (size + 1);
    let entry = kinds + kind.min(types.checked_sub(1)?) * 6;
    let name = kinds + types * 6;
    let name = data.get(name + usize::from(*data.get(entry + 5)?)..name + letters)?;
    let name = name.split(|b| *b == 0).next().unwrap_or_default();
    Some((word(data, entry)?, String::from_utf8_lossy(name).into_owned()))
}

/// A moment in the time zone of the device, or in the one that `TZ` names.
pub(crate) fn local(os: &Arc<Os>, zone: Option<&str>, at: i64) -> Date {
    let zone = zone.map(str::to_owned).or_else(|| os.property("persist.sys.timezone")).unwrap_or_default();
    if zone.is_empty() || zone == "UTC" || zone == "GMT" {
        return Date::new(at, 0, if zone.is_empty() { "UTC" } else { &zone });
    }
    let found = FILES.iter().find_map(|file| rules(&read(os, file)?, &zone));
    let found = found.and_then(|rules| offset(&rules, at));
    let (offset, name) = found.unwrap_or_else(|| (0, "UTC".into()));
    Date::new(at, offset, &name)
}

/// Seconds that a clock in the time zone of the device is ahead of one in Greenwich, at a moment in seconds since 1970.
pub fn ahead_of_greenwich(os: &Arc<Os>, at: i64) -> i64 {
    local(os, None, at).offset
}

/// Reads `@seconds`, `2024-05-06 07:08:09`, `05060708` and `050607082024.09`. The offset is that of the device.
pub(crate) fn parse(text: &str, offset: i64) -> Option<i64> {
    let text = text.trim();
    if let Some(seconds) = text.strip_prefix('@') {
        return seconds.split('.').next()?.parse().ok();
    }
    if text.contains('-') {
        let (text, offset) = match text.strip_suffix('Z') {
            Some(text) => (text, 0),
            None => (text, offset),
        };
        let (date, time) = text.split_once(['T', ' ']).unwrap_or((text, "0:0"));
        let numbers = |text: &str, sign: char| -> Option<Vec<i64>> {
            text.split(sign).map(|n| n.split('.').next()?.trim().parse().ok()).collect()
        };
        let (date, time) = (numbers(date, '-')?, numbers(time, ':')?);
        let [year, month, day] = date[..] else { return None };
        let (hour, minute) = (*time.first()?, time.get(1).copied().unwrap_or(0));
        let second = time.get(2).copied().unwrap_or(0);
        let fits = (1..=12).contains(&month) && (1..=31).contains(&day) && (0..100_000).contains(&year);
        let fits = fits && (0..24).contains(&hour) && (0..60).contains(&minute) && (0..61).contains(&second);
        return fits
            .then(|| days_of(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset);
    }
    let (digits, second) = text.split_once('.').unwrap_or((text, "0"));
    if !digits.is_ascii() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let pair = |at: usize| digits.get(at..at + 2)?.parse::<i64>().ok();
    let year = match digits.len() {
        8 => Date::new(0, 0, "").year,
        10 => 2000 + pair(8)?,
        12 => pair(8)? * 100 + pair(10)?,
        _ => return None,
    };
    let time = pair(4)? * 3600 + pair(6)? * 60 + second.parse::<i64>().ok()?;
    Some(days_of(year, pair(0)?, pair(2)?) * 86_400 + time - offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_go_both_ways() {
        for days in (-800_000..800_000).step_by(97) {
            let (year, month, day) = date_of(days);
            assert_eq!(days_of(year, month.into(), day.into()), days);
        }
        let date = Date::new(1_709_210_096, 3600, "CET");
        assert_eq!(date.format("%F %T %z %Z %a %j %u"), "2024-02-29 13:34:56 +0100 CET Thu 060 4");
        assert_eq!(date.format("%-d %e %I%p %y %% %q"), "29 29 01PM 24 % %q");
    }

    #[test]
    fn reads_dates() {
        assert_eq!(parse("@12", 0), Some(12));
        assert_eq!(parse("2024-02-29T12:34:56Z", 3600), Some(1_709_210_096));
        assert_eq!(parse("2024-02-29 13:34:56", 3600), Some(1_709_210_096));
        assert_eq!(parse("022912342024.56", 0), Some(1_709_210_096));
        assert_eq!([parse("2024-13-01", 0), parse("x", 0), parse("", 0), parse("12", 0)], [None; 4]);
    }

    #[test]
    fn finds_offsets() {
        // One change at 100 from +1 h (A) to +2 h (B), in the first form of the file.
        let mut data = b"TZif\0".to_vec();
        data.resize(20, 0);
        for count in [0, 0, 0, 1, 2, 4] {
            data.extend(i32::to_be_bytes(count));
        }
        data.extend(100i32.to_be_bytes());
        data.push(1);
        for (offset, name) in [(3600i32, 0u8), (7200, 2)] {
            data.extend(offset.to_be_bytes());
            data.extend([0, name]);
        }
        data.extend(b"A\0B\0");
        assert_eq!(offset(&data, 99), Some((3600, "A".into())));
        assert_eq!(offset(&data, 100), Some((7200, "B".into())));
        for length in 0..data.len() {
            offset(&data[..length], 100);
        }
    }
}
