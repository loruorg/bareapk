//! A way that the phone goes: where it is at a moment.

use std::time::Instant;

use bareapk_control::phone::{Place, Repeat, Route, RoutePoint};
use parking_lot::Mutex;

use crate::services::location::meters;

/// Meters per second of a person who walks.
const WALK: f64 = 1.4;

/// When the phone has set out.
#[derive(Debug)]
pub(crate) struct Departure(Mutex<Instant>);

impl Departure {
    pub fn now() -> Self {
        Self(Mutex::new(Instant::now()))
    }

    pub fn again(&self) {
        *self.0.lock() = Instant::now();
    }

    pub fn at(&self) -> Instant {
        *self.0.lock()
    }
}

#[derive(Debug, PartialEq)]
struct Moment {
    latitude: f64,
    longitude: f64,
    altitude: Option<f64>,
    speed: f64,
    bearing: Option<f64>,
}

/// Puts the phone to where its way has brought it after these seconds.
pub(super) fn follow(place: &mut Place, seconds: f64) {
    let Some(now) = place.route.as_ref().and_then(|route| after(route, seconds)) else { return };
    place.latitude = Some(now.latitude);
    place.longitude = Some(now.longitude);
    place.altitude = now.altitude.or(place.altitude);
    (place.speed, place.bearing) = (Some(now.speed), now.bearing);
}

/// From one point to the next one.
struct Leg<'a> {
    from: &'a RoutePoint,
    to: &'a RoutePoint,
    meters: f64,
    seconds: f64,
}

fn legs(route: &Route) -> impl Iterator<Item = Leg<'_>> {
    let speed = route.speed.unwrap_or(WALK);
    route.points.iter().flatten().zip(route.points.iter().flatten().skip(1)).map(move |(from, to)| {
        let meters = meters((from.latitude, from.longitude), (to.latitude, to.longitude));
        let usual = if meters > 0.0 { meters / speed } else { 0.0 };
        Leg { from, to, meters, seconds: to.seconds.unwrap_or(usual) }
    })
}

fn after(route: &Route, seconds: f64) -> Option<Moment> {
    let last = route.points.as_ref()?.last()?;
    let all: f64 = legs(route).map(|leg| leg.seconds).sum();
    let turns = all > 0.0 && all.is_finite();
    let (mut left, is_back) = match route.repeat {
        Some(Repeat::Again) if turns => (seconds % all, false),
        Some(Repeat::Back) if turns => {
            let at = seconds % (2.0 * all);
            if at > all { (2.0 * all - at, true) } else { (at, false) }
        }
        _ => (seconds, false),
    };
    for leg in legs(route) {
        if left < leg.seconds {
            return Some(leg.at(left / leg.seconds, is_back));
        }
        left -= leg.seconds;
    }
    Some(Moment {
        latitude: last.latitude,
        longitude: last.longitude,
        altitude: last.altitude,
        speed: 0.0,
        bearing: None,
    })
}

impl Leg<'_> {
    fn at(&self, part: f64, is_back: bool) -> Moment {
        let between = |a: f64, b: f64| a + (b - a) * part;
        let (from, to) = (self.from, self.to);
        // The short way, also where the degrees begin again.
        let east = (to.longitude - from.longitude + 540.0).rem_euclid(360.0) - 180.0;
        let longitude = (from.longitude + east * part + 540.0).rem_euclid(360.0) - 180.0;
        let (a, b, turn) = (from.latitude.to_radians(), to.latitude.to_radians(), east.to_radians());
        let ahead = (turn.sin() * b.cos()).atan2(a.cos() * b.sin() - a.sin() * b.cos() * turn.cos());
        let bearing = (ahead.to_degrees() + if is_back { 180.0 } else { 0.0 }).rem_euclid(360.0);
        Moment {
            latitude: between(from.latitude, to.latitude),
            longitude,
            altitude: from.altitude.zip(to.altitude).map(|(a, b)| between(a, b)).or(from.altitude),
            speed: if self.seconds.is_finite() { self.meters / self.seconds } else { 0.0 },
            bearing: (self.meters > 0.0).then_some(bearing),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(latitude: f64, longitude: f64, seconds: Option<f64>) -> RoutePoint {
        RoutePoint { latitude, longitude, altitude: None, seconds }
    }

    fn route(points: Vec<RoutePoint>, repeat: Option<Repeat>) -> Route {
        Route { points: Some(points), speed: Some(10.0), repeat }
    }

    fn place(route: &Route, seconds: f64) -> (f64, f64, f64, Option<f64>) {
        let now = after(route, seconds).unwrap();
        let round = |v: f64| (v * 1e4).round() / 1e4;
        (round(now.latitude), round(now.longitude), now.speed.round(), now.bearing.map(f64::round))
    }

    #[test]
    fn a_phone_goes_from_point_to_point() {
        let way =
            route(vec![point(0.0, 0.0, None), point(0.0, 1.0, Some(100.0)), point(1.0, 1.0, None)], None);
        assert_eq!(place(&way, 0.0), (0.0, 0.0, 1112.0, Some(90.0)));
        assert_eq!(place(&way, 50.0), (0.0, 0.5, 1112.0, Some(90.0)));
        // A degree at 10 meters in a second takes three hours.
        assert_eq!(place(&way, 100.0 + 5559.754), (0.5, 1.0, 10.0, Some(0.0)));
        assert_eq!(place(&way, 1e6), (1.0, 1.0, 0.0, None));
    }

    #[test]
    fn a_way_can_begin_again_or_go_back() {
        let points = || vec![point(0.0, 0.0, None), point(0.0, 1.0, Some(100.0))];
        assert_eq!(place(&route(points(), Some(Repeat::Again)), 125.0).1, 0.25);
        let back = route(points(), Some(Repeat::Back));
        assert_eq!((place(&back, 125.0).1, place(&back, 125.0).3), (0.75, Some(270.0)));
        assert_eq!(place(&back, 225.0).1, 0.25);
    }

    #[test]
    fn a_way_crosses_the_line_of_the_date() {
        let way = route(vec![point(0.0, 179.0, None), point(0.0, -179.0, Some(4.0))], None);
        assert_eq!(place(&way, 1.0).1, 179.5);
        assert_eq!(place(&way, 3.0), (0.0, -179.5, 55598.0, Some(90.0)));
    }

    #[test]
    fn a_phone_without_speed_stays() {
        let mut way = route(vec![point(5.0, 5.0, None), point(6.0, 5.0, None)], Some(Repeat::Again));
        way.speed = Some(0.0);
        assert_eq!(place(&way, 1e9), (5.0, 5.0, 0.0, Some(0.0)));
        let here = route(vec![point(5.0, 5.0, None), point(5.0, 5.0, None)], Some(Repeat::Back));
        assert_eq!(place(&here, 7.0), (5.0, 5.0, 0.0, None));
    }
}
