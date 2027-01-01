//! What a camera sees: a picture file of this computer, or a room with a window that we draw.

use std::sync::Arc;

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_gfx::canvas::{Paint, Surface};
use bareapk_gfx::color::Color;
use bareapk_gfx::geom::{Matrix, Rect, pt};
use bareapk_gfx::picture;

use super::of_phone::Lens;
use crate::screen::Picture;

/// The size of our own picture.
const OWN: (u32, u32) = (1200, 1600);

pub(crate) struct View(Bitmap);

/// How somebody wants the picture of a camera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Way {
    /// By how many degrees to the right it is turned after the sensor has seen it.
    pub right: i32,
    /// Like a mirror, for the screen in front of a person.
    pub mirrored: bool,
    /// Android turns a picture on its way to the screen, and its buffer keeps the size that the app has asked for. So the picture lies in
    /// that buffer as a person sees it, and is stretched to its size. The window stretches it back.
    pub stretched: bool,
}

impl Way {
    /// As the sensor sees it. The app turns it.
    pub const SENSOR: Self = Self { right: 0, mirrored: false, stretched: false };

    /// For a file, whose sides change with its direction.
    pub fn turned(right: i32) -> Self {
        Self { right: right.rem_euclid(360), ..Self::SENSOR }
    }
}

/// From a picture of the size `from` to one of the size `to`, which it fills. What is too much on two sides is cut off.
fn fill(from: (f32, f32), to: (f32, f32)) -> Matrix {
    let scale = (to.0 / from.0).max(to.1 / from.1);
    let (x, y) = ((to.0 - from.0 * scale) / 2.0, (to.1 - from.1 * scale) / 2.0);
    Matrix::translate(x, y).concat(&Matrix::scale(scale, scale))
}

/// Turns a picture of the size `(w, h)` to the left by quarters. The new one begins at 0 again.
fn to_the_left(quarters: i32, (w, h): (f32, f32)) -> Matrix {
    let turn = Matrix::rotate(-90.0 * quarters.rem_euclid(4) as f32);
    let (x, y) = match quarters.rem_euclid(4) {
        0 => (0.0, 0.0),
        1 => (0.0, w),
        2 => (w, h),
        _ => (h, 0.0),
    };
    Matrix::translate(x, y).concat(&turn)
}

/// The way from the view to a picture of the size `to`. `orientation` is how much an app has to turn a picture of the sensor to the
/// right, so that a person sees it upright.
fn way_to(view: (f32, f32), to: (f32, f32), orientation: i32, way: Way) -> Matrix {
    let swapped = |(w, h): (f32, f32), quarters: i32| if quarters % 2 == 0 { (w, h) } else { (h, w) };
    // In a mirror, right is left.
    let right = if way.mirrored { -way.right } else { way.right };
    let left = (orientation - right).rem_euclid(360) / 90;
    let shown = if way.stretched { swapped(to, way.right / 90) } else { to };
    let upright = swapped(shown, left);
    let turned = to_the_left(left, upright).concat(&fill(view, upright));
    let side = if way.mirrored {
        Matrix::translate(shown.0, 0.0).concat(&Matrix::scale(-1.0, 1.0))
    } else {
        Matrix::IDENTITY
    };
    Matrix::scale(to.0 / shown.0, to.1 / shown.1).concat(&side).concat(&turned)
}

impl View {
    /// An error says why the file of a camera cannot be used.
    pub fn open(lens: &Lens) -> Result<Self, String> {
        let Some(path) = &lens.view else {
            return own().map(Self).ok_or_else(|| "there is no memory for the picture of the camera".into());
        };
        let bytes = std::fs::read(path).map_err(|error| format!("cannot read {path}: {error}"))?;
        let picture =
            picture::decode(&bytes).ok_or_else(|| format!("{path} is no picture that BareAPK can read"))?;
        Ok(Self(picture))
    }

    /// The picture for a surface. None when there is no memory for it.
    pub fn for_surface(&self, size: (u32, u32), orientation: i32, way: Way) -> Option<Arc<Picture>> {
        let from = (self.0.width() as f32, self.0.height() as f32);
        let matrix = way_to(from, (size.0 as f32, size.1 as f32), orientation, way);
        let drawn = picture::redraw(&self.0, &matrix, size.0, size.1)?;
        let drawn = drawn.converted(ImageInfo::rgba(size.0, size.1))?;
        let (stride, row) = (drawn.stride(), size.0 as usize * 4);
        let pixels = drawn.read().bytes().chunks(stride).flat_map(|line| &line[..row]).copied().collect();
        Some(Arc::new(Picture { width: size.0, height: size.1, pixels }))
    }
}

