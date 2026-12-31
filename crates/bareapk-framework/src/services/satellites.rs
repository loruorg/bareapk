//! The satellites that the receiver sees, for an app that asks for them, and the messages of the receiver in the format of
//! NMEA 0183.

use std::fmt::Write;

use bareapk_vm::{Env, Ref, Thrown};

use super::location::Position;
use crate::dates::date_of;

struct Satellite {
    number: i32,
    /// dB-Hz.
    signal: f32,
    /// Degrees above the horizon, and from north to east.
    height: f32,
    direction: f32,
}

const COUNT: usize = 8;

/// Satellites of the kind GPS, all in use.
fn seen() -> [Satellite; COUNT] {
    std::array::from_fn(|n| Satellite {
        number: 3 * n as i32 + 1,
        signal: 30.0 + n as f32,
        height: 20.0 + 8.0 * n as f32,
        direction: 45.0 * n as f32,
    })
}

/// `GnssStatus`.
pub(super) fn status(env: &Env) -> Result<Ref, Thrown> {
    /// `GnssStatus.CONSTELLATION_GPS`, and flags for known orbits and "used in fix".
    const KIND: i32 = 1 << 8 | 0b111;
    let seen = seen();
    let each = |value: fn(&Satellite) -> f32| env.new_array_from(&seen.each_ref().map(value));
    let arguments = (
        COUNT as i32,
        env.new_array_from(&seen.each_ref().map(|s| s.number << 12 | KIND))?,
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

/// What a receiver that stands still says about a position. `time` is in milliseconds since 1970.
pub(super) fn sentences(at: &Position, time: i64) -> Vec<String> {
    let seconds = time.div_euclid(1000);
    let (year, month, day) = date_of(seconds.div_euclid(86_400));
    let of_day = seconds.rem_euclid(86_400);
    let hundredths = time.rem_euclid(1000) / 10;
    let clock = format!("{:02}{:02}{:02}.{hundredths:02}", of_day / 3600, of_day / 60 % 60, of_day % 60);
    let date = format!("{day:02}{month:02}{:02}", year.rem_euclid(100));
    let place = format!("{},{}", angle(at.latitude, 2, ['N', 'S']), angle(at.longitude, 3, ['E', 'W']));
    let seen = seen();
    let mut used = String::new();
    for n in 0..12 {
        used.push(',');
        if let Some(satellite) = seen.get(n) {
            let _ = write!(used, "{:02}", satellite.number);
        }
    }
    let mut out = vec![
        format!("GPGGA,{clock},{place},1,{COUNT:02},0.9,{:.1},M,0.0,M,,", at.altitude),
        format!("GPRMC,{clock},A,{place},0.0,,{date},,,A"),
        "GPVTG,,T,,M,0.0,N,0.0,K,A".to_owned(),
        format!("GPGSA,A,3{used},1.6,0.9,1.3"),
    ];
    let pages = seen.chunks(4);
    let count = pages.len();
    for (page, satellites) in pages.enumerate() {
        let mut text = format!("GPGSV,{count},{},{COUNT:02}", page + 1);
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
        let at = Position { latitude: 52.52, longitude: -13.405, altitude: 35.0, accuracy: 5.0 };
        // 2024-02-29 12:34:56.789
        let all = sentences(&at, 1_709_210_096_789);
        assert!(all[0].starts_with("$GPGGA,123456.78,5231.200000,N,01324.300000,W,1,08,0.9,35.0,M,0.0,M,,*"));
        assert!(all[1].starts_with("$GPRMC,123456.78,A,5231.200000,N,01324.300000,W,0.0,,290224,,,A*"));
        assert!(all[3].starts_with("$GPGSA,A,3,01,04,07,10,13,16,19,22,,,,,1.6,0.9,1.3*"));
        assert!(all[4].starts_with("$GPGSV,2,1,08,01,20,000,30,04,28,045,31,07,36,090,32,10,44,135,33*"));
        assert_eq!(all.len(), 6);
    }
}
