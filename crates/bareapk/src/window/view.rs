//! Where the picture of the app is in the window, and which screen the app gets for a window.

use bareapk_control::{Display, WindowSize};

/// Pixels of an app for each of its own units on a host whose scale is 1.
const DENSITY: f64 = 160.0;
/// The short side of a phone in relation to the long one.
const PHONE: f64 = 9.0 / 16.0;
/// How much the user can change the size of everything.
const ZOOM: std::ops::RangeInclusive<f64> = 0.5..=3.0;
/// The densities that `Configuration` can have without trouble.
const DENSITIES: std::ops::RangeInclusive<f64> = 72.0..=960.0;

/// The place of a picture in the window, in pixels of the host.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}

/// What decides where the picture goes. Sizes are pixels of the host.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// The inside of the window.
    pub window: (u32, u32),
    /// Pixels of the host for each logical one.
    pub scale: f64,
    /// The scale that the window will probably have, while it does not know its own. On Wayland it learns it only on the screen.
    pub hint: Option<f64>,
    /// Larger or smaller contents, as the user wants it.
    pub zoom: f64,
    /// The screen keeps its size and its picture is scaled. Otherwise the screen follows the window.
    pub fixed: bool,
    /// The size of the app's screen.
    pub screen: (u32, u32),
}

impl View {
    /// The place of the picture: its real size when it fits exactly, otherwise as large as possible in the middle.
    pub fn place(&self) -> Place {
        let (window, screen) = (self.window, self.screen);
        if window == screen || screen.0 == 0 || screen.1 == 0 {
            return Place { left: 0, top: 0, width: screen.0, height: screen.1 };
        }
        let fit = (f64::from(window.0) / f64::from(screen.0)).min(f64::from(window.1) / f64::from(screen.1));
        let size =
            |pixels: u32, limit: u32| ((f64::from(pixels) * fit).round() as u32).clamp(1, limit.max(1));
        let (width, height) = (size(screen.0, window.0), size(screen.1, window.1));
        Place {
            left: window.0.saturating_sub(width) / 2,
            top: window.1.saturating_sub(height) / 2,
            width,
            height,
        }
    }

    /// A place in the window as a place on the app's screen. It can lie outside of the screen.
    pub fn on_screen(&self, x: f64, y: f64) -> (f32, f32) {
        let place = self.place();
        let along = |at: f64, start: u32, length: u32, pixels: u32| {
            ((at - f64::from(start)) * f64::from(pixels) / f64::from(length.max(1))) as f32
        };
        (along(x, place.left, place.width, self.screen.0), along(y, place.top, place.height, self.screen.1))
    }

    /// Pixels of the app for each pixel of the host.
    pub fn ratio(&self) -> f64 {
        f64::from(self.screen.0) / f64::from(self.place().width.max(1))
    }

    /// Whether a place in the window shows the app.
    pub fn shows(&self, x: f64, y: f64) -> bool {
        let (x, y) = self.on_screen(x, y);
        x >= 0.0 && y >= 0.0 && x < self.screen.0 as f32 && y < self.screen.1 as f32
    }

    /// The screen for an app that insists on the other orientation, in a window that cannot turn: as high or as wide as the
    /// window, with the shape of a phone.
    pub fn insisting(&self) -> (u32, u32) {
        let (width, height) = self.window;
        let short = |long: u32, limit: u32| ((f64::from(long) * PHONE).round() as u32).clamp(1, limit.max(1));
        if width > height { (short(height, width), height) } else { (width, short(width, height)) }
    }

    /// The screen that an app should have for the window. None when it does not follow it, and without a window.
    pub fn wish(&self) -> Option<WindowSize> {
        let (width, height) = self.window;
        (!self.fixed && width > 0 && height > 0).then(|| self.wish_for(width, height))
    }

    /// The same for a screen with this size in pixels of the host.
    pub fn wish_for(&self, width: u32, height: u32) -> WindowSize {
        let scale = self.hint.unwrap_or(self.scale);
        let along = |pixels: u32| (f64::from(pixels) * scale / self.scale).round().max(1.0) as u32;
        WindowSize { width: along(width), height: along(height), density: self.density_at(scale) }
    }

    /// Dots per inch of the picture that the window shows, also when the app has kept another density than the window wants.
    pub fn density(&self) -> u32 {
        (f64::from(self.density_at(self.scale)) * self.ratio()).round() as u32
    }

    fn density_at(&self, scale: f64) -> u32 {
        (DENSITY * scale * self.zoom).clamp(*DENSITIES.start(), *DENSITIES.end()).round() as u32
    }

