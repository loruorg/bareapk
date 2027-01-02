//! The bars of a phone: time, network and battery above, the buttons for back and home below. Only sessions that ask for
//! them have them. The app draws the background behind them, as on a phone.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_gfx::canvas::{GlyphRun, Paint, Painter, Surface};
use bareapk_gfx::color::Color;
use bareapk_gfx::geom::{RRect, Rect, pt};
use bareapk_gfx::path::Path;
use bareapk_gfx::text::{Bidi, EndEdit, FontStyle, Layout, StartEdit, SystemFonts, TextStyle, Typeface};
use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use crate::device::{Frame, State};
use crate::java;
use crate::phone::battery;
use crate::screen::{self, Picture};
use crate::services::{alarm, network};
use crate::session::{Session, session};
use crate::sheet::{self, Sheet};

const LIGHT: Color = Color::WHITE;
const DARK: Color = Color::new(0.0, 0.0, 0.0, 0.6);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Button {
    Back,
    Home,
}

/// What the windows of the app want of the bars.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Look {
    pub shows_status: bool,
    pub shows_navigation: bool,
    /// Dark signs, for a light background.
    pub dark_status: bool,
    pub dark_navigation: bool,
}

impl Default for Look {
    fn default() -> Self {
        Self { shows_status: true, shows_navigation: true, dark_status: false, dark_navigation: false }
    }
}

/// Everything that a picture of the bars depends on.
#[derive(Clone, Debug, PartialEq)]
struct Content {
    status: Option<Frame>,
    navigation: Option<Frame>,
    has_buttons: bool,
    look: Look,
    scale: f32,
    time: String,
    battery: u8,
    charging: bool,
    online: bool,
}

/// A bar with its place on the screen.
#[derive(Clone)]
pub(crate) struct Bar {
    pub picture: Arc<Sheet>,
    pub x: i32,
    pub y: i32,
}

#[derive(Default)]
pub(crate) struct Bars {
    look: Mutex<Look>,
    time: Mutex<String>,
    /// How often the clock has begun to run. Only the last one goes on.
    runs: AtomicU32,
    font: OnceLock<Option<Typeface>>,
    drawn: Mutex<Option<(Content, Vec<Bar>)>>,
}

fn size((left, top, right, bottom): Frame) -> (f32, f32) {
    ((right - left) as f32, (bottom - top) as f32)
}

/// If a bar is higher than wide, as at the side of a phone that is held sideways.
fn is_upright(frame: Frame) -> bool {
    let (width, height) = size(frame);
    height > width
}

/// The button at a place of the navigation bar. Each has a quarter of the bar.
fn button_at(frame: Frame, x: f32, y: f32) -> Option<Button> {
    let (width, height) = size(frame);
    // Back is on the left, and below in an upright bar.
    let along =
        if is_upright(frame) { 1.0 - (y - frame.1 as f32) / height } else { (x - frame.0 as f32) / width };
    match along {
        0.125..0.375 => Some(Button::Back),
        0.375..0.625 => Some(Button::Home),
        _ => None,
    }
}

fn contains((left, top, right, bottom): Frame, x: f32, y: f32) -> bool {
    x >= left as f32 && x < right as f32 && y >= top as f32 && y < bottom as f32
}

fn polygon(points: &[(f32, f32)]) -> Path {
    let mut path = Path::new();
    for (n, (x, y)) in points.iter().enumerate() {
        if n == 0 {
            path.move_to(pt(*x, *y));
        } else {
            path.line_to(pt(*x, *y));
        }
    }
    path.close();
    path
}

fn draw_time(p: &mut Painter, content: &Content, font: &Typeface, middle: f32, ink: &Paint) {
    let s = content.scale;
    let style = TextStyle { style: FontStyle::new(500, false), ..TextStyle::new(font, 14.0 * s) };
    let text: Vec<u16> = content.time.encode_utf16().collect();
    let layout = Layout::new(&text, 0..text.len(), Bidi::DefaultLtr, &style, StartEdit::None, EndEdit::None);
    // Digits are 10 of 14 units high.
    p.draw_glyphs(&GlyphRun::new(&layout, &style), 16.0 * s, middle + 5.0 * s, ink);
}

