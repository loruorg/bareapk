//! Drawables as the resources have them.

use std::sync::Arc;

use bareapk_apk::{
    manifest::{Attributes, Element},
    res::{
        AssetManager, Selected,
        config::density,
        kind,
        value::{Value, complex},
        xml::Document,
    },
};
use bareapk_gfx::{color::ColorFilter, geom::Point, picture, raster::BlendMode};

use super::{Drawable, Gravity, Layer, Length, attr, color, shape, vector};

/// Drawables in drawables. Real ones have a few, and a file that names itself ends here.
const DEPTH: usize = 12;
/// Pictures of icons are far smaller. One with more pixels takes too much memory.
const MOST_PIXELS: u64 = 4096 * 4096;
/// `@android:id/mask` of a ripple.
const MASK: u32 = 0x0102_002e;

pub struct Resources<'a> {
    assets: &'a mut AssetManager,
    density: u16,
    depth: usize,
}

/// What a resource is.
pub enum Found {
    Value(Value),
    File { path: String, selected: Selected },
}

impl<'a> Resources<'a> {
    pub fn new(assets: &'a mut AssetManager, density: u16) -> Self {
        let mut config = *assets.config();
        config.density = density;
        assets.set_config(config);
        Self { assets, density, depth: 0 }
    }

    pub fn find(&mut self, id: u32) -> Found {
        let mut selected = Selected { value: Value::reference(id), ..Selected::default() };
        // A resource of the platform is not here. Its reference stays.
        let _ = self.assets.resolve(&mut selected);
        match self.assets.text(&selected) {
            Some(path) => Found::File { path, selected },
            None => Found::Value(selected.value),
        }
    }

    /// The elements of a compiled XML file.
    pub fn xml(&mut self, path: &str, selected: &Selected) -> Option<Element> {
        let cookie = selected.cookie?;
        let file = self.assets.open_in(cookie, path).ok()?;
        let document = Arc::new(Document::with_refs(file.data, self.assets.refs(cookie)).ok()?);
        Element::from_document(&document, self.assets, cookie).ok()
    }

    pub fn load(&mut self, id: u32) -> Option<Drawable> {
        match self.find(id) {
            Found::Value(value) => color::plain(value).map(Drawable::Color),
            Found::File { path, selected } if path.ends_with(".xml") => {
                self.depth += 1;
                let element = (self.depth <= DEPTH).then(|| self.xml(&path, &selected)).flatten()?;
                let drawable = self.element(&element);
                self.depth -= 1;
                drawable
            }
            Found::File { path, selected } => self.bitmap(&path, &selected),
        }
    }

    fn bitmap(&mut self, path: &str, selected: &Selected) -> Option<Drawable> {
        // Its edges say which parts stretch, and an icon has no such parts.
        if path.ends_with(".9.png") {
            return None;
        }
        let file = self.assets.open_in(selected.cookie?, path).ok()?;
        let info = picture::inspect(&file.data).ok()?;
        if u64::from(info.width) * u64::from(info.height) > MOST_PIXELS {
            return None;
        }
        let bitmap = picture::decode(&file.data)?;
        let scale = match selected.config.density {
            density::NONE => 1.0,
            density::DEFAULT => f32::from(self.density) / f32::from(density::MEDIUM),
            own => f32::from(self.density) / f32::from(own),
        };
        let size = (bitmap.width() as f32 * scale, bitmap.height() as f32 * scale);
        Some(Drawable::Bitmap { bitmap, size, gravity: Gravity::FILL, tint: None, alpha: 1.0 })
    }

    pub fn element(&mut self, element: &Element) -> Option<Drawable> {
        let attributes = &element.attributes;
        match element.name.as_str() {
            "adaptive-icon" => self.adaptive(element),
            "vector" => vector::load(self, element),
            "animated-vector" => self.inner(element),
            "bitmap" => {
                let tiled = [attr::TILE_MODE, attr::TILE_MODE_X, attr::TILE_MODE_Y]
                    .iter()
                    .any(|id| attributes.int(*id).is_some_and(|mode| mode >= 0));
                let drawable = self.load(attributes.resource(attr::SRC)).filter(|_| !tiled)?;
                let Drawable::Bitmap { bitmap, size, .. } = drawable else { return None };
                let gravity =
                    attributes.int(attr::GRAVITY).map_or(Gravity::FILL, |bits| Gravity(bits as u32));
                let alpha = attributes.float(attr::ALPHA).unwrap_or(1.0);
                Some(Drawable::Bitmap { bitmap, size, gravity, tint: self.tint(attributes)?, alpha })
            }
            "color" => Some(Drawable::Color(self.color(attributes, attr::COLOR)?)),
            "shape" => shape::load(self, element).map(Drawable::Shape),
            "inset" => {
                let all = self.length(attributes, attr::INSET)?;
                let mut insets = [Length::default(); 4];
                let sides = [attr::INSET_LEFT, attr::INSET_TOP, attr::INSET_RIGHT, attr::INSET_BOTTOM];
                for (inset, side) in insets.iter_mut().zip(sides) {
                    *inset = self.length(attributes, side)?.or(all).unwrap_or_default();
                }
                Some(Drawable::Inset { insets, inner: Box::new(self.inner(element)?) })
            }
            "rotate" => {
                let middle = Length { pixels: 0.0, part: 0.5 };
                let x = self.length(attributes, attr::PIVOT_X)?.unwrap_or(middle);
                let y = self.length(attributes, attr::PIVOT_Y)?.unwrap_or(middle);
                let degrees = attributes.float(attr::FROM_DEGREES).unwrap_or(0.0);
                Some(Drawable::Rotate { degrees, pivot: (x, y), inner: Box::new(self.inner(element)?) })
            }
            "layer-list" => {
                let layers = element.children("item").map(|item| self.layer(item));
                Some(Drawable::Layers(layers.collect::<Option<_>>()?))
            }
            "ripple" => {
                let shown =
                    element.children("item").filter(|item| item.attributes.resource(attr::ID) != MASK);
                Some(Drawable::Layers(shown.map(|item| self.layer(item)).collect::<Option<_>>()?))
            }
            "selector" => {
                let item = element.children("item").find(|item| color::is_at_rest(&item.attributes))?;
                self.inner(item)
            }
            "level-list" => {
                let level = |item: &&Element, id| item.attributes.int(id).unwrap_or(0);
                let item = element
                    .children("item")
                    .find(|item| level(item, attr::MIN_LEVEL) <= 0 && level(item, attr::MAX_LEVEL) >= 0)?;
                self.inner(item)
            }
            "animation-list" | "transition" => self.inner(element.child("item")?),
            _ => None,
        }
    }

