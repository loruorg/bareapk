//! `<vector>`: paths in groups.

use std::sync::Arc;

use bareapk_apk::manifest::{Attributes, Element};
use bareapk_gfx::{
    path::{Cap, Join, PathData},
    vector::{Clip, Group, Part, Vector, VectorPath},
};

use super::{
    Drawable, attr,
    color::{self, Paint},
    load::Resources,
};

pub fn load(resources: &mut Resources, element: &Element) -> Option<Drawable> {
    let attributes = &element.attributes;
    let root = Arc::new(Group::default());
    fill(resources, &root, element)?;
    let vector = Vector::new(root);
    vector.set_viewport(attributes.float(attr::VIEWPORT_WIDTH)?, attributes.float(attr::VIEWPORT_HEIGHT)?);
    vector.set_alpha(attributes.float(attr::ALPHA).unwrap_or(1.0));
    let size = (
        resources.length(attributes, attr::WIDTH)??.pixels,
        resources.length(attributes, attr::HEIGHT)??.pixels,
    );
    Some(Drawable::Vector { vector, size, tint: resources.tint(attributes)? })
}

/// Reads the parts of a group. The depth of the file is limited, so the depth of the calls is too.
fn fill(resources: &mut Resources, group: &Group, element: &Element) -> Option<()> {
    for child in &element.children {
        let attributes = &child.attributes;
        match child.name.as_str() {
            "group" => {
                let inner = Group::default();
                let number = |id, usual| attributes.float(id).unwrap_or(usual);
                inner.update(|g| {
                    g.rotation = number(attr::ROTATION, 0.0);
                    g.pivot = (number(attr::PIVOT_X, 0.0), number(attr::PIVOT_Y, 0.0));
                    g.scale = (number(attr::SCALE_X, 1.0), number(attr::SCALE_Y, 1.0));
                    g.translation = (number(attr::TRANSLATE_X, 0.0), number(attr::TRANSLATE_Y, 0.0));
                });
                fill(resources, &inner, child)?;
                group.add(Part::Group(Arc::new(inner)));
            }
            "path" => {
                let part = Part::Path(Arc::new(path(resources, attributes)?));
                part.set_data(outline(attributes)?);
                group.add(part);
            }
            "clip-path" => {
                let part = Part::Clip(Arc::new(Clip::default()));
                part.set_data(outline(attributes)?);
                group.add(part);
            }
            _ => {}
        }
    }
    Some(())
}

fn outline(attributes: &Attributes) -> Option<Arc<PathData>> {
    let text = attributes.text(attr::PATH_DATA).unwrap_or_default();
    PathData::parse(&text).ok().map(Arc::new)
}

fn path(resources: &mut Resources, attributes: &Attributes) -> Option<VectorPath> {
    let fill = color::load(resources, attributes, attr::FILL_COLOR)?;
    let stroke = color::load(resources, attributes, attr::STROKE_COLOR)?;
    let number = |id, usual| attributes.float(id).unwrap_or(usual);
    let path = VectorPath::default();
    path.update(|p| {
        match fill {
            Paint::Color(color) => p.fill_color = color,
            Paint::Gradient(shader) => p.fill = Some(shader),
        }
        match stroke {
            Paint::Color(color) => p.stroke_color = color,
            Paint::Gradient(shader) => p.stroke = Some(shader),
        }
        p.fill_alpha = number(attr::FILL_ALPHA, 1.0);
        p.stroke_alpha = number(attr::STROKE_ALPHA, 1.0);
        p.stroke_width = number(attr::STROKE_WIDTH, 0.0);
        p.miter = number(attr::STROKE_MITER_LIMIT, 4.0);
        p.trim = [
            number(attr::TRIM_PATH_START, 0.0),
            number(attr::TRIM_PATH_END, 1.0),
            number(attr::TRIM_PATH_OFFSET, 0.0),
        ];
        p.even_odd = attributes.int(attr::FILL_TYPE) == Some(1);
        p.cap = match attributes.int(attr::STROKE_LINE_CAP) {
            Some(1) => Cap::Round,
            Some(2) => Cap::Square,
            _ => Cap::Butt,
        };
        p.join = match attributes.int(attr::STROKE_LINE_JOIN) {
            Some(1) => Join::Round,
            Some(2) => Join::Bevel,
            _ => Join::Miter,
        };
    });
    Some(path)
}