fn draw_status(p: &mut Painter, content: &Content, font: Option<&Typeface>, frame: Frame) {
    let s = content.scale;
    let (width, height) = size(frame);
    let color = if content.look.dark_status { DARK } else { LIGHT };
    let (ink, faint) = (Paint::fill(color), Paint::fill(Color { a: color.a * 0.35, ..color }));
    let middle = height / 2.0;
    if let Some(font) = font {
        draw_time(p, content, font, middle, &ink);
    }
    let right = width - 16.0 * s;
    let body = Rect::new(right - 8.0 * s, middle - 5.0 * s, right, middle + 7.0 * s);
    let corner = 1.2 * s;
    p.draw_rect(&Rect::new(body.left + 2.0 * s, body.top - 1.5 * s, body.right - 2.0 * s, body.top), &ink);
    p.draw_rrect(&RRect::new(body, corner, corner), &faint);
    let level = body.bottom - (body.bottom - body.top) * f32::from(content.battery) / 100.0;
    let count = p.save();
    p.clip_rect(&Rect { top: level, ..body }, false);
    p.draw_rrect(&RRect::new(body, corner, corner), &ink);
    p.restore_to_count(count);
    if content.charging {
        // A flash to the left of the battery.
        let (x, y) = (body.left - 7.0 * s, middle + s);
        let flash = [(1.0, -6.0), (-3.0, 1.0), (-0.4, 1.0), (-1.0, 6.0), (3.0, -1.0), (0.4, -1.0)];
        p.draw_path(&polygon(&flash.map(|(dx, dy)| (x + dx * s, y + dy * s))), &ink);
    }
    if content.online {
        let (x, y, radius) = (body.left - 24.0 * s, middle + 6.5 * s, 13.0 * s);
        p.draw_arc(&Rect::new(x - radius, y - radius, x + radius, y + radius), 225.0, 90.0, true, &ink);
    }
}

fn draw_navigation(p: &mut Painter, content: &Content, frame: Frame) {
    let s = content.scale;
    let (width, height) = size(frame);
    let ink = Paint::fill(if content.look.dark_navigation { DARK } else { LIGHT });
    if !content.has_buttons {
        // The handle of a phone that is used with swipes.
        let (half, thick) = (54.0 * s, 2.0 * s);
        let (x, y) = (width / 2.0, height / 2.0);
        let handle = RRect::new(Rect::new(x - half, y - thick, x + half, y + thick), thick, thick);
        p.draw_rrect(&handle, &ink);
        return;
    }
    let at = |along: f32| {
        if is_upright(frame) { (width / 2.0, height * (1.0 - along)) } else { (width * along, height / 2.0) }
    };
    let (x, y) = at(0.25);
    let arrow = [(-7.0, 0.0), (5.0, -7.5), (5.0, 7.5)];
    p.draw_path(&polygon(&arrow.map(|(dx, dy)| (x + dx * s, y + dy * s))), &ink);
    let (x, y) = at(0.5);
    p.draw_circle(pt(x, y), 7.0 * s, &ink);
}

/// None when there is no memory for the picture.
fn draw(frame: Frame, content: impl FnOnce(&mut Painter)) -> Option<Bar> {
    let (width, height) = ((frame.2 - frame.0).max(1) as u32, (frame.3 - frame.1).max(1) as u32);
    let bitmap = Bitmap::new(ImageInfo::rgba(width, height))?;
    Surface::new(&bitmap).draw(content);
    let stride = bitmap.stride();
    let row = width as usize * 4;
    let pixels = bitmap.read().bytes().chunks(stride).flat_map(|line| &line[..row]).copied().collect();
    Some(Bar { picture: sheet::finished(Picture { width, height, pixels }), x: frame.0, y: frame.1 })
}

impl Bars {
    fn content(&self, session: &Session, is_light: impl FnOnce(Frame) -> Option<bool>) -> Content {
        let state = session.device.state();
        let (battery, charging) = battery::level(&session.device);
        let mut look = *self.look.lock();
        let navigation = state.navigation_bar().filter(|_| look.shows_navigation);
        // The app says what fits its buttons. A handle goes by what is behind it.
        if let Some(is_light) = navigation.filter(|_| !state.has_buttons()).and_then(is_light) {
            look.dark_navigation = is_light;
        }
        Content {
            status: state.status_bar().filter(|_| look.shows_status),
            navigation,
            has_buttons: state.has_buttons(),
            look,
            scale: state.scale(),
            time: self.time.lock().clone(),
            battery,
            charging,
            online: network::is_online(&session.os),
        }
    }

    /// The bars that are on the screen now. `is_light` tells whether the app is light in the middle of a frame, if that is known.
    pub fn pictures(&self, session: &Session, is_light: impl FnOnce(Frame) -> Option<bool>) -> Vec<Bar> {
        if !session.device.has_bars {
            return Vec::new();
        }
        let content = self.content(session, is_light);
        let mut drawn = self.drawn.lock();
        if let Some((_, bars)) = drawn.as_ref().filter(|(known, _)| *known == content) {
            return bars.clone();
        }
        let load = || Some(SystemFonts::open(&session.options.image, None).ok()?.default_typeface().clone());
        let font = self.font.get_or_init(load).as_ref();
        let status = content.status.and_then(|f| draw(f, |p| draw_status(p, &content, font, f)));
        let navigation = content.navigation.and_then(|f| draw(f, |p| draw_navigation(p, &content, f)));
        let bars: Vec<Bar> = status.into_iter().chain(navigation).collect();
        *drawn = Some((content, bars.clone()));
        bars
    }

