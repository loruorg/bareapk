//! The satellites that the receiver sees, for an app that asks for them, and the messages of the receiver in the format of
//! NMEA 0183.

use std::fmt::Write;

use bareapk_vm::{Env, Ref, Thrown};

use super::location::Position;
use crate::dates::date_of;

struct Satellite {
    kind: i32,
    number: i32,
    /// dB-Hz.
    signal: f32,
    /// Degrees above the horizon, and from north to east.
    height: f32,
    direction: f32,
}

/// As many as a phone sees under a free sky, when nobody has said another number.
pub(crate) const USUAL: u8 = 8;

/// Satellites, all in use. The first ones are of the kind GPS, and the others of Galileo, BeiDou and GLONASS.
fn seen(count: usize) -> Vec<Satellite> {
    /// So many of each kind. Four times as many are the most that somebody can ask for.
    const OF_KIND: usize = 15;
    // `GnssStatus.CONSTELLATION_*`, how many numbers each of them has, and the steps between those that are seen.
    const KINDS: [(i32, usize, usize); 4] = [(1, 32, 3), (6, 36, 5), (5, 63, 5), (3, 24, 5)];
    let one = |n: usize| {
        let (kind, numbers, step) = KINDS[n / OF_KIND % KINDS.len()];
        Satellite {
            kind,
            number: (step * (n % OF_KIND) % numbers) as i32 + 1,
            signal: 30.0 + (n % 16) as f32,
            height: 20.0 + (8 * n % 64) as f32,
            direction: (45 * n % 360) as f32,
        }
    };
    (0..count).map(one).collect()
}

/// `GnssStatus`.
pub(super) fn status(env: &Env, count: usize) -> Result<Ref, Thrown> {
    /// Flags for known orbits and "used in fix".
    const FLAGS: i32 = 0b111;
    let seen = seen(count);
    let each = |value: fn(&Satellite) -> f32| env.new_array_from(&seen.iter().map(value).collect::<Vec<_>>());
    let arguments = (
        count as i32,
        env.new_array_from(&seen.iter().map(|s| s.number << 12 | s.kind << 8 | FLAGS).collect::<Vec<_>>())?,
        each(|s| s.signal)?,
        each(|s| s.height)?,
        each(|s| s.direction)?,
        each(|_| 1_575.42e6)?,
        each(|s| s.signal - 3.0)?,
    );
    let text = "(I[I[F[F[F[F[F)Landroid/location/GnssStatus;";
    env.call_static("android/location/GnssStatus", "wrap", text, arguments)
}

/// A message with its sum and the end of the line.
fn sentence(text: &str) -> String {
    let sum = text.bytes().fold(0, |sum, byte| sum ^ byte);
    format!("${text}*{sum:02X}\r\n")
}

/// Degrees and minutes in one number, and the letter of the side.
fn angle(degrees: f64, digits: usize, sides: [char; 2]) -> String {
    const MINUTE: u64 = 1_000_000;
    let all = (degrees.abs() * 60.0 * MINUTE as f64).round() as u64;
    let (whole, rest) = (all / (60 * MINUTE), all % (60 * MINUTE));
    let side = sides[usize::from(degrees < 0.0)];
    format!("{whole:0digits$}{:02}.{:06},{side}", rest / MINUTE, rest % MINUTE)
}

/// What a receiver says about a position. `time` is in milliseconds since 1970.
pub(super) fn sentences(at: &Position, time: i64, count: usize) -> Vec<String> {
    let seconds = time.div_euclid(1000);
    let (year, month, day) = date_of(seconds.div_euclid(86_400));
    let of_day = seconds.rem_euclid(86_400);
    let hundredths = time.rem_euclid(1000) / 10;
    let clock = format!("{:02}{:02}{:02}.{hundredths:02}", of_day / 3600, of_day / 60 % 60, of_day % 60);
    let date = format!("{day:02}{month:02}{:02}", year.rem_euclid(100));
    let place = format!("{},{}", angle(at.latitude, 2, ['N', 'S']), angle(at.longitude, 3, ['E', 'W']));
    let seen = seen(count);
    let (knots, hours) = (at.speed * 3600.0 / 1852.0, at.speed * 3.6);
    let way = at.bearing.map(|way| format!("{way:.1}")).unwrap_or_default();
    let mut used = String::new();
    for n in 0..12 {
        used.push(',');
        if let Some(satellite) = seen.get(n) {
            let _ = write!(used, "{:02}", satellite.number);
        }
    }
    let mut out = vec![
        format!("GPGGA,{clock},{place},1,{count:02},0.9,{:.1},M,0.0,M,,", at.altitude),
        format!("GPRMC,{clock},A,{place},{knots:.1},{way},{date},,,A"),
        format!("GPVTG,{way},T,,M,{knots:.1},N,{hours:.1},K,A"),
        format!("GPGSA,A,3{used},1.6,0.9,1.3"),
    ];
    let pages = seen.chunks(4);
    let last = pages.len();
    for (page, satellites) in pages.enumerate() {
        let mut text = format!("GPGSV,{last},{},{count:02}", page + 1);
        for s in satellites {
            let _ = write!(text, ",{:02},{:02.0},{:03.0},{:02.0}", s.number, s.height, s.direction, s.signal);
        }
        out.push(text);
    }
    out.iter().map(|text| sentence(text)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_receiver_says_where_it_is() {
        // The sum of a well-known example.
        assert!(sentence("GPGLL,5057.970,N,00146.110,E,142451,A").ends_with("*27\r\n"));
        assert_eq!(angle(-0.999_999_999_9, 3, ['E', 'W']), "00100.000000,W");
        let at = Position::new(52.52, -13.405, 35.0, 5.0);
        // 2024-02-29 12:34:56.789
        let all = sentences(&at, 1_709_210_096_789, USUAL.into());
        assert!(all[0].starts_with("$GPGGA,123456.78,5231.200000,N,01324.300000,W,1,08,0.9,35.0,M,0.0,M,,*"));
        assert!(all[1].starts_with("$GPRMC,123456.78,A,5231.200000,N,01324.300000,W,0.0,,290224,,,A*"));
        assert!(all[3].starts_with("$GPGSA,A,3,01,04,07,10,13,16,19,22,,,,,1.6,0.9,1.3*"));
        assert!(all[4].starts_with("$GPGSV,2,1,08,01,20,000,30,04,28,045,31,07,36,090,32,10,44,135,33*"));
        assert_eq!(all.len(), 6);
        let moves = Position { speed: 10.0, bearing: Some(90.0), ..at };
        let all = sentences(&moves, 1_709_210_096_789, 14);
        assert!(all[1].contains(",W,19.4,90.0,290224,"));
        assert!(all[2].starts_with("$GPVTG,90.0,T,,M,19.4,N,36.0,K,A*"));
        assert!(all[7].starts_with("$GPGSV,4,4,14,"));
    }

    #[test]
    fn no_satellite_is_there_twice() {
        let all: std::collections::HashSet<_> = seen(60).iter().map(|s| (s.kind, s.number)).collect();
        assert_eq!(all.len(), 60);
        assert!(seen(USUAL.into()).iter().all(|s| s.kind == 1));
    }
}
