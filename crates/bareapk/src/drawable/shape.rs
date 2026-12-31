//! `<shape>`: a rectangle or an oval with a color, a gradient and an edge.

use std::sync::Arc;

use bareapk_apk::manifest::{Attributes, Element};
use bareapk_gfx::{
    canvas::{Paint, Painter},
    color::{Color, ColorSpace},
    geom::{Matrix, Point, RRect, Rect},
    shader::{
        Shader, TileMode,
        gradient::{Gradient, GradientKind},
    },
};

use super::{Length, attr, color, load::Resources};

pub struct Shape {
    is_oval: bool,
    /// From the top left corner in the direction of a clock.
    radii: [f32; 4],
    color: u32,
    gradient: Option<Colors>,
    /// Width and color.
    edge: Option<(f32, u32)>,
    pub size: Option<(f32, f32)>,
}

struct Colors {
    way: Way,
    /// Of the size.
    center: (f32, f32),
    colors: Vec<Color>,
}

enum Way {
    /// Steps of 45 degrees, against the direction of a clock, from the direction to the right.
    Line(i32),
    Circle(Length),
    Around,
}

pub fn load(resources: &mut Resources, element: &Element) -> Option<Shape> {
    let is_oval = match element.attributes.int(attr::SHAPE).unwrap_or(0) {
        0 => false,
        1 => true,
        // A line or a ring.
        _ => return None,
    };
    let mut shape = Shape { is_oval, radii: [0.0; 4], color: 0, gradient: None, edge: None, size: None };
    for child in &element.children {
        let attributes = &child.attributes;
        let pixels = |id| Some(resources.length(attributes, id)?.map(|length| length.pixels));
        match child.name.as_str() {
            "solid" => shape.color = resources.color(attributes, attr::COLOR)?,
            "corners" => {
                let all = pixels(attr::RADIUS)?.unwrap_or(0.0);
                let ids = [
                    attr::TOP_LEFT_RADIUS,
                    attr::TOP_RIGHT_RADIUS,
                    attr::BOTTOM_RIGHT_RADIUS,
                    attr::BOTTOM_LEFT_RADIUS,
                ];
                for (radius, id) in shape.radii.iter_mut().zip(ids) {
                    *radius = pixels(id)?.unwrap_or(all);
                }
            }
            "size" => shape.size = pixels(attr::WIDTH)?.zip(pixels(attr::HEIGHT)?),
            "stroke" => {
                if pixels(attr::DASH_WIDTH)?.is_some_and(|width| width > 0.0) {
                    return None;
                }
                let width = pixels(attr::WIDTH)?.unwrap_or(0.0);
                shape.edge = (width > 0.0).then_some((width, resources.color(attributes, attr::COLOR)?));
            }
            "gradient" => shape.gradient = Some(gradient(resources, attributes)?),
            _ => {}
        }
    }
    Some(shape)
}

fn gradient(resources: &Resources, attributes: &Attributes) -> Option<Colors> {
    let way = match attributes.int(attr::TYPE).unwrap_or(0) {
        0 => {
            let degrees = attributes.float(attr::ANGLE).unwrap_or(0.0) as i32;
            // The platform refuses other angles.
            (degrees % 45 == 0).then_some(Way::Line(degrees.rem_euclid(360) / 45))?
        }
        1 => Way::Circle(resources.length(attributes, attr::GRADIENT_RADIUS)??),
        2 => Way::Around,
        _ => return None,
    };
    let middle = |id| -> Option<f32> {
        let half = Length { pixels: 0.5, part: 0.0 };
        let length = resources.length(attributes, id)?.unwrap_or(half);
        Some(length.pixels + length.part)
    };
    let center = (middle(attr::CENTER_X)?, middle(attr::CENTER_Y)?);
    Some(Colors { way, center, colors: color::colors(attributes)? })
}

impl Colors {
    fn shader(&self, r: &Rect) -> Option<Shader> {
        let center = Point { x: r.left + r.width() * self.center.0, y: r.top + r.height() * self.center.1 };
        let mut places = Vec::new();
        let kind = match &self.way {
            Way::Line(eighths) => {
                let middle = r.center();
                let (left, right, top, bottom) = (r.left, r.right, r.top, r.bottom);
                let (x, y) = match eighths {
                    0 => ((left, right), (middle.y, middle.y)),
                    1 => ((left, right), (bottom, top)),
                    2 => ((middle.x, middle.x), (bottom, top)),
                    3 => ((right, left), (bottom, top)),
                    4 => ((right, left), (middle.y, middle.y)),
                    5 => ((right, left), (top, bottom)),
                    6 => ((middle.x, middle.x), (top, bottom)),
                    _ => ((left, right), (top, bottom)),
                };
                if self.colors.len() == 3 {
                    let (x, y) = self.center;
                    places = vec![0.0, if x == 0.5 { y } else { x }, 1.0];
                }
                GradientKind::Linear { from: Point { x: x.0, y: y.0 }, to: Point { x: x.1, y: y.1 } }
            }
            Way::Circle(radius) => {
                let radius = radius.pixels + radius.part * r.width().min(r.height());
                GradientKind::Radial { center, radius: radius.max(0.001) }
            }
            Way::Around => GradientKind::Sweep { center },
        };
        let gradient = Gradient::new(kind, &self.colors, &places, ColorSpace::SRGB, TileMode::Clamp)?;
        Some(Shader::Gradient(Arc::new(gradient), Matrix::IDENTITY))
    }
}

pub fn draw(shape: &Shape, painter: &mut Painter, bounds: &Rect) -> Option<()> {
    // The middle of the edge lies on the outline.
    let half = shape.edge.map_or(0.0, |(width, _)| width / 2.0);
    let r = bounds.outset(-half, -half);
    let outline = if shape.is_oval {
        RRect::oval(r)
    } else {
        RRect::with_radii(r, shape.radii.map(|radius| Point { x: radius, y: radius }))
    };
    let inside = match &shape.gradient {
        Some(colors) => Paint::with_shader(colors.shader(&r)?),
        None => Paint::fill(Color::from_argb(shape.color)),
    };
    painter.draw_rrect(&outline, &inside);
    if let Some((width, color)) = shape.edge {
        painter.draw_rrect(&outline, &Paint::stroke(Color::from_argb(color), width));
    }
    Some(())
}
