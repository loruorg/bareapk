//! The picture of a window. A frame draws only what has changed.

use std::sync::Arc;

use bareapk_gfx::bitmap::ImageInfo;
use bareapk_gfx::canvas::{Node, Painter, Renderer};
use bareapk_gfx::color::Color;
use bareapk_gfx::filter::Light;
use bareapk_gfx::geom::IRect;
use bareapk_gfx::raster::BlendMode;

use crate::sheet::Sheet;

/// What a frame draws.
pub(super) struct Scene {
    /// The lowest first.
    pub nodes: Vec<Arc<Node>>,
    pub light: Light,
    /// The window has no transparent parts, so old pixels need not be removed.
    pub opaque: bool,
}

#[derive(Default)]
pub(super) struct Buffers {
    sheet: Option<Arc<Sheet>>,
}

impl Buffers {
    pub fn clear(&mut self) {
        self.sheet = None;
    }

    /// The size of the last picture.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.sheet.as_ref().map(|s| (s.width, s.height))
    }

    /// Draws the damaged part. The rest is there from earlier frames.
    pub fn draw(&mut self, scene: &Scene, (width, height): (u32, u32), damage: IRect) -> Arc<Sheet> {
        let info = ImageInfo::rgba(width, height);
        let (sheet, area) = match self.sheet.take().filter(|s| (s.width, s.height) == (width, height)) {
            Some(sheet) => (sheet, damage),
            None => (Arc::new(Sheet::new(width, height)), info.bounds()),
        };
        let mut painter = Painter::new(&info, area);
        painter.light = scene.light;
        if !scene.opaque {
            painter.draw_color(Color::TRANSPARENT, BlendMode::Src);
        }
        scene.nodes.iter().for_each(|node| node.draw(&mut painter));
        sheet.draw(area, |pixels| Renderer::default().draw(&painter, pixels, info.stride(), &[area]));
        self.sheet = Some(sheet.clone());
        sheet
    }
}

#[cfg(test)]
mod tests {
    use bareapk_gfx::canvas::{Op, Paint, Recorder};
    use bareapk_gfx::geom::Rect;

    use super::*;

    fn paint(node: &Arc<Node>, color: Color) {
        let mut recorder = Recorder::new(8, 8);
        recorder.push(Op::Rect(Rect::new(0.0, 0.0, 8.0, 8.0), Arc::new(Paint::fill(color))));
        node.set_list(Some(recorder.finish()));
    }

    #[test]
    fn a_frame_keeps_what_has_not_changed() {
        let root = Node::new("root");
        root.update(|p| (p.right, p.bottom) = (32, 8));
        let children: Vec<_> = (0..4)
            .map(|i| {
                let node = Node::new("child");
                node.update(|p| (p.left, p.right, p.bottom) = (i * 8, i * 8 + 8, 8));
                paint(&node, Color::WHITE);
                node
            })
            .collect();
        let mut recorder = Recorder::new(32, 8);
        children.iter().for_each(|c| recorder.push(Op::Node(c.clone())));
        root.set_list(Some(recorder.finish()));
        let scene = Scene { nodes: vec![root.clone()], light: Light::default(), opaque: true };
        let mut buffers = Buffers::default();
        let all = IRect::new(0, 0, 32, 8);
        let colors = [Color::BLACK, Color::new(1.0, 0.0, 0.0, 1.0), Color::new(0.0, 1.0, 0.0, 1.0)];
        let mut wanted = [Color::WHITE; 4];
        for frame in 0..9 {
            let which = frame % 4;
            wanted[which] = colors[frame % 3];
            paint(&children[which], wanted[which]);
            let damage = root.sync(0).pixels(all);
            let picture = buffers.draw(&scene, (32, 8), damage);
            for (i, color) in wanted.iter().enumerate() {
                let at = (4 * 32 + i * 8 + 4) * 4;
                let [a, r, g, b] = color.to_argb().to_be_bytes();
                assert_eq!(picture.look()[at..at + 4], [r, g, b, a], "frame {frame}, child {i}");
            }
            // It rests now and then.
            if frame % 3 == 0 {
                picture.pack();
            }
        }
        assert_eq!(buffers.size(), Some((32, 8)));
    }
}
