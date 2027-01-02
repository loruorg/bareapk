//! What a camera sees: a picture or a film of this computer, or a room with a window that we draw.

use std::sync::Arc;

use bareapk_control::phone::Facing;
use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_gfx::canvas::{Paint, Surface};
use bareapk_gfx::color::Color;
use bareapk_gfx::geom::{Matrix, Rect, pt};
use bareapk_gfx::picture;

use super::film::Film;
use super::of_phone::{JPEG, Lens, PRIVATE, YUV};
use crate::natives::view::surface::Target;
use crate::screen::Picture;
use crate::session::Session;

/// The size of our own picture.
const OWN: (u32, u32) = (1200, 1600);

/// What a camera sees now, and the pictures that it has made of that. It belongs to the thread of the camera.
pub(crate) struct View {
    /// The file of this computer, as the option has it.
    path: Option<String>,
    now: Bitmap,
    /// By how many degrees to the right that must be turned.
    turned: i32,
    film: Option<Film>,
    /// Pictures in the sizes that were asked for before, the newest one first.
    known: Vec<((u32, u32), Way, Arc<Picture>)>,
}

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
    /// How much larger the middle is, in thousandths.
    pub zoom: i32,
}

/// The whole picture.
const NO_ZOOM: i32 = 1000;

impl Way {
    /// As the sensor sees it. The app turns it.
    pub const SENSOR: Self = Self { right: 0, mirrored: false, stretched: false, zoom: NO_ZOOM };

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
    let (zoom, middle) = (way.zoom as f32 / NO_ZOOM as f32, (upright.0 / 2.0, upright.1 / 2.0));
    let larger = Matrix::translate(middle.0, middle.1)
        .concat(&Matrix::scale(zoom, zoom))
        .concat(&Matrix::translate(-middle.0, -middle.1));
    let turned = to_the_left(left, upright).concat(&larger).concat(&fill(view, upright));
    let side = if way.mirrored {
        Matrix::translate(shown.0, 0.0).concat(&Matrix::scale(-1.0, 1.0))
    } else {
        Matrix::IDENTITY
    };
    Matrix::scale(to.0 / shown.0, to.1 / shown.1).concat(&side).concat(&turned)
}

impl View {
    fn open(path: Option<&str>) -> Result<Self, String> {
        let mut view = Self { path: path.map(str::to_owned), ..Self::own()? };
        let Some(path) = path else { return Ok(view) };
        if let Some(film) = Film::open(path)? {
            (view.turned, view.film) = (film.turned(), Some(film));
            return Ok(view);
        }
        let bytes = std::fs::read(path).map_err(|error| format!("cannot read {path}: {error}"))?;
        view.now = picture::decode(&bytes)
            .ok_or_else(|| format!("{path} is no picture and no film that BareAPK can read"))?;
        Ok(view)
    }

    /// What the camera with this number sees. None when its file cannot be used, and the log says why.
    pub fn of_camera(session: &Session, number: usize) -> Option<Self> {
        let path = session
            .device
            .phone()
            .cameras
            .iter()
            .flatten()
            .nth(number)
            .and_then(|camera| camera.view.clone());
        let opened = Self::open(path.as_deref());
        opened.map_err(|why| session.log_error("CameraService", &why)).ok()
    }

    fn own() -> Result<Self, String> {
        let now = own().ok_or("there is no memory for the picture of the camera")?;
        Ok(Self { path: None, now, turned: 0, film: None, known: Vec::new() })
    }

    /// Looks at what the camera with this number sees at a time of the clock of the system, in nanoseconds. Somebody can give it
    /// another view while it is open, and a film goes on.
    pub fn look(&mut self, session: &Session, number: usize, time: i64) {
        let phone = session.device.phone();
        if let Some(camera) = phone.cameras.iter().flatten().nth(number)
            && camera.view != self.path
        {
            match Self::open(camera.view.as_deref()) {
                Ok(new) => *self = new,
                Err(why) => {
                    session.log_error("CameraService", &why);
                    // It is said once, and the camera sees what it has seen before.
                    self.path = camera.view.clone();
                }
            }
        }
        if let Err(why) = self.go_to(time) {
            session.log_error("CameraService", &format!("the film of camera {number} ends here: {why}"));
            self.film = None;
        }
    }

    fn go_to(&mut self, time: i64) -> bareapk_media::container::Result<()> {
        if let Some(film) = &mut self.film
            && let Some(picture) = film.at(time)?
        {
            self.now = picture;
            self.known.clear();
        }
        Ok(())
    }