    /// The drawable that an element names, or that it has as its child.
    fn inner(&mut self, element: &Element) -> Option<Drawable> {
        match element.attributes.get(attr::DRAWABLE) {
            Some(named) if named.resource != 0 => self.load(named.resource),
            Some(own) => color::plain(own.value).map(Drawable::Color),
            None => {
                let child = element.children.first()?;
                self.depth += 1;
                let drawable = (self.depth <= DEPTH).then(|| self.element(child)).flatten();
                self.depth -= 1;
                drawable
            }
        }
    }

    fn adaptive(&mut self, element: &Element) -> Option<Drawable> {
        let mut layer = |name: &str| match element.child(name) {
            Some(layer) => self.inner(layer).map(|layer| Some(Box::new(layer))),
            None => Some(None),
        };
        let (background, foreground) = (layer("background")?, layer("foreground")?);
        (background.is_some() || foreground.is_some())
            .then_some(Drawable::Adaptive { background, foreground })
    }

    fn layer(&mut self, item: &Element) -> Option<Layer> {
        let attributes = &item.attributes;
        let length = |id| Some(self.length(attributes, id)?.map(|length| length.pixels));
        let side = |plain, relative| Some(length(relative)?.or(length(plain)?).unwrap_or(0.0));
        let insets = [
            side(attr::LEFT, attr::START)?,
            side(attr::TOP, attr::TOP)?,
            side(attr::RIGHT, attr::END)?,
            side(attr::BOTTOM, attr::BOTTOM)?,
        ];
        let size = (length(attr::WIDTH)?, length(attr::HEIGHT)?);
        let gravity = Gravity(attributes.int(attr::GRAVITY).unwrap_or(0) as u32);
        Some(Layer { insets, size, gravity, inner: self.inner(item)? })
    }

    /// A length in pixels or in parts of the whole. The outer `None` is for one that cannot be known without a theme.
    #[allow(clippy::option_option)]
    pub fn length(&self, attributes: &Attributes, id: u32) -> Option<Option<Length>> {
        let Some(attribute) = attributes.get(id) else { return Some(None) };
        let (value, number) = (attribute.value, complex(attribute.value.data));
        let length = match value.kind {
            kind::DIMENSION => Length { pixels: number * self.pixels(value.data & 15)?, part: 0.0 },
            kind::FRACTION => Length { pixels: 0.0, part: number },
            kind::FLOAT => Length { pixels: f32::from_bits(value.data), part: 0.0 },
            _ if value.is_int() => Length { pixels: value.data as i32 as f32, part: 0.0 },
            _ => return None,
        };
        Some(Some(length))
    }

    /// Pixels of a unit.
    fn pixels(&self, unit: u32) -> Option<f32> {
        let inch = f32::from(self.density);
        Some(match unit {
            0 => 1.0,
            // Letters have the usual size here.
            1 | 2 => inch / 160.0,
            3 => inch / 72.0,
            4 => inch,
            5 => inch / 25.4,
            _ => return None,
        })
    }

    /// A color of an element, 0 when it has none.
    pub fn color(&mut self, attributes: &Attributes, id: u32) -> Option<u32> {
        match color::load(self, attributes, id)? {
            color::Paint::Color(color) => Some(color),
            color::Paint::Gradient(_) => None,
        }
    }

    /// The outer `None` is for a tint that cannot be known.
    #[allow(clippy::option_option)]
    pub fn tint(&mut self, attributes: &Attributes) -> Option<Option<Arc<ColorFilter>>> {
        if attributes.get(attr::TINT).is_none() {
            return Some(None);
        }
        let mode = match attributes.int(attr::TINT_MODE) {
            Some(3) => BlendMode::SrcOver,
            Some(9) => BlendMode::SrcAtop,
            Some(14) => BlendMode::Modulate,
            Some(15) => BlendMode::Screen,
            Some(16) => BlendMode::Plus,
            _ => BlendMode::SrcIn,
        };
        let color = bareapk_gfx::color::Color::from_argb(self.color(attributes, attr::TINT)?);
        Some(Some(Arc::new(ColorFilter::Blend(color, mode))))
    }

    /// Two numbers of a file, such as a corner of a gradient.
    pub fn point(attributes: &Attributes, x: u32, y: u32) -> Point {
        Point { x: attributes.float(x).unwrap_or(0.0), y: attributes.float(y).unwrap_or(0.0) }
    }
}