/// A wall with a window, a table and a lamp. Each corner looks different, so a person sees when a picture is turned.
fn own() -> Option<Bitmap> {
    let (w, h) = (OWN.0 as f32, OWN.1 as f32);
    let bitmap = Bitmap::new(ImageInfo::rgba(OWN.0, OWN.1))?;
    Surface::new(&bitmap).draw(|p| {
        let color = |argb| Paint::fill(Color::from_argb(argb));
        p.draw_rect(&Rect::new(0.0, 0.0, w, h), &color(0xffd9d2c5));
        p.draw_rect(&Rect::new(0.0, h * 0.72, w, h), &color(0xff8a6a4c));
        p.draw_rect(&Rect::new(w * 0.10, h * 0.12, w * 0.55, h * 0.48), &color(0xfff7f5f0));
        p.draw_rect(&Rect::new(w * 0.13, h * 0.14, w * 0.52, h * 0.46), &color(0xff8fc3ea));
        p.draw_circle(pt(w * 0.42, h * 0.21), w * 0.05, &color(0xfffff1b8));
        p.draw_rect(&Rect::new(w * 0.13, h * 0.38, w * 0.52, h * 0.46), &color(0xff6fa36a));
        p.draw_rect(&Rect::new(w * 0.35, h * 0.62, w * 0.95, h * 0.66), &color(0xff5b4230));
        p.draw_rect(&Rect::new(w * 0.42, h * 0.66, w * 0.46, h * 0.90), &color(0xff5b4230));
        p.draw_rect(&Rect::new(w * 0.84, h * 0.66, w * 0.88, h * 0.90), &color(0xff5b4230));
        p.draw_rect(&Rect::new(w * 0.74, h * 0.46, w * 0.76, h * 0.62), &color(0xff333333));
        p.draw_circle(pt(w * 0.75, h * 0.44), w * 0.07, &color(0xffe2725b));
    });
    Some(bitmap)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where the upper left corner of an upright view of 30 by 40 comes, as a part of the picture.
    fn corner(to: (f32, f32), orientation: i32, way: Way) -> (i32, i32) {
        let at = way_to((30.0, 40.0), to, orientation, way).map_point(pt(0.0, 0.0));
        ((at.x / to.0).round() as i32, (at.y / to.1).round() as i32)
    }

    /// For a window, turned to the right.
    fn screen(right: i32, mirrored: bool) -> Way {
        Way { right, mirrored, stretched: true }
    }

    #[test]
    fn a_sensor_lies_on_its_side() {
        // The app turns the picture to the right by 90 degrees, and then the lower left corner is the upper left one.
        assert_eq!(corner((40.0, 30.0), 90, Way::SENSOR), (0, 1));
        assert_eq!(corner((40.0, 30.0), 270, Way::SENSOR), (1, 0));
        assert_eq!(corner((30.0, 40.0), 0, Way::SENSOR), (0, 0));
    }

    #[test]
    fn a_person_sees_it_upright() {
        assert_eq!(corner((40.0, 30.0), 90, screen(90, false)), (0, 0));
        // In front, apps turn by what is left to a whole turn, because the mirror comes first.
        assert_eq!(corner((40.0, 30.0), 270, screen(90, true)), (1, 0));
        // An app that forgets to turn it sees it on its side.
        assert_eq!(corner((40.0, 30.0), 90, screen(0, false)), (0, 1));
    }

    #[test]
    fn a_file_is_turned_for_the_app() {
        // Turned to the right as the sensor wants it, the file is upright, and has the sides the other way round.
        assert_eq!(corner((30.0, 40.0), 90, Way::turned(90)), (0, 0));
        assert_eq!(corner((40.0, 30.0), 90, Way::turned(0)), (0, 1));
    }

    #[test]
    fn a_view_fills_each_picture() {
        for to in [(40.0, 30.0), (16.0, 9.0), (10.0, 10.0)] {
            for way in [Way::SENSOR, Way::turned(180), screen(90, true), screen(0, false)] {
                let all = way_to((30.0, 40.0), to, 90, way);
                let (a, b) = (all.map_point(pt(0.0, 0.0)), all.map_point(pt(30.0, 40.0)));
                let covers = |a: f32, b: f32, size: f32| a.min(b) < 0.01 && a.max(b) > size - 0.01;
                assert!(covers(a.x, b.x, to.0) && covers(a.y, b.y, to.1), "{to:?} {way:?}");
            }
        }
    }
}