    /// Changes the zoom by steps of a tenth. Zero steps go back to the normal size.
    pub fn zoom_by(&mut self, steps: i32) {
        let new = if steps == 0 { 1.0 } else { ((self.zoom * 10.0).round() + f64::from(steps)) / 10.0 };
        self.zoom = new.clamp(*ZOOM.start(), *ZOOM.end());
    }
}

/// The logical size of a new window for a screen, inside of the free part of the host's screen.
pub fn first_size(display: Display, turned: bool, fixed: bool, room: (f64, f64)) -> (f64, f64) {
    let logical = |pixels: u32| (f64::from(pixels) * DENSITY / f64::from(display.density.max(1))).max(1.0);
    let (mut width, mut height) = (logical(display.width), logical(display.height));
    if turned {
        (width, height) = (height, width);
    }
    if fixed {
        // The picture is scaled, so the window keeps its shape.
        let fit = (room.0 / width).min(room.1 / height).min(1.0);
        return ((width * fit).round(), (height * fit).round());
    }
    (width.min(room.0).round(), height.min(room.1).round())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(window: (u32, u32), screen: (u32, u32)) -> View {
        View { window, scale: 2.0, hint: None, zoom: 1.0, fixed: false, screen }
    }

    #[test]
    fn a_picture_of_the_same_size_is_not_scaled() {
        let view = view((822, 1828), (822, 1828));
        assert_eq!(view.place(), Place { left: 0, top: 0, width: 822, height: 1828 });
        assert_eq!(view.on_screen(10.5, 20.0), (10.5, 20.0));
        assert_eq!(view.density(), 320);
    }

    #[test]
    fn an_app_that_keeps_its_density_has_a_scaled_picture() {
        // From a screen with the scale 1 to one with 2.
        let view = view((822, 1828), (411, 914));
        assert_eq!(view.place(), Place { left: 0, top: 0, width: 822, height: 1828 });
        assert_eq!(view.wish(), Some(WindowSize { width: 822, height: 1828, density: 320 }));
        assert_eq!((view.density(), view.on_screen(100.0, 50.0)), (160, (50.0, 25.0)));
    }

    #[test]
    fn a_window_that_does_not_know_its_scale_takes_the_likely_one() {
        let mut view = View { scale: 1.0, hint: Some(2.0), ..view((411, 914), (822, 1828)) };
        let wish = Some(WindowSize { width: 822, height: 1828, density: 320 });
        assert_eq!(view.wish(), wish);
        // Then it hears it, and the app needs no change.
        (view.window, view.scale, view.hint) = ((822, 1828), 2.0, None);
        assert_eq!(view.wish(), wish);
        assert_eq!(View { fixed: true, ..view }.wish(), None);
    }

    #[test]
    fn another_shape_is_in_the_middle() {
        let view = view((1000, 500), (100, 100));
        assert_eq!(view.place(), Place { left: 250, top: 0, width: 500, height: 500 });
        assert_eq!(view.on_screen(500.0, 250.0), (50.0, 50.0));
        assert_eq!(view.ratio(), 0.2);
        assert!(view.shows(250.0, 0.0) && !view.shows(249.0, 0.0) && !view.shows(750.0, 0.0));
    }

    #[test]
    fn an_upright_app_fills_the_height_of_a_wide_window() {
        assert_eq!(view((1920, 1080), (1, 1)).insisting(), (608, 1080));
        assert_eq!(view((1080, 1920), (1, 1)).insisting(), (1080, 608));
    }

    #[test]
    fn empty_windows_do_no_harm() {
        for (window, screen) in [((0, 0), (5, 5)), ((5, 5), (0, 0)), ((0, 9), (3, 1))] {
            let view = view(window, screen);
            view.place();
            view.insisting();
            view.on_screen(1.0, 1.0);
        }
    }

    #[test]
    fn a_new_window_fits_on_the_screen() {
        let phone = Display::default();
        assert_eq!(first_size(phone, false, false, (1500.0, 1000.0)), (411.0, 914.0));
        assert_eq!(first_size(phone, false, false, (1500.0, 800.0)), (411.0, 800.0));
        assert_eq!(first_size(phone, false, true, (1500.0, 800.0)), (360.0, 800.0));
        assert_eq!(first_size(phone, true, false, (1500.0, 800.0)), (914.0, 411.0));
    }

    #[test]
    fn zoom_has_steps_and_limits() {
        let mut view = view((1, 1), (1, 1));
        view.zoom_by(1);
        assert_eq!((view.zoom, view.density()), (1.1, 352));
        view.zoom_by(-100);
        assert_eq!(view.zoom, 0.5);
        view.zoom_by(0);
        assert_eq!(view.zoom, 1.0);
    }
}
