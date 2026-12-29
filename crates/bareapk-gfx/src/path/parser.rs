//! Path data as text: the `pathData` of vector drawables, with the rules of `android.util.PathParser`.

use std::fmt;

use super::Path;
use crate::geom::{Matrix, Point, pt};

/// Parsed path data: commands with their numbers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PathData {
    verbs: Vec<u8>,
    /// How many numbers belong to each command.
    sizes: Vec<usize>,
    numbers: Vec<f32>,
}

/// Why a text is not path data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathDataError(String);

impl fmt::Display for PathDataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PathDataError {}

impl PathData {
    pub fn parse(text: &str) -> Result<PathData, PathDataError> {
        let s = text.as_bytes();
        let mut start = s.iter().take_while(|c| c.is_ascii_whitespace()).count();
        if start == s.len() {
            return Err(PathDataError("Path string cannot be empty.".into()));
        }
        let at = |e: PathDataError, start: usize| {
            PathDataError(format!("{}Failure occurred at position {start} of path: {text}", e.0))
        };
        let mut data = PathData::default();
        while start < s.len() {
            // An exponent is not a command.
            let is_verb = |c: &u8| c.is_ascii_alphabetic() && !matches!(c, b'e' | b'E');
            let end = s[start + 1..].iter().position(is_verb).map_or(s.len(), |i| start + 1 + i);
            let verb = s[start];
            let before = data.numbers.len();
            if !matches!(verb, b'z' | b'Z') {
                numbers(&s[start + 1..end], &mut data.numbers).map_err(|e| at(e, start))?;
            }
            let count = data.numbers.len() - before;
            check(verb, count).map_err(|e| at(e, start))?;
            data.verbs.push(verb);
            data.sizes.push(count);
            start = end;
        }
        Ok(data)
    }

    /// True when both have the same commands, so that [`PathData::interpolate`] works.
    pub fn can_morph(&self, other: &PathData) -> bool {
        self.verbs == other.verbs && self.sizes == other.sizes
    }

    pub fn interpolate(&self, other: &PathData, t: f32) -> Option<PathData> {
        self.can_morph(other).then(|| PathData {
            verbs: self.verbs.clone(),
            sizes: self.sizes.clone(),
            numbers: self.numbers.iter().zip(&other.numbers).map(|(a, b)| a * (1.0 - t) + b * t).collect(),
        })
    }

    pub fn to_path(&self) -> Path {
        let mut pen = Pen::default();
        let mut rest = &self.numbers[..];
        let mut previous = b'm';
        for (&verb, &size) in self.verbs.iter().zip(&self.sizes) {
            let (now, later) = rest.split_at(size);
            rest = later;
            if matches!(verb, b'z' | b'Z') {
                pen.path.close();
                pen.at = pen.start;
                pen.control = pen.start;
                pen.path.move_to(pen.start);
                previous = verb;
                continue;
            }
            for (i, n) in now.chunks_exact(arguments(verb).max(1)).enumerate() {
                pen.command(previous, verb, n, i > 0);
                previous = verb;
            }
        }
        pen.path
    }
}

/// How many numbers one use of a command takes.
fn arguments(verb: u8) -> usize {
    match verb.to_ascii_lowercase() {
        b'm' | b'l' | b't' => 2,
        b'h' | b'v' => 1,
        b'c' => 6,
        b's' | b'q' => 4,
        b'a' => 7,
        _ => 0,
    }
}

fn check(verb: u8, count: usize) -> Result<(), PathDataError> {
    let c = verb as char;
    let wanted = arguments(verb);
    if wanted == 0 {
        if !matches!(verb, b'z' | b'Z') {
            return Err(PathDataError(format!("{c} is not a valid verb. ")));
        }
        return Ok(());
    }
    if !count.is_multiple_of(wanted) {
        return Err(PathDataError(format!(
            "{c} needs to be followed by a multiple of {wanted} floats. However, {count} float(s) are found. "
        )));
    }
    Ok(())
}

