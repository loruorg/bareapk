//! Values of CSS properties: lengths, colours and the kinds of boxes.

use super::css::{Tok, trim};

/// A length that can depend on the box around.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Length {
    #[default]
    Auto,
    Px(f32),
    Percent(f32),
    /// Percent and pixels together, from `calc`.
    Mix(f32, f32),
}

impl Length {
    pub const ZERO: Length = Length::Px(0.0);

    /// Pixels, when the size that percentages count from is known.
    pub fn against(self, whole: f32) -> Option<f32> {
        match self {
            Length::Auto => None,
            Length::Px(px) => Some(px),
            Length::Percent(p) => Some(whole * p / 100.0),
            Length::Mix(p, px) => Some(whole * p / 100.0 + px),
        }
    }
}

/// What lengths of CSS count from.
#[derive(Clone, Copy, Debug)]
pub struct Units {
    /// Size of the letters of the element, of the root, and of the window.
    pub em: f32,
    pub rem: f32,
    pub width: f32,
    pub height: f32,
}

/// Pixels for a number with a unit. None for units that are no length.
fn unit(value: f32, unit: &str, u: &Units) -> Option<f32> {
    Some(match unit {
        "px" => value,
        "em" => value * u.em,
        "rem" => value * u.rem,
        // Half an em is near enough for all fonts of the platform.
        "ex" | "ch" => value * u.em * if unit == "ex" { 0.528 } else { 0.5615 },
        "pt" => value * 96.0 / 72.0,
        "pc" => value * 16.0,
        "in" => value * 96.0,
        "cm" => value * 96.0 / 2.54,
        "mm" => value * 96.0 / 25.4,
        "q" => value * 96.0 / 101.6,
        "vw" | "svw" | "lvw" | "dvw" | "vi" => value * u.width / 100.0,
        "vh" | "svh" | "lvh" | "dvh" | "vb" => value * u.height / 100.0,
        "vmin" => value * u.width.min(u.height) / 100.0,
        "vmax" => value * u.width.max(u.height) / 100.0,
        _ => return None,
    })
}

/// A length, a percentage or a `calc` of both.
pub fn length(tok: &Tok, u: &Units) -> Option<Length> {
    match tok {
        Tok::Num(n) if *n == 0.0 => Some(Length::ZERO),
        Tok::Percent(p) => Some(Length::Percent(*p)),
        Tok::Dim(n, name) => unit(*n, name, u).map(Length::Px),
        Tok::Ident(name) if name.eq_ignore_ascii_case("auto") => Some(Length::Auto),
        Tok::Func(name, inner) => {
            let value = function(name, inner, u)?;
            (!value.is_number).then_some(match (value.percent, value.px) {
                (0.0, px) => Length::Px(px),
                (p, 0.0) => Length::Percent(p),
                (p, px) => Length::Mix(p, px),
            })
        }
        _ => None,
    }
}

/// The value of a part of a `calc`.
#[derive(Clone, Copy)]
struct Sum {
    percent: f32,
    px: f32,
    /// It is a plain number, kept in `px`.
    is_number: bool,
}

fn function(name: &str, inner: &[Tok], u: &Units) -> Option<Sum> {
    match name {
        "calc" | "-webkit-calc" => sum(inner, u),
        "min" | "max" | "clamp" => {
            let all: Vec<Sum> = super::css::commas(inner).map(|p| sum(p, u)).collect::<Option<_>>()?;
            // Which one is less can depend on the box around, so only pixels are compared here.
            if all.is_empty() || all.iter().any(|s| s.percent != 0.0) {
                return None;
            }
            let values = all.iter().map(|s| s.px);
            let px = match name {
                "min" => values.fold(f32::MAX, f32::min),
                "max" => values.fold(f32::MIN, f32::max),
                _ if all.len() == 3 => all[0].px.max(all[1].px.min(all[2].px)),
                _ => return None,
            };
            Some(Sum { px, ..all[0] })
        }
        _ => None,
    }
}

fn sum(tokens: &[Tok], u: &Units) -> Option<Sum> {
    let mut total: Option<Sum> = None;
    let mut sign = 1.0;
    let mut start = 0;
    let tokens = trim(tokens);
    let mut add = |part: &[Tok], sign: f32| {
        let p = product(trim(part), u)?;
        let t = total.unwrap_or(Sum { percent: 0.0, px: 0.0, is_number: p.is_number });
        if t.is_number != p.is_number {
            return None;
        }
        total = Some(Sum { percent: t.percent + sign * p.percent, px: t.px + sign * p.px, ..t });
        Some(())
    };
    for (i, t) in tokens.iter().enumerate() {
        // A sign of a sum has spaces around it.
        if let Tok::Delim(c @ ('+' | '-')) = t
            && i > start
            && tokens[i - 1] == Tok::Space
        {
            add(&tokens[start..i], sign)?;
            sign = if *c == '-' { -1.0 } else { 1.0 };
            start = i + 1;
        }
    }
    add(&tokens[start..], sign)?;
    total
}