    /// Gives a surface of the app the picture in its size and position. A file is `turned` by that many degrees. `zoom` is 1 for
    /// the whole picture.
    pub fn show(&mut self, lens: &Lens, target: &Target, turned: i32, zoom: f32, time: i64) {
        let (w, h) = target.size();
        let size = (w.max(1) as u32, h.max(1) as u32);
        let (size, way) = match target.layer.format.load(std::sync::atomic::Ordering::Relaxed) {
            // The size is that of the sensor, and a turned file has its sides the other way round.
            JPEG if turned % 180 != 0 => ((size.1, size.0), Way::turned(turned)),
            JPEG => (size, Way::turned(turned)),
            // An encoder of films too. The file says how to turn it.
            YUV | PRIVATE => (size, Way::SENSOR),
            // The system turns it, so that it is upright on a phone that is held upright.
            _ => {
                let mirrored = lens.facing == Facing::Front;
                let right = lens.orientation;
                let right = if mirrored { 360 - right } else { right };
                (size, Way { right, mirrored, stretched: true, ..Way::SENSOR })
            }
        };
        let way = Way { zoom: (zoom * NO_ZOOM as f32) as i32, ..way };
        if let Some(picture) = self.for_surface(size, lens.orientation, way) {
            target.at(Some(time)).present_shared(picture);
        }
    }

    /// The picture for a surface. None when there is no memory for it.
    pub fn for_surface(&mut self, size: (u32, u32), orientation: i32, way: Way) -> Option<Arc<Picture>> {
        /// More sizes than an app has surfaces.
        const MOST: usize = 4;
        /// A photo of the whole sensor comes once. Keeping it would cost more than making it.
        const LARGE: u64 = 4 << 20;
        if let Some((.., picture)) = self.known.iter().find(|(of, how, _)| (*of, *how) == (size, way)) {
            return Some(picture.clone());
        }
        let own = (self.now.width() as f32, self.now.height() as f32);
        let left = -self.turned / 90;
        let upright = if left % 2 == 0 { own } else { (own.1, own.0) };
        let matrix =
            way_to(upright, (size.0 as f32, size.1 as f32), orientation, way).concat(&to_the_left(left, own));
        let drawn = picture::redraw(&self.now, &matrix, size.0, size.1)?;
        let drawn = drawn.converted(ImageInfo::rgba(size.0, size.1))?;
        let (stride, row) = (drawn.stride(), size.0 as usize * 4);
        let pixels = drawn.read().bytes().chunks(stride).flat_map(|line| &line[..row]).copied().collect();
        let made = Arc::new(Picture { width: size.0, height: size.1, pixels });
        if u64::from(size.0) * u64::from(size.1) <= LARGE {
            self.known.truncate(MOST - 1);
            self.known.insert(0, (size, way, made.clone()));
        }
        Some(made)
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
        Way { right, mirrored, stretched: true, ..Way::SENSOR }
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
    fn a_zoom_stays_in_the_middle() {
        let way = Way { zoom: 2000, ..Way::SENSOR };
        let all = way_to((30.0, 40.0), (40.0, 30.0), 90, way);
        let (middle, corner) = (all.map_point(pt(15.0, 20.0)), all.map_point(pt(0.0, 0.0)));
        assert_eq!((middle.x.round(), middle.y.round()), (20.0, 15.0));
        // Half of the picture is beside each side now.
        assert_eq!((corner.x.round(), corner.y.round()), (-20.0, 45.0));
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
    #[test]
    #[cfg(feature = "video")]
    fn a_film_runs_and_begins_again() {
        // A second of red and blue.
        let film = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/apps/codec/assets/colors.mp4");
        let mut view = View::open(Some(film)).unwrap();
        let mut color_at = |milliseconds: i64| {
            view.go_to(7_000_000_000 + milliseconds * 1_000_000).unwrap();
            let picture = view.for_surface((8, 8), 0, Way::SENSOR).unwrap();
            let [red, _, blue, _] = picture.pixels.as_chunks::<4>().0[36];
            if red > 2 * blue.max(40) {
                "red"
            } else if blue > 2 * red.max(40) {
                "blue"
            } else {
                "another"
            }
        };
        // At 30 pictures in a second, as a camera looks at it.
        let seen: Vec<_> = (0..75).map(|picture| color_at(picture * 33)).collect();
        let changes: Vec<_> = seen.chunk_by(|a, b| a == b).map(|part| part[0]).collect();
        assert!(changes.starts_with(&["red", "blue", "red", "blue"]), "{seen:?}");
    }

    #[test]
    fn a_wrong_file_is_named() {
        let missing = View::open(Some("/there/is/nothing.jpg")).err().unwrap();
        assert!(missing.contains("/there/is/nothing.jpg"), "{missing}");
        let source = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let text = View::open(Some(source)).err().unwrap();
        assert!(text.contains("no picture and no film"), "{text}");
    }
}
