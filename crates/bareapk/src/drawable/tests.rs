use bareapk_apk::{
    manifest::{Attribute, Element},
    res::{AssetManager, Value, kind},
};

use super::{attr, load::Resources, pixels};

const SIZE: u32 = 72;

fn number(id: u32, value: f32) -> Attribute {
    Attribute { id, value: Value { kind: kind::FLOAT, data: value.to_bits() }, ..Attribute::default() }
}

fn color(id: u32, argb: u32) -> Attribute {
    Attribute { id, value: Value { kind: kind::INT_COLOR_ARGB8, data: argb }, ..Attribute::default() }
}

fn bits(id: u32, bits: u32) -> Attribute {
    Attribute { id, value: Value { kind: kind::INT_HEX, data: bits }, ..Attribute::default() }
}

/// A part of the whole, in 1/128.
fn part(id: u32, part: u32) -> Attribute {
    Attribute { id, value: Value { kind: kind::FRACTION, data: part << 24 | 0x30 }, ..Attribute::default() }
}

fn path(data: &str) -> Attribute {
    let value = Value { kind: kind::STRING, data: 0 };
    Attribute { id: attr::PATH_DATA, value, text: Some(data.into()), ..Attribute::default() }
}

fn element(name: &str, attributes: Vec<Attribute>, children: Vec<Element>) -> Element {
    Element { name: name.into(), attributes: attributes.into(), children, line: 0 }
}

fn vector(children: Vec<Element>) -> Element {
    let ids = [attr::WIDTH, attr::HEIGHT, attr::VIEWPORT_WIDTH, attr::VIEWPORT_HEIGHT];
    element("vector", ids.map(|id| number(id, 72.0)).into(), children)
}

/// The picture of an element, as a function from a point to its color.
fn draw(element: &Element) -> Option<impl Fn(u32, u32) -> u32 + use<>> {
    let mut assets = AssetManager::new();
    let drawable = Resources::new(&mut assets, 160).element(element)?;
    let pixels = pixels(&drawable, SIZE)?;
    Some(move |x: u32, y: u32| {
        let at = ((y * SIZE + x) * 4) as usize;
        u32::from_be_bytes([pixels[at + 3], pixels[at], pixels[at + 1], pixels[at + 2]])
    })
}

#[test]
fn a_vector_with_a_group_and_a_clip() {
    let square = |argb| element("path", vec![path("M0,0h20v20h-20z"), color(attr::FILL_COLOR, argb)], vec![]);
    let group = element(
        "group",
        vec![number(attr::TRANSLATE_X, 40.0), number(attr::SCALE_Y, 2.0)],
        vec![element("clip-path", vec![path("M0,0h10v20h-10z")], vec![]), square(0xff00_00ff)],
    );
    let at = draw(&vector(vec![square(0xffff_0000), group])).unwrap();
    assert_eq!((at(10, 10), at(10, 30)), (0xffff_0000, 0));
    assert_eq!((at(45, 30), at(55, 30), at(45, 45)), (0xff00_00ff, 0, 0));
}

#[test]
fn an_adaptive_icon_has_a_mask() {
    let edge = element("path", vec![path("M0,0h72v72h-72z"), color(attr::FILL_COLOR, 0xff00_ff00)], vec![]);
    let inset = element("inset", vec![part(attr::INSET, 32)], vec![vector(vec![edge])]);
    let icon = element(
        "adaptive-icon",
        vec![],
        vec![
            element("background", vec![color(attr::DRAWABLE, 0xff10_2030)], vec![]),
            element("foreground", vec![], vec![inset]),
        ],
    );
    let at = draw(&icon).unwrap();
    // The layers are 108 wide, so the foreground has 54 in the middle.
    assert_eq!((at(36, 36), at(10, 36), at(8, 36)), (0xff00_ff00, 0xff00_ff00, 0xff10_2030));
    assert_eq!((at(0, 0), at(36, 0)), (0, 0xff10_2030));
}

#[test]
fn layers_go_to_their_places() {
    let color =
        |argb| element("shape", vec![], vec![element("solid", vec![color(attr::COLOR, argb)], vec![])]);
    let item = element(
        "item",
        vec![
            number(attr::WIDTH, 20.0),
            number(attr::HEIGHT, 10.0),
            number(attr::BOTTOM, 6.0),
            bits(attr::GRAVITY, 0x51),
        ],
        vec![color(0xffff_ffff)],
    );
    let list = element("layer-list", vec![], vec![element("item", vec![], vec![color(0xff00_0000)]), item]);
    let at = draw(&list).unwrap();
    assert_eq!((at(0, 0), at(71, 71)), (0xff00_0000, 0xff00_0000));
    assert_eq!((at(26, 56), at(45, 65)), (0xffff_ffff, 0xffff_ffff));
    assert_eq!(
        (at(25, 60), at(46, 60), at(36, 66), at(36, 55)),
        (0xff00_0000, 0xff00_0000, 0xff00_0000, 0xff00_0000)
    );
}

#[test]
fn an_oval_with_a_gradient() {
    let gradient = vec![color(attr::START_COLOR, 0xff00_0000), color(attr::END_COLOR, 0xffff_ffff)];
    let shape = element("shape", vec![bits(attr::SHAPE, 1)], vec![element("gradient", gradient, vec![])]);
    let at = draw(&shape).unwrap();
    assert_eq!(at(0, 0), 0);
    let gray = |x| at(x, 36) & 0xff;
    assert!(
        gray(2) < 20 && (118..138).contains(&gray(36)) && gray(69) > 235,
        "{} {} {}",
        gray(2),
        gray(36),
        gray(69)
    );
}

#[test]
fn colors_of_the_platform_and_lists() {
    let white = Attribute { id: attr::COLOR, value: Value::reference(0x0106_000b), ..Attribute::default() };
    let at = draw(&element("color", vec![white], vec![])).unwrap();
    assert_eq!(at(3, 3), 0xffff_ffff);
    let pressed = bits(0x0101_00a7, 1);
    let list = element(
        "selector",
        vec![],
        vec![
            element("item", vec![pressed, color(attr::DRAWABLE, 0xffff_0000)], vec![]),
            element("item", vec![bits(attr::STATE_ENABLED, 1), color(attr::DRAWABLE, 0xff00_ff00)], vec![]),
        ],
    );
    assert_eq!(draw(&list).unwrap()(3, 3), 0xff00_ff00);
}

#[test]
fn what_is_not_known_gives_no_picture() {
    let theme = Value { kind: kind::ATTRIBUTE, data: 0x0101_0433 };
    let of_theme = Attribute { id: attr::FILL_COLOR, value: theme, ..Attribute::default() };
    assert!(draw(&vector(vec![element("path", vec![path("M0,0h9v9z"), of_theme], vec![])])).is_none());
    assert!(draw(&element("org.example.Own", vec![], vec![])).is_none());
    assert!(draw(&element("adaptive-icon", vec![], vec![])).is_none());
    // Elements without an end must not use all of the stack.
    let deep = (0..40).fold(element("color", vec![color(attr::COLOR, 1)], vec![]), |inner, _| {
        element("inset", vec![], vec![inner])
    });
    assert!(draw(&deep).is_none());
}