fn product(tokens: &[Tok], u: &Units) -> Option<Sum> {
    let mut out: Option<Sum> = None;
    let mut divides = false;
    for t in tokens {
        let value = match t {
            Tok::Space => continue,
            Tok::Delim('*') => {
                divides = false;
                continue;
            }
            Tok::Delim('/') => {
                divides = true;
                continue;
            }
            Tok::Num(n) => Sum { percent: 0.0, px: *n, is_number: true },
            Tok::Percent(p) => Sum { percent: *p, px: 0.0, is_number: false },
            Tok::Dim(n, name) => Sum { percent: 0.0, px: unit(*n, name, u)?, is_number: false },
            Tok::Round(inner) => sum(inner, u)?,
            Tok::Func(name, inner) => function(name, inner, u)?,
            _ => return None,
        };
        out = Some(match out {
            None => value,
            Some(a) if value.is_number => {
                let by = if divides { 1.0 / value.px } else { value.px };
                Sum { percent: a.percent * by, px: a.px * by, ..a }
            }
            Some(a) if a.is_number && !divides => {
                Sum { percent: value.percent * a.px, px: value.px * a.px, is_number: false }
            }
            Some(_) => return None,
        });
    }
    out.filter(|s| s.px.is_finite() && s.percent.is_finite())
}

/// A colour as `0xAARRGGBB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colour {
    Is(u32),
    /// `currentcolor`.
    OfText,
}

pub fn colour(tok: &Tok) -> Option<Colour> {
    match tok {
        Tok::Hash(digits) => hex(digits).map(Colour::Is),
        Tok::Ident(name) => {
            let name = name.to_ascii_lowercase();
            if name == "currentcolor" {
                return Some(Colour::OfText);
            }
            named(&name).map(Colour::Is)
        }
        Tok::Func(name, inner) => colour_function(name, inner).map(Colour::Is),
        _ => None,
    }
}

/// The colour of an old attribute such as `bgcolor`, where the `#` can be missing.
pub fn old_colour(text: &str) -> Option<u32> {
    let text = text.trim();
    let name = text.to_ascii_lowercase();
    named(&name).or_else(|| hex(text.trim_start_matches('#')))
}

fn hex(digits: &str) -> Option<u32> {
    let value = u32::from_str_radix(digits, 16).ok()?;
    let twice = |shift: u32| (value >> shift & 0xf) * 17;
    Some(match digits.len() {
        3 => 0xff00_0000 | twice(8) << 16 | twice(4) << 8 | twice(0),
        4 => twice(0) << 24 | twice(12) << 16 | twice(8) << 8 | twice(4),
        6 => 0xff00_0000 | value,
        8 => value.rotate_right(8),
        _ => return None,
    })
}

fn colour_function(name: &str, inner: &[Tok]) -> Option<u32> {
    let is_mark = |t: &Tok| matches!(t, Tok::Comma | Tok::Space | Tok::Delim('/'));
    let parts: Vec<&Tok> = inner.iter().filter(|t| !is_mark(t)).collect();
    let share = |t: &Tok, whole: f32| match t {
        Tok::Num(n) => Some(*n),
        Tok::Percent(p) => Some(p / 100.0 * whole),
        Tok::Ident(n) if n.eq_ignore_ascii_case("none") => Some(0.0),
        _ => None,
    };
    let [a, b, c, rest @ ..] = &parts[..] else { return None };
    let alpha = rest.first().map_or(Some(1.0), |t| share(t, 1.0))?;
    let (r, g, b) = match name {
        "rgb" | "rgba" => (share(a, 255.0)?, share(b, 255.0)?, share(c, 255.0)?),
        "hsl" | "hsla" => {
            let hue = match a {
                Tok::Num(n) => *n,
                Tok::Dim(n, unit) => match unit.as_str() {
                    "deg" => *n,
                    "turn" => n * 360.0,
                    "rad" => n.to_degrees(),
                    _ => return None,
                },
                _ => return None,
            };
            let part = |t: &Tok| match t {
                Tok::Percent(p) | Tok::Num(p) => Some((p / 100.0).clamp(0.0, 1.0)),
                _ => None,
            };
            let (s, l) = (part(b)?, part(c)?);
            let channel = |n: f32| {
                let k = (n + hue / 30.0).rem_euclid(12.0);
                (l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)) * 255.0
            };
            (channel(0.0), channel(8.0), channel(4.0))
        }
        _ => return None,
    };
    let byte = |v: f32| v.round().clamp(0.0, 255.0) as u32;
    Some(byte(alpha * 255.0) << 24 | byte(r) << 16 | byte(g) << 8 | byte(b))
}

