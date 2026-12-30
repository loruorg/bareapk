//! Text with the fonts and the ICU data of a platform. Without `BAREAPK_IMAGE` these tests are skipped.

use std::path::PathBuf;
use std::sync::Arc;

use bareapk_gfx::text::*;

struct Platform {
    fonts: SystemFonts,
    rules: BreakRules,
}

fn platform() -> Option<&'static Platform> {
    static P: std::sync::OnceLock<Option<Platform>> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
            eprintln!("skipped: BAREAPK_IMAGE is not set");
            return None;
        };
        let fonts = SystemFonts::open(&image, None).expect("the platform has fonts");
        Some(Platform { fonts, rules: BreakRules::open(&image) })
    })
    .as_ref()
}

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

impl Platform {
    fn style(&self, size: f32) -> TextStyle {
        TextStyle::new(self.fonts.default_typeface(), size)
    }

    fn lay(&self, s: &str, style: &TextStyle) -> Layout {
        let t = utf16(s);
        Layout::new(&t, 0..t.len(), Bidi::DefaultLtr, style, StartEdit::None, EndEdit::None)
    }

    /// The parts of a paragraph that fall on each line.
    fn lines(&self, s: &str, locale: &str, options: &LineOptions) -> Vec<String> {
        let t = utf16(s);
        let mut style = self.style(20.0);
        style.locales = LocaleList::new(locale);
        let kind = RunKind::Text { style: Arc::new(style), rtl: false, breaks: LineBreakStyle::None };
        let hyphens = options.hyphenation != Hyphenation::None;
        let m = MeasuredText::new(&t, vec![Run { range: 0..t.len(), kind }], &self.rules, hyphens, false);
        let mut start = 0;
        break_lines(&t, &m, &self.rules, options)
            .iter()
            .map(|l| {
                let part = String::from_utf16_lossy(&t[start..l.end]);
                start = l.end;
                match l.edits.1 {
                    EndEdit::None => part,
                    _ => part + "~",
                }
            })
            .collect()
    }

    fn places(&self, s: &str, locale: &str) -> Vec<String> {
        let t = utf16(s);
        let mut w = WordBreaker::new(&self.rules, &t);
        let mut at = w.follow(&Locale::parse(locale), LineBreakStyle::None, 0);
        let mut start = 0;
        let mut out = Vec::new();
        while start < t.len() {
            out.push(String::from_utf16_lossy(&t[start..at]));
            start = at;
            at = w.advance();
        }
        out
    }
}

#[test]
fn letters_have_whole_widths_unless_asked_otherwise() {
    let Some(p) = platform() else { return };
    let mut s = p.style(17.3);
    let a = p.lay("Hello, wörld", &s);
    assert!(a.advances.iter().all(|w| w.fract() == 0.0), "{:?}", a.advances);
    assert_eq!(a.glyphs.len(), 12);
    s.linear = true;
    let b = p.lay("Hello, wörld", &s);
    assert!(b.advances.iter().any(|w| w.fract() != 0.0));
    assert!((a.advance - b.advance).abs() < 8.0);
    let face = &a.fonts[0].face;
    let l = face.glyph('l' as u32);
    let exact = face.advance(l) * 17.3 / face.units_per_em() as f32;
    assert!((b.advances[2] - exact).abs() < 0.01);
}

#[test]
fn weights_come_from_the_axes() {
    let Some(p) = platform() else { return };
    let bold = p.fonts.default_typeface().relative(true, false);
    let f = bold.primary().unwrap();
    assert_eq!((bold.style.weight, f.fake_bold), (700, false));
    assert_eq!(f.face.variations().iter().find(|v| &v.tag == b"wght").map(|v| v.value), Some(700.0));
    let thin = p.fonts.typeface("sans-serif-thin").unwrap();
    assert_eq!(thin.style.weight, 100);
    let mut s = p.style(40.0);
    s.linear = true;
    let normal = p.lay("Weight", &s).advance;
    s.style = bold.style;
    assert!(p.lay("Weight", &s).advance > normal);
}

#[test]
fn a_varied_typeface_shares_fonts_without_the_axis() {
    let Some(p) = platform() else { return };
    let base = p.fonts.default_typeface().fonts.clone();
    assert!(base.with_variations(&[Variation { tag: *b"none", value: 1.0 }]).is_none());
    let varied = base.with_variations(&[Variation { tag: *b"wght", value: 650.0 }]).unwrap();
    let (mut shared, mut changed) = (0, 0);
    for (old, new) in base.families().iter().zip(varied.families()) {
        let has = |axes: &[Axis]| axes.iter().any(|a| &a.tag == b"wght");
        if Arc::ptr_eq(old, new) {
            assert!(!old.fonts().iter().any(|f| has(f.axes())));
            shared += 1;
            continue;
        }
        changed += 1;
        for font in new.fonts() {
            let face = font.face().unwrap();
            let weight = face.variations().iter().find(|v| &v.tag == b"wght").map(|v| v.value);
            assert_eq!(weight, has(font.axes()).then_some(650.0), "{face:?}");
        }
    }
    assert!(shared > 0 && changed > 0, "{shared} shared, {changed} changed");
}

