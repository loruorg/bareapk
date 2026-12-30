//! The fonts of the platform for the families that a page names.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use bareapk_gfx::text::{BreakRules, LocaleList, Metrics, SystemFonts, TextStyle, Typeface, Variant};

use super::style::Style;

/// The fonts and the rules for line ends of a platform. Many pages share them.
pub struct Platform {
    pub fonts: Arc<SystemFonts>,
    pub rules: Arc<BreakRules>,
}

/// A font at a size, with its measures in pixels of the screen.
pub struct Font {
    pub style: Arc<TextStyle>,
    pub metrics: Metrics,
    /// Whole pixels above and below the base line, as browsers round them.
    pub ascent: f32,
    pub descent: f32,
    pub gap: f32,
}

type Key = (Vec<String>, u16, bool, u32, u32, u32, bool);

/// The fonts that a page has used, at the density of its screen.
pub struct Fonts {
    pub platform: Arc<Platform>,
    pub density: f32,
    /// What all sizes of letters are multiplied with.
    pub text_zoom: f32,
    locales: Arc<LocaleList>,
    known: RefCell<HashMap<Key, Arc<Font>>>,
}

/// Names that pages use for the usual kinds of letters.
fn platform_name(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "system-ui" | "ui-sans-serif" | "-apple-system" | "blinkmacsystemfont" | "roboto" => {
            "sans-serif".into()
        }
        "ui-serif" => "serif".into(),
        "ui-monospace" | "droid sans mono" => "monospace".into(),
        "fantasy" => "serif".into(),
        name => name.into(),
    }
}

impl Fonts {
    pub fn new(platform: Arc<Platform>, density: f32, text_zoom: f32, languages: &str) -> Fonts {
        Fonts { platform, density, text_zoom, locales: LocaleList::new(languages), known: RefCell::default() }
    }

    fn typeface(&self, families: &[String]) -> &Typeface {
        let fonts = &self.platform.fonts;
        let found = families.iter().find_map(|name| fonts.typeface(&platform_name(name)));
        found.unwrap_or_else(|| fonts.default_typeface())
    }

    /// The font for a style. `scale` makes it smaller, for example for small capitals.
    pub fn of(&self, style: &Style) -> Arc<Font> {
        let i = &style.inherited;
        let bits = |v: f32| v.to_bits();
        let key: Key = (
            i.families.to_vec(),
            i.weight,
            i.is_italic,
            bits(i.font_size),
            bits(i.letter_spacing),
            bits(i.word_spacing),
            i.is_small_caps,
        );
        if let Some(known) = self.known.borrow().get(&key) {
            return known.clone();
        }
        let typeface = self.typeface(&i.families).absolute(i.weight, i.is_italic);
        let size = i.font_size * self.density * self.text_zoom;
        let text = TextStyle {
            // The unit of the platform is the size of the letters.
            letter_spacing: if size > 0.0 { i.letter_spacing * self.density / size } else { 0.0 },
            word_spacing: i.word_spacing * self.density,
            locales: self.locales.clone(),
            // Pages have room for tall letters, which other texts of the platform do not have.
            variant: Variant::Elegant,
            features: if i.is_small_caps { "'smcp'".into() } else { "".into() },
            subpixel: true,
            linear: true,
            hinting: false,
            ..TextStyle::new(&typeface, size)
        };
        let metrics = typeface.primary().map(|f| text.scaled(&f).metrics()).unwrap_or_default();
        let font = Arc::new(Font {
            style: Arc::new(text),
            ascent: (-metrics.ascent).round(),
            descent: metrics.descent.round(),
            gap: metrics.leading.max(0.0).round(),
            metrics,
        });
        self.known.borrow_mut().insert(key, font.clone());
        font
    }
}