fn named(name: &str) -> Option<u32> {
    const NAMES: &[(&str, u32)] = &[
        ("aliceblue", 0xf0f8ff),
        ("antiquewhite", 0xfaebd7),
        ("aqua", 0x00ffff),
        ("aquamarine", 0x7fffd4),
        ("azure", 0xf0ffff),
        ("beige", 0xf5f5dc),
        ("bisque", 0xffe4c4),
        ("black", 0x000000),
        ("blanchedalmond", 0xffebcd),
        ("blue", 0x0000ff),
        ("blueviolet", 0x8a2be2),
        ("brown", 0xa52a2a),
        ("burlywood", 0xdeb887),
        ("cadetblue", 0x5f9ea0),
        ("chartreuse", 0x7fff00),
        ("chocolate", 0xd2691e),
        ("coral", 0xff7f50),
        ("cornflowerblue", 0x6495ed),
        ("cornsilk", 0xfff8dc),
        ("crimson", 0xdc143c),
        ("cyan", 0x00ffff),
        ("darkblue", 0x00008b),
        ("darkcyan", 0x008b8b),
        ("darkgoldenrod", 0xb8860b),
        ("darkgray", 0xa9a9a9),
        ("darkgreen", 0x006400),
        ("darkgrey", 0xa9a9a9),
        ("darkkhaki", 0xbdb76b),
        ("darkmagenta", 0x8b008b),
        ("darkolivegreen", 0x556b2f),
        ("darkorange", 0xff8c00),
        ("darkorchid", 0x9932cc),
        ("darkred", 0x8b0000),
        ("darksalmon", 0xe9967a),
        ("darkseagreen", 0x8fbc8f),
        ("darkslateblue", 0x483d8b),
        ("darkslategray", 0x2f4f4f),
        ("darkslategrey", 0x2f4f4f),
        ("darkturquoise", 0x00ced1),
        ("darkviolet", 0x9400d3),
        ("deeppink", 0xff1493),
        ("deepskyblue", 0x00bfff),
        ("dimgray", 0x696969),
        ("dimgrey", 0x696969),
        ("dodgerblue", 0x1e90ff),
        ("firebrick", 0xb22222),
        ("floralwhite", 0xfffaf0),
        ("forestgreen", 0x228b22),
        ("fuchsia", 0xff00ff),
        ("gainsboro", 0xdcdcdc),
        ("ghostwhite", 0xf8f8ff),
        ("gold", 0xffd700),
        ("goldenrod", 0xdaa520),
        ("gray", 0x808080),
        ("green", 0x008000),
        ("greenyellow", 0xadff2f),
        ("grey", 0x808080),
        ("honeydew", 0xf0fff0),
        ("hotpink", 0xff69b4),
        ("indianred", 0xcd5c5c),
        ("indigo", 0x4b0082),
        ("ivory", 0xfffff0),
        ("khaki", 0xf0e68c),
        ("lavender", 0xe6e6fa),
        ("lavenderblush", 0xfff0f5),
        ("lawngreen", 0x7cfc00),
        ("lemonchiffon", 0xfffacd),
        ("lightblue", 0xadd8e6),
        ("lightcoral", 0xf08080),
        ("lightcyan", 0xe0ffff),
        ("lightgoldenrodyellow", 0xfafad2),
        ("lightgray", 0xd3d3d3),
        ("lightgreen", 0x90ee90),
        ("lightgrey", 0xd3d3d3),
        ("lightpink", 0xffb6c1),
        ("lightsalmon", 0xffa07a),
        ("lightseagreen", 0x20b2aa),
        ("lightskyblue", 0x87cefa),
        ("lightslategray", 0x778899),
        ("lightslategrey", 0x778899),
        ("lightsteelblue", 0xb0c4de),
        ("lightyellow", 0xffffe0),
        ("lime", 0x00ff00),
        ("limegreen", 0x32cd32),
        ("linen", 0xfaf0e6),
        ("magenta", 0xff00ff),
        ("maroon", 0x800000),
        ("mediumaquamarine", 0x66cdaa),
        ("mediumblue", 0x0000cd),
        ("mediumorchid", 0xba55d3),
        ("mediumpurple", 0x9370db),
        ("mediumseagreen", 0x3cb371),
        ("mediumslateblue", 0x7b68ee),
        ("mediumspringgreen", 0x00fa9a),
        ("mediumturquoise", 0x48d1cc),
        ("mediumvioletred", 0xc71585),
        ("midnightblue", 0x191970),
        ("mintcream", 0xf5fffa),
        ("mistyrose", 0xffe4e1),
        ("moccasin", 0xffe4b5),
        ("navajowhite", 0xffdead),
        ("navy", 0x000080),
        ("oldlace", 0xfdf5e6),
        ("olive", 0x808000),
        ("olivedrab", 0x6b8e23),
        ("orange", 0xffa500),
        ("orangered", 0xff4500),
        ("orchid", 0xda70d6),
        ("palegoldenrod", 0xeee8aa),
        ("palegreen", 0x98fb98),
        ("paleturquoise", 0xafeeee),
        ("palevioletred", 0xdb7093),
        ("papayawhip", 0xffefd5),
        ("peachpuff", 0xffdab9),
        ("peru", 0xcd853f),
        ("pink", 0xffc0cb),
        ("plum", 0xdda0dd),
        ("powderblue", 0xb0e0e6),
        ("purple", 0x800080),
        ("rebeccapurple", 0x663399),
        ("red", 0xff0000),
        ("rosybrown", 0xbc8f8f),
        ("royalblue", 0x4169e1),
        ("saddlebrown", 0x8b4513),
        ("salmon", 0xfa8072),
        ("sandybrown", 0xf4a460),
        ("seagreen", 0x2e8b57),
        ("seashell", 0xfff5ee),
        ("sienna", 0xa0522d),
        ("silver", 0xc0c0c0),
        ("skyblue", 0x87ceeb),
        ("slateblue", 0x6a5acd),
        ("slategray", 0x708090),
        ("slategrey", 0x708090),
        ("snow", 0xfffafa),
        ("springgreen", 0x00ff7f),
        ("steelblue", 0x4682b4),
        ("tan", 0xd2b48c),
        ("teal", 0x008080),
        ("thistle", 0xd8bfd8),
        ("tomato", 0xff6347),
        ("turquoise", 0x40e0d0),
        ("violet", 0xee82ee),
        ("wheat", 0xf5deb3),
        ("white", 0xffffff),
        ("whitesmoke", 0xf5f5f5),
        ("yellow", 0xffff00),
        ("yellowgreen", 0x9acd32),
    ];
    // Colours of the system, in the light theme.
    let system = match name {
        "transparent" => return Some(0),
        "canvas" | "field" => 0xffffff,
        "canvastext" | "fieldtext" | "buttontext" => 0x000000,
        "linktext" => 0x0000ee,
        "buttonface" => 0xefefef,
        "graytext" => 0x808080,
        _ => {
            let at = NAMES.binary_search_by_key(&name, |(n, _)| n).ok()?;
            return Some(0xff00_0000 | NAMES[at].1);
        }
    };
    Some(0xff00_0000 | system)
}