#[test]
fn each_script_finds_a_font() {
    let Some(p) = platform() else { return };
    let s = p.style(20.0);
    for (text, count) in [
        ("Привет", 6),
        ("你好", 2),
        ("こんにちは", 5),
        ("안녕", 2),
        ("สวัสดี", 6),
        ("नमस्ते", 5),
        ("שלום", 4),
        ("😀", 1),
        ("👩\u{200d}💻", 1),
        ("🇩🇪", 1),
        ("👍🏽", 1),
    ] {
        let l = p.lay(text, &s);
        assert!(l.glyphs.iter().all(|g| g.id != 0), "{text}: {:?}", l.glyphs);
        assert_eq!(l.glyphs.len(), count, "{text}: {:?}", l.glyphs);
    }
    // Arabic letters join, and the text runs from right to left.
    let l = p.lay("سلام", &s);
    let alone = p.lay("س", &s);
    assert!(l.glyphs.iter().all(|g| g.id != alone.glyphs[0].id));
    let ja = TextStyle { locales: LocaleList::new("ja-JP"), ..p.style(20.0) };
    let zh = TextStyle { locales: LocaleList::new("zh-CN"), ..p.style(20.0) };
    let index = |s: &TextStyle| p.lay("直", s).fonts[0].face.index();
    assert_ne!(index(&ja), index(&zh));
}

#[test]
fn kerning_and_features() {
    let Some(p) = platform() else { return };
    let s = p.style(100.0);
    let pair = p.lay("AV", &s).advance;
    let apart = p.lay("A", &s).advance + p.lay("V", &s).advance;
    assert!(pair < apart);
    let off = TextStyle { features: "'kern' 0".into(), ..p.style(100.0) };
    assert_eq!(p.lay("AV", &off).advance, apart);
    let spaced = TextStyle { letter_spacing: 0.1, ..p.style(100.0) };
    assert!((p.lay("AB", &spaced).advance - p.lay("AB", &s).advance - 20.0).abs() < 0.01);
}

#[test]
fn places_for_breaks_follow_the_platform() {
    let Some(p) = platform() else { return };
    let show = |s, l| p.places(s, l).join("|");
    assert_eq!(show("Hello (big) world, 3.5 km/h.", "en-US"), "Hello |(big) |world, |3.5 |km/|h.");
    assert_eq!(show("これは「本」です。", "ja-JP"), "こ|れ|は|「本」|で|す。");
    assert_eq!(show("한국어 문장", "ko-KR"), "한|국|어 |문|장");
    assert_eq!(show("ฉันรักภาษาไทย", "th-TH"), "ฉัน|รัก|ภาษา|ไทย");
    assert_eq!(show("ខ្ញុំស្រឡាញ់ភាសាខ្មែរ", "km-KH"), "ខ្ញុំ|ស្រឡាញ់|ភាសាខ្មែរ");
    assert_eq!(show("ພາສາລາວ", "lo-LA"), "ພາສາ|ລາວ");
    assert_eq!(show("👩\u{200d}👩\u{200d}👧 a", "en-US"), "👩\u{200d}👩\u{200d}👧 |a");
}

const TEXT: &str = "The quick brown fox jumps over the lazy dog and runs away from the extraordinary \
    representative of the international organization.";

#[test]
fn lines_fit_with_each_strategy() {
    let Some(p) = platform() else { return };
    for strategy in [Strategy::Simple, Strategy::HighQuality, Strategy::Balanced] {
        for hyphenation in [Hyphenation::None, Hyphenation::Normal, Hyphenation::Full] {
            let o = LineOptions { strategy, hyphenation, ..LineOptions::with_width(200.0) };
            let lines = p.lines(TEXT, "en-US", &o);
            assert_eq!(lines.join("").replace('~', ""), TEXT);
            assert!(lines.len() >= 5 && lines.len() < 12, "{strategy:?} {hyphenation:?}: {lines:#?}");
        }
    }
    let narrow = LineOptions { hyphenation: Hyphenation::Full, ..LineOptions::with_width(80.0) };
    let lines = p.lines("extraordinary representation", "en-US", &narrow);
    assert!(lines.iter().any(|l| l.ends_with('~')), "{lines:?}");
    // Words that are longer than a line are divided between letters.
    let lines = p.lines("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "en-US", &LineOptions::with_width(100.0));
    assert!(lines.len() >= 3, "{lines:?}");
}

#[test]
fn line_metrics_are_those_of_roboto() {
    let Some(p) = platform() else { return };
    let f = p.fonts.default_typeface().primary().unwrap();
    let m = f.scaled(100.0, 1.0, 0.0, false, false).metrics();
    assert!((m.ascent + 92.77).abs() < 0.01 && (m.descent - 24.41).abs() < 0.01, "{m:?}");
    assert!((m.top + 105.6).abs() < 0.2 && (m.bottom - 27.1).abs() < 0.2, "{m:?}");
}

#[test]
fn bounds_are_whole_pixels() {
    let Some(p) = platform() else { return };
    let s = p.style(50.0);
    let t = utf16("Hg");
    let b = text_bounds(&t, 0..2, Bidi::Ltr, &s, Default::default());
    assert!(b.is_integral() && b.top < -30.0 && b.bottom > 5.0 && b.left >= 0.0, "{b:?}");
}
