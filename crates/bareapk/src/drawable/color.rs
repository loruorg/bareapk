//! Colors: plain ones, lists for the states of a view, and gradients.

use std::sync::Arc;

use bareapk_apk::{
    manifest::{Attributes, Element},
    res::value::{Value, kind},
};
use bareapk_gfx::{
    color::{Color, ColorSpace},
    geom::Matrix,
    shader::{
        Shader, TileMode,
        gradient::{Gradient, GradientKind},
    },
};

use super::{
    attr,
    load::{Found, Resources},
};

/// How an area is painted.
pub enum Paint {
    Color(u32),
    Gradient(Arc<Shader>),
}

/// The colors of the platform from `@android:color/darker_gray` on, without those that belong to text.
const PLATFORM: [(u32, u32); 16] = [
    (0x0106_0000, 0xffaa_aaaa),
    (0x0106_000b, 0xffff_ffff),
    (0x0106_000c, 0xff00_0000),
    (0x0106_000d, 0),
    (0x0106_000e, 0xff00_0000),
    (0x0106_000f, 0xffff_ffff),
    (0x0106_0012, 0xff33_b5e5),
    (0x0106_0013, 0xff00_99cc),
    (0x0106_0014, 0xff99_cc00),
    (0x0106_0015, 0xff66_9900),
    (0x0106_0016, 0xffff_4444),
    (0x0106_0017, 0xffcc_0000),
    (0x0106_0018, 0xffff_bb33),
    (0x0106_0019, 0xffff_8800),
    (0x0106_001a, 0xffaa_66cc),
    (0x0106_001b, 0xff00_ddff),
];

/// A color that is a value. `@null` is none, which is 0.
pub fn plain(value: Value) -> Option<u32> {
    match value.kind {
        kind::INT_COLOR_ARGB8..=kind::INT_COLOR_RGB4 | kind::INT_HEX | kind::INT_DEC => Some(value.data),
        kind::NULL => Some(0),
        kind::REFERENCE if value.data == 0 => Some(0),
        // A reference that is left leads to the platform.
        kind::REFERENCE => PLATFORM.iter().find(|(id, _)| *id == value.data).map(|(_, color)| *color),
        _ => None,
    }
}

/// Whether an item of a list is for a view that nobody touches.
pub fn is_at_rest(attributes: &Attributes) -> bool {
    const NO_STATES: [u32; 5] = [attr::DRAWABLE, attr::COLOR, attr::ALPHA, attr::L_STAR, attr::ID];
    let states = attributes.iter().filter(|a| a.id != 0 && !NO_STATES.contains(&a.id));
    states.into_iter().all(|state| attributes.bool(state.id) == Some(state.id == attr::STATE_ENABLED))
}

/// The paint of an attribute. Without the attribute it is transparent.
pub fn load(resources: &mut Resources, attributes: &Attributes, id: u32) -> Option<Paint> {
    let Some(attribute) = attributes.get(id) else { return Some(Paint::Color(0)) };
    if let Some(color) = plain(attribute.value) {
        return Some(Paint::Color(color));
    }
    let Found::File { path, selected } = resources.find(attribute.resource) else { return None };
    let element = resources.xml(&path, &selected)?;
    match element.name.as_str() {
        "selector" => {
            let item = element.children("item").find(|item| is_at_rest(&item.attributes))?;
            let color = plain(item.attributes.get(attr::COLOR)?.value)?;
            let alpha = item.attributes.float(attr::ALPHA).unwrap_or(1.0).clamp(0.0, 1.0);
            let own = ((color >> 24) as f32 * alpha).round() as u32;
            Some(Paint::Color(color & 0xff_ffff | own << 24))
        }
        "gradient" => gradient(&element).map(|shader| Paint::Gradient(Arc::new(shader))),
        _ => None,
    }
}

/// The colors of a gradient and where they are. Without places they are spread evenly.
fn stops(element: &Element) -> Option<(Vec<Color>, Vec<f32>)> {
    let attributes = &element.attributes;
    let items: Vec<_> = element.children("item").map(|item| &item.attributes).collect();
    if items.is_empty() {
        return colors(attributes).map(|colors| (colors, Vec::new()));
    }
    let color = |item: &&Attributes| Some(Color::from_argb(plain(item.get(attr::COLOR)?.value)?));
    let places = items.iter().map(|item| item.float(attr::OFFSET));
    Some((items.iter().map(color).collect::<Option<_>>()?, places.collect::<Option<_>>()?))
}

/// The two or three colors that attributes give a gradient.
pub fn colors(attributes: &Attributes) -> Option<Vec<Color>> {
    let color = |id| attributes.get(id).map_or(Some(0), |a| plain(a.value)).map(Color::from_argb);
    let mut colors = vec![color(attr::START_COLOR)?];
    if attributes.has(attr::CENTER_COLOR) {
        colors.push(color(attr::CENTER_COLOR)?);
    }
    colors.push(color(attr::END_COLOR)?);
    Some(colors)
}

/// The gradient of a vector picture.
fn gradient(element: &Element) -> Option<Shader> {
    let attributes = &element.attributes;
    let center = Resources::point(attributes, attr::CENTER_X, attr::CENTER_Y);
    let kind = match attributes.int(attr::TYPE).unwrap_or(0) {
        0 => GradientKind::Linear {
            from: Resources::point(attributes, attr::START_X, attr::START_Y),
            to: Resources::point(attributes, attr::END_X, attr::END_Y),
        },
        1 => {
            let radius = attributes.float(attr::GRADIENT_RADIUS).filter(|radius| *radius > 0.0)?;
            GradientKind::Radial { center, radius }
        }
        2 => GradientKind::Sweep { center },
        _ => return None,
    };
    let tile = match attributes.int(attr::TILE_MODE) {
        Some(1) => TileMode::Repeat,
        Some(2) => TileMode::Mirror,
        _ => TileMode::Clamp,
    };
    let (colors, places) = stops(element)?;
    let gradient = Gradient::new(kind, &colors, &places, ColorSpace::SRGB, tile)?;
    Some(Shader::Gradient(Arc::new(gradient), Matrix::IDENTITY))
}