#[cfg(test)]
mod tests {
    use super::super::css::tokens;
    use super::*;

    const U: Units = Units { em: 20.0, rem: 16.0, width: 400.0, height: 800.0 };

    #[test]
    fn lengths() {
        let read = |text: &str| length(&tokens(text)[0], &U);
        assert_eq!(read("1.5em"), Some(Length::Px(30.0)));
        assert_eq!(read("12pt"), Some(Length::Px(16.0)));
        assert_eq!(read("calc(100% - 2 * 8px)"), Some(Length::Mix(100.0, -16.0)));
        assert_eq!(read("calc((1rem + 4px) / 2)"), Some(Length::Px(10.0)));
        assert_eq!(read("min(50vw, 300px)"), Some(Length::Px(200.0)));
        assert_eq!(read("clamp(1px, 5px, 3px)"), Some(Length::Px(3.0)));
        for wrong in ["5", "calc(1px + 1)", "calc(1px / 0)", "5s", "red"] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn colours() {
        let read = |text: &str| colour(&tokens(text)[0]);
        for (text, wanted) in [
            ("#f00", 0xffff_0000),
            ("#1234", 0x4411_2233),
            ("#11223344", 0x4411_2233),
            ("Tan", 0xffd2_b48c),
            ("yellowgreen", 0xff9a_cd32),
            ("aliceblue", 0xfff0_f8ff),
            ("rgb(1, 2, 3)", 0xff01_0203),
            ("rgba(255 0 0 / 50%)", 0x80ff_0000),
            ("hsl(120, 100%, 25%)", 0xff00_8000),
            ("transparent", 0),
        ] {
            assert_eq!(read(text), Some(Colour::Is(wanted)), "{text}");
        }
        assert_eq!(read("currentColor"), Some(Colour::OfText));
        assert_eq!(read("#12"), None);
        assert_eq!(old_colour("00ff00"), Some(0xff00_ff00));
    }
}