/// Numbers are separated by spaces and commas, by a minus sign and by a second dot.
fn numbers(s: &[u8], out: &mut Vec<f32>) -> Result<(), PathDataError> {
    let mut start = 0;
    while start < s.len() {
        let mut end = start;
        let (mut dot, mut exponent, mut keep) = (false, false, false);
        while end < s.len() {
            let after_exponent = std::mem::take(&mut exponent);
            match s[end] {
                b' ' | b',' => break,
                b'-' if end != start && !after_exponent => {
                    keep = true;
                    break;
                }
                b'.' if dot => {
                    keep = true;
                    break;
                }
                b'.' => dot = true,
                b'e' | b'E' => exponent = true,
                _ => {}
            }
            end += 1;
        }
        if start < end {
            let word = &s[start..end];
            let Some(v) = leading_float(word) else {
                let rest = String::from_utf8_lossy(&s[start..]);
                return Err(PathDataError(format!("Float format error when parsing: {rest}")));
            };
            if v.is_infinite() {
                let rest = String::from_utf8_lossy(&s[start..]);
                return Err(PathDataError(format!("Float out of range:  {rest}")));
            }
            out.push(v);
        }
        start = if keep { end } else { end + 1 };
    }
    Ok(())
}

/// The longest number at the start, as `strtof` reads it.
fn leading_float(s: &[u8]) -> Option<f32> {
    let mut i = s.iter().take_while(|c| c.is_ascii_whitespace()).count();
    let start = i;
    if matches!(s.get(i), Some(b'+' | b'-')) {
        i += 1;
    }
    let digits = |i: &mut usize| {
        let from = *i;
        while s.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i - from
    };
    let mut n = digits(&mut i);
    if s.get(i) == Some(&b'.') {
        i += 1;
        n += digits(&mut i);
    }
    if n == 0 {
        return None;
    }
    if matches!(s.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(s.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        if digits(&mut j) > 0 {
            i = j;
        }
    }
    std::str::from_utf8(&s[start..i]).ok()?.parse().ok()
}

#[derive(Default)]
struct Pen {
    path: Path,
    at: Point,
    control: Point,
    start: Point,
}

impl Pen {
    fn command(&mut self, previous: u8, verb: u8, n: &[f32], again: bool) {
        let relative = verb.is_ascii_lowercase();
        let from = self.at;
        let p = |i: usize| {
            let q = pt(n[i], n[i + 1]);
            if relative { from + q } else { q }
        };
        let mirrored = |family: &[u8; 2]| {
            if family.contains(&previous.to_ascii_lowercase()) { from * 2.0 - self.control } else { from }
        };
        match verb.to_ascii_lowercase() {
            b'm' => {
                let q = p(0);
                if again {
                    self.path.line_to(q);
                } else {
                    self.path.move_to(q);
                    self.start = q;
                }
                self.at = q;
            }
            b'l' => {
                self.at = p(0);
                self.path.line_to(self.at);
            }
            b'h' => {
                self.at.x = if relative { from.x + n[0] } else { n[0] };
                self.path.line_to(self.at);
            }
            b'v' => {
                self.at.y = if relative { from.y + n[0] } else { n[0] };
                self.path.line_to(self.at);
            }
            b'c' => {
                self.control = p(2);
                self.at = p(4);
                self.path.cubic_to(p(0), self.control, self.at);
            }
            b's' => {
                let first = mirrored(b"cs");
                self.control = p(0);
                self.at = p(2);
                self.path.cubic_to(first, self.control, self.at);
            }
            b'q' => {
                self.control = p(0);
                self.at = p(2);
                self.path.quad_to(self.control, self.at);
            }
            b't' => {
                self.control = mirrored(b"qt");
                self.at = p(0);
                self.path.quad_to(self.control, self.at);
            }
            b'a' => {
                self.at = p(5);
                self.control = self.at;
                self.path.svg_arc_to(n[0], n[1], n[2], n[3] != 0.0, n[4] != 0.0, self.at);
            }
            _ => {}
        }
    }
}

impl Path {
    /// The elliptic arc of SVG from the last point to `to`.
    pub fn svg_arc_to(&mut self, rx: f32, ry: f32, degrees: f32, large: bool, clockwise: bool, to: Point) {
        let from = self.last_point().unwrap_or_default();
        if rx == 0.0 || ry == 0.0 || from == to {
            self.line_to(to);
            return;
        }
        let (mut rx, mut ry) = (rx.abs(), ry.abs());
        let mid = Matrix::rotate(-degrees).map_point((from - to) * 0.5);
        let k = mid.x * mid.x / (rx * rx) + mid.y * mid.y / (ry * ry);
        if k > 1.0 {
            // Radii that do not reach are made larger.
            rx *= k.sqrt();
            ry *= k.sqrt();
        }
        // In this space the ellipse is a circle with radius one.
        let to_unit = Matrix::scale(1.0 / rx, 1.0 / ry).concat(&Matrix::rotate(-degrees));
        let from_unit = Matrix::rotate(degrees).concat(&Matrix::scale(rx, ry));
        let (a, b) = (to_unit.map_point(from), to_unit.map_point(to));
        let d = b - a;
        let mut k = (1.0 / d.dot(d) - 0.25).max(0.0).sqrt();
        if clockwise == large {
            k = -k;
        }
        let center = a.lerp(b, 0.5) + pt(-d.y, d.x) * k;
        let (a, b) = (a - center, b - center);
        let first = a.y.atan2(a.x);
        let mut sweep = b.y.atan2(b.x) - first;
        if sweep < 0.0 && clockwise {
            sweep += std::f32::consts::TAU;
        } else if sweep > 0.0 && !clockwise {
            sweep -= std::f32::consts::TAU;
        }
        if sweep.abs() < std::f32::consts::PI / 1_000_000.0 {
            self.line_to(to);
            return;
        }
        let parts = (sweep / (std::f32::consts::TAU / 3.0)).abs().ceil().max(1.0);
        let width = sweep / parts;
        let t = (width * 0.5).tan();
        let w = (0.5 + width.cos() * 0.5).sqrt();
        if !t.is_finite() || !w.is_finite() {
            return;
        }
        for i in 1..=parts as usize {
            let (sin, cos) = (first + width * i as f32).sin_cos();
            let end = center + pt(cos, sin);
            let end_point = if i == parts as usize { to } else { from_unit.map_point(end) };
            self.conic_to(from_unit.map_point(end + pt(t * sin, -t * cos)), end_point, w);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::Verb;

    fn points(s: &str) -> Vec<Point> {
        PathData::parse(s).unwrap().to_path().points().to_vec()
    }

    #[test]
    fn numbers_without_separators() {
        assert_eq!(points("M1.5.5-3-4"), [pt(1.5, 0.5), pt(-3.0, -4.0)]);
        assert_eq!(points("m1e1,2E-1 l1 1"), [pt(10.0, 0.2), pt(11.0, 1.2)]);
    }

    #[test]
    fn commands_after_close_start_at_the_contour_start() {
        let p = PathData::parse("M5,5 h10 v10 z l3 3").unwrap().to_path();
        assert_eq!(*p.points().last().unwrap(), pt(8.0, 8.0));
    }

    #[test]
    fn mirrored_control_points() {
        assert_eq!(
            points("M0 0 C 0 10 10 10 10 0 S 20 -10 20 0")[4..],
            [pt(10.0, -10.0), pt(20.0, -10.0), pt(20.0, 0.0)]
        );
        assert_eq!(points("M0 0 Q5 5 10 0 T20 0")[3], pt(15.0, -5.0));
    }

    #[test]
    fn arcs_end_where_they_should() {
        let p = PathData::parse("M0,10 A10,10 0 0 1 20 10").unwrap().to_path();
        assert_eq!(p.last_point(), Some(pt(20.0, 10.0)));
        assert_eq!(p.verbs()[1], Verb::Conic);
        let b = p.tight_bounds();
        assert!(b.top.abs() < 1e-3 && (b.bottom - 10.0).abs() < 1e-3, "{b:?}");
        let p = PathData::parse("M0,10 a10,10 0 1 0 20 0").unwrap().to_path();
        assert!((p.tight_bounds().bottom - 20.0).abs() < 1e-3);
    }

    #[test]
    fn errors_name_the_place() {
        let e = PathData::parse("M1").unwrap_err().to_string();
        assert!(e.contains("multiple of 2 floats. However, 1 float(s)"), "{e}");
        assert!(PathData::parse("  ").is_err());
        assert!(PathData::parse("M1,2 x3").unwrap_err().to_string().contains("not a valid verb"));
        assert!(PathData::parse("M1,2z").unwrap().can_morph(&PathData::parse("M3,2z").unwrap()));
    }
}