    /// What a finger at this place touches: nothing of the bars, a bar, or a button of one.
    pub fn touched(&self, state: &State, x: f32, y: f32) -> Option<Option<Button>> {
        let look = *self.look.lock();
        // Without buttons a tap goes to the app below the bar.
        let bar = state.navigation_bar().filter(|_| state.has_buttons() && look.shows_navigation);
        if let Some(frame) = bar.filter(|f| contains(*f, x, y)) {
            return Some(button_at(frame, x, y));
        }
        state.status_bar().filter(|f| look.shows_status && contains(*f, x, y)).map(|_| None)
    }

    pub fn set_look(&self, look: Look) {
        *self.look.lock() = look;
    }

    /// Lets the clock run. Only the first call does something.
    pub fn start_clock(&self, env: &Env) {
        if session(env).device.has_bars && self.runs.load(Ordering::Relaxed) == 0 {
            self.run_clock(env);
        }
    }

    /// The phone has another time, another zone or another form for it.
    pub fn time_changed(&self, env: &Env) {
        if self.runs.load(Ordering::Relaxed) > 0 {
            self.run_clock(env);
        }
    }

    fn run_clock(&self, env: &Env) {
        let run = self.runs.fetch_add(1, Ordering::Relaxed) + 1;
        // Without a time the bar stays empty at this place.
        env.ignore(tick(env, run));
    }
}

/// The time in the form of the language, without the sign for the half of the day, as phones show it.
fn time(env: &Env) -> Result<String, Thrown> {
    const DATE: &str = "android/text/format/DateFormat";
    let app: Ref = env.call_static(
        "android/app/ActivityThread",
        "currentApplication",
        "()Landroid/app/Application;",
        (),
    )?;
    let whole_days: bool = if app.is_null() {
        true
    } else {
        env.call_static(DATE, "is24HourFormat", "(Landroid/content/Context;)Z", (app,))?
    };
    let locale: Ref = env.call_static("java/util/Locale", "getDefault", "()Ljava/util/Locale;", ())?;
    let skeleton = env.new_string(if whole_days { "Hm" } else { "hm" })?;
    let types = "(Ljava/util/Locale;Ljava/lang/String;)Ljava/lang/String;";
    let pattern: Ref = env.call_static(DATE, "getBestDateTimePattern", types, (locale, skeleton))?;
    let pattern = env.string(pattern)?.replace(['a', 'b', 'B'], "");
    let pattern = env.new_string(pattern.trim())?;
    let format = env.new_object(
        "java/text/SimpleDateFormat",
        "(Ljava/lang/String;Ljava/util/Locale;)V",
        (pattern, locale),
    )?;
    let now = env.new_object("java/util/Date", "()V", ())?;
    let text = env.call(format, "format", "(Ljava/util/Date;)Ljava/lang/String;", (now,))?;
    Ok(java::string(env, text)?.unwrap_or_default())
}

/// Sets the clock now and again at the next full minute.
fn tick(env: &Env, run: u32) -> Result<(), Thrown> {
    const MINUTE: i64 = 60_000;
    let screen = screen::of(env.vm());
    if screen.bars.runs.load(Ordering::Relaxed) != run {
        return Ok(());
    }
    *screen.bars.time.lock() = time(env)?;
    screen.show(&session(env));
    alarm::after(env, MINUTE - env.vm().os().wall_millis().rem_euclid(MINUTE), move |env| tick(env, run));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_have_places() {
        let below = (0, 2274, 1080, 2400);
        assert_eq!(button_at(below, 270.0, 2300.0), Some(Button::Back));
        assert_eq!(button_at(below, 540.0, 2300.0), Some(Button::Home));
        assert_eq!(button_at(below, 1000.0, 2300.0), None);
        let side = (2274, 0, 2400, 1080);
        assert_eq!(button_at(side, 2300.0, 810.0), Some(Button::Back));
        assert_eq!(button_at(side, 2300.0, 540.0), Some(Button::Home));
    }

    #[test]
    fn draws_what_the_device_has() {
        let look = Look::default();
        let content = Content {
            status: Some((0, 0, 400, 24)),
            navigation: None,
            has_buttons: true,
            look,
            scale: 1.0,
            time: String::new(),
            battery: 50,
            charging: false,
            online: false,
        };
        let frame = (0, 0, 400, 24);
        let bar = draw(frame, |p| draw_status(p, &content, None, frame)).unwrap();
        let alpha = |x: usize, y: usize| bar.picture.look()[(y * 400 + x) * 4 + 3];
        // The lower half of the battery is full, the upper one is not, and there is nothing else.
        assert_eq!((alpha(380, 16), alpha(200, 12)), (255, 0));
        assert!((1..200).contains(&alpha(380, 9)), "{}", alpha(380, 9));
        assert_eq!(alpha(360, 12), 0);
    }
}
