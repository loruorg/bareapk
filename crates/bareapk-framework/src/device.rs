//! The device of a session: its screen, language and other settings, which can change while an app runs.

use std::sync::Arc;

use bareapk_apk::res::Config;
use bareapk_control::phone::Change;
use bareapk_control::{Display, Failure, Orientation, Phone, SessionOptions, Theme};
use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::RwLock;
use serde_json::Value;

use crate::motion::Motion;
use crate::phone::Store;
use crate::services::location::Position;

/// Numbers of `android.content.res.Configuration`.
mod value {
    pub const ORIENTATION_PORTRAIT: i32 = 1;
    pub const ORIENTATION_LANDSCAPE: i32 = 2;
    pub const TOUCHSCREEN_FINGER: i32 = 3;
    pub const KEYBOARD_NONE: i32 = 1;
    pub const HIDDEN_YES: i32 = 2;
    pub const NAVIGATION_NONE: i32 = 1;
    pub const UI_NORMAL: i32 = 1;
    pub const UI_CAR: i32 = 3;
    pub const UI_DAY: i32 = 0x10;
    pub const UI_NIGHT: i32 = 0x20;
    /// Neither a wide range of colours nor of brightness.
    pub const COLOR_STANDARD: i32 = 1 | 4;
    pub const LAYOUT_LTR: i32 = 0x40;
    pub const LAYOUT_RTL: i32 = 0x80;
    pub const LAYOUT_LONG_NO: i32 = 0x10;
    pub const LAYOUT_LONG_YES: i32 = 0x20;
    /// `WindowConfiguration`: the whole screen, a standard activity.
    pub const WINDOWING_FULLSCREEN: i32 = 1;
    pub const ACTIVITY_STANDARD: i32 = 1;
}

#[derive(Clone, Debug)]
pub(crate) struct State {
    pub display: Display,
    /// How a person holds the device.
    pub orientation: Orientation,
    /// What the visible activity asks for, as `ActivityInfo.SCREEN_ORIENTATION_*`.
    pub requested: i32,
    /// The rotation to keep while the activity asks for [`LOCKED`].
    locked: Option<i32>,
    /// The screen stays as the device is held, whatever activities ask for.
    pub ignores_requests: bool,
    pub theme: Theme,
    /// What the app wants for itself, through `UiModeManager.setApplicationNightMode`.
    pub app_theme: Option<Theme>,
    /// BCP 47 tag.
    pub locale: String,
    /// Languages that the app has chosen for itself, as a list of tags with commas. Empty for those of the device.
    pub app_locales: String,
    /// How large texts are, as a factor.
    pub font_scale: f32,
    pub battery_percent: u8,
    pub charging: bool,
    /// Where the device is, once a controller has said it.
    pub position: Option<Position>,
    /// Counts changes, for `Configuration.seq`.
    pub sequence: i32,
    /// If the screen has the bars of a phone.
    pub system_bars: bool,
    /// An app has said that the device is in a car.
    pub in_car: bool,
}

/// Left, top, right and bottom in pixels of the screen.
pub(crate) type Frame = (i32, i32, i32, i32);

/// `ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED`.
const UNSPECIFIED: i32 = -1;
/// `ActivityInfo.SCREEN_ORIENTATION_LOCKED`: the screen stays as it is, however the device is held.
const LOCKED: i32 = 14;

pub(crate) struct Device {
    state: RwLock<State>,
    /// What the option `device` and its changes say. Empty without them. The kernel has it too.
    pub store: Arc<Store>,
    /// How somebody tilts it.
    pub motion: Motion,
    /// API level of the platform.
    pub api: u32,
}

/// Heights of the bars of the system, in dp.
const STATUS_BAR: f32 = 24.0;
const NAVIGATION_BAR: f32 = 48.0;
/// From this width of the shorter side on, the buttons stay below when the device is turned.
const TABLET: i32 = 600;

impl State {
    /// The same for a display that an app has made: its own size, always upright, without the bars of a phone.
    pub fn on(self, display: Display) -> Self {
        let orientation = Orientation::Portrait;
        Self { display, orientation, ignores_requests: true, system_bars: false, ..self }
    }

    /// Width and height in pixels, as the device is held now.
    pub fn size(&self) -> (i32, i32) {
        let (w, h) = (self.display.width as i32, self.display.height as i32);
        if self.is_turned() { (h, w) } else { (w, h) }
    }

    fn is_turned(&self) -> bool {
        self.rotation() % 2 == 1
    }

    /// Takes what the visible activity asks for, as `ActivityInfo.SCREEN_ORIENTATION_*`.
    pub fn request(&mut self, orientation: i32) {
        self.locked = (orientation == LOCKED).then(|| self.rotation());
        self.requested = orientation;
    }

    /// `Surface.ROTATION_*`: as the device is held, unless the activity wants it otherwise.
    pub fn rotation(&self) -> i32 {
        let held = match self.orientation {
            Orientation::Portrait => 0,
            Orientation::Landscape => 1,
            Orientation::ReversePortrait => 2,
            Orientation::ReverseLandscape => 3,
        };
        // On a wide device, the upright position is the wide one.
        let wide = i32::from(self.display.width > self.display.height);
        let is_landscape = |rotation: i32| (rotation + wide) % 2 == 1;
        let (landscape, portrait) = (1 - wide, wide);
        match self.requested {
            _ if self.ignores_requests => held,
            // Landscape and portrait as such, turned by half, and in whichever way the device is held.
            0 => landscape,
            1 => portrait,
            8 => landscape + 2,
            9 => portrait + 2,
            6 | 11 if !is_landscape(held) => landscape,
            7 | 12 if is_landscape(held) => portrait,
            LOCKED => self.locked.unwrap_or(held),
            _ => held,
        }
    }

    /// The position of the picture on the screen.
    pub fn shown_orientation(&self) -> Orientation {
        match self.rotation() {
            0 => Orientation::Portrait,
            1 => Orientation::Landscape,
            2 => Orientation::ReversePortrait,
            _ => Orientation::ReverseLandscape,
        }
    }

    pub fn scale(&self) -> f32 {
        self.display.density as f32 / 160.0
    }

    fn pixels(&self, dp: f32) -> i32 {
        (dp * self.scale()).round() as i32
    }

    /// The place of the bar with the time, on a screen that has bars.
    pub fn status_bar(&self) -> Option<Frame> {
        self.system_bars.then(|| (0, 0, self.size().0, self.pixels(STATUS_BAR)))
    }

    /// The place of the bar with the buttons. On a phone that is held sideways, it is at the lower end of the phone.
    pub fn navigation_bar(&self) -> Option<Frame> {
        let ((width, height), bar) = (self.size(), self.pixels(NAVIGATION_BAR));
        let place = if width <= height || self.dp(height) >= TABLET {
            (0, height - bar, width, height)
        } else if self.rotation() == 3 {
            (0, 0, bar, height)
        } else {
            (width - bar, 0, width, height)
        };
        self.system_bars.then_some(place)
    }

    /// The screen without the bar for the buttons.
    pub fn app_frame(&self) -> Frame {
        let (width, height) = self.size();
        match self.navigation_bar() {
            None => (0, 0, width, height),
            Some((left, top, right, _)) if left == 0 && right == width => (0, 0, width, top),
            Some((0, _, right, _)) => (right, 0, width, height),
            Some((left, ..)) => (0, 0, left, height),
        }
    }

    fn dp(&self, pixels: i32) -> i32 {
        (pixels as f32 / self.scale()) as i32
    }

    /// Size class, long or not, and direction of the text.
    fn screen_layout(&self) -> i32 {
        let (w, h) = self.size();
        let (short, long) = (self.dp(w.min(h)), self.dp(w.max(h)));
        // The limits of `Configuration.reduceScreenLayout`.
        let size = if long < 470 {
            1
        } else if long >= 960 && short >= 720 {
            4
        } else if long >= 640 && short >= 480 {
            3
        } else {
            2
        };
        let is_long = size != 1 && long * 3 / 5 >= short - 1;
        let long = if is_long { value::LAYOUT_LONG_YES } else { value::LAYOUT_LONG_NO };
        let direction =
            if is_right_to_left(self.shown_locale()) { value::LAYOUT_RTL } else { value::LAYOUT_LTR };
        // Not round.
        size | long | direction | 0x100
    }

    /// The languages of the app, and those of the device after them, as tags with commas.
    pub fn languages(&self) -> String {
        match self.app_locales.as_str() {
            "" => self.locale.clone(),
            own => format!("{own},{}", self.locale),
        }
    }

    /// The language that the app sees first.
    fn shown_locale(&self) -> &str {
        self.app_locales.split(',').next().filter(|l| !l.is_empty()).unwrap_or(&self.locale)
    }

    pub fn is_dark(&self) -> bool {
        self.app_theme.unwrap_or(self.theme) == Theme::Dark
    }

    fn ui_mode(&self) -> i32 {
        let kind = if self.in_car { value::UI_CAR } else { value::UI_NORMAL };
        kind | if self.is_dark() { value::UI_NIGHT } else { value::UI_DAY }
    }

    /// The configuration for resources that are read before the app runs.
    pub fn config(&self, api: u32) -> Config {
        let (w, h) = self.size();
        let mut config = Config::default();
        config.set_locale(self.shown_locale());
        config.orientation = if w > h { 2 } else { 1 };
        config.touchscreen = value::TOUCHSCREEN_FINGER as u8;
        config.density = self.display.density as u16;
        (config.screen_width, config.screen_height) = (w.max(h) as u16, w.min(h) as u16);
        config.sdk = api as u16;
        let layout = self.screen_layout();
        (config.screen_layout, config.screen_layout2) = (layout as u8, (layout >> 8) as u8 & 3);
        config.ui_mode = self.ui_mode() as u8;
        config.smallest_width_dp = self.dp(w.min(h)) as u16;
        (config.width_dp, config.height_dp) = (self.dp(w) as u16, self.dp(h) as u16);
        config.color_mode = value::COLOR_STANDARD as u8;
        config
    }
}

fn is_right_to_left(tag: &str) -> bool {
    let mut parts = tag.split('-');
    let language = parts.next().unwrap_or_default();
    match parts.next().filter(|p| p.len() == 4) {
        Some(script) => matches!(script, "Arab" | "Hebr" | "Thaa" | "Syrc" | "Nkoo" | "Adlm" | "Rohg"),
        None => matches!(
            language,
            "ar" | "he" | "iw" | "fa" | "ur" | "ps" | "sd" | "ug" | "yi" | "ji" | "dv" | "ckb"
        ),
    }
}

impl Device {
    pub fn new(options: &SessionOptions, api: u32) -> Self {
        let of_phone = options.device.as_ref().and_then(|phone| phone.region.locale.clone());
        let state = State {
            display: options.display,
            orientation: options.orientation,
            requested: UNSPECIFIED,
            locked: None,
            ignores_requests: false,
            theme: options.theme,
            app_theme: None,
            locale: of_phone.or_else(|| options.locale.clone()).unwrap_or_else(host_locale),
            app_locales: String::new(),
            font_scale: 1.0,
            battery_percent: 100,
            charging: true,
            position: None,
            sequence: 1,
            system_bars: options.system_bars,
            in_car: false,
        };
        let store = Arc::new(Store::new(options.device.as_deref()));
        Self { state: RwLock::new(state), store, motion: Motion::default(), api }
    }

    /// The phone that the app sees now.
    pub fn phone(&self) -> Arc<Phone> {
        self.store.now()
    }

    /// Changes the phone. An error says what is wrong, and then it is as before.
    pub fn change_phone(&self, json: &Value) -> Result<Change, Failure> {
        self.store.change(json)
    }

    pub fn state(&self) -> State {
        self.state.read().clone()
    }

    /// Changes the device and gives the new state.
    pub fn change(&self, change: impl FnOnce(&mut State)) -> State {
        let mut state = self.state.write();
        change(&mut state);
        state.sequence += 1;
        state.clone()
    }

    /// What an activity has of its own beside the configuration of the device: nothing, with the number of the last
    /// change. The platform drops a change whose number is not higher than the one before.
    pub fn overrides(&self, env: &Env) -> Result<Ref, Thrown> {
        let object = env.new_object("android/content/res/Configuration", "()V", ())?;
        env.set_field(object, "seq", self.state().sequence)?;
        Ok(object)
    }

    /// Makes a `android.content.res.Configuration` for the present state.
    pub fn configuration(&self, env: &Env) -> Result<Ref, Thrown> {
        self.configuration_of(env, &self.state())
    }

    /// `Configuration` for a display in this state.
    pub fn configuration_of(&self, env: &Env, state: &State) -> Result<Ref, Thrown> {
        let (w, h) = state.size();
        let object = env.new_object("android/content/res/Configuration", "()V", ())?;
        let set = |name: &str, value: i32| env.set_field(object, name, value);
        env.set_field(object, "fontScale", state.font_scale)?;
        let locale = env.new_string(&state.languages())?;
        let locales: Ref = env.call_static(
            "android/os/LocaleList",
            "forLanguageTags",
            "(Ljava/lang/String;)Landroid/os/LocaleList;",
            (locale,),
        )?;
        env.call::<()>(object, "setLocales", "(Landroid/os/LocaleList;)V", (locales,))?;
        set("orientation", if w > h { value::ORIENTATION_LANDSCAPE } else { value::ORIENTATION_PORTRAIT })?;
        set("touchscreen", value::TOUCHSCREEN_FINGER)?;
        set("keyboard", value::KEYBOARD_NONE)?;
        set("keyboardHidden", value::HIDDEN_YES)?;
        set("hardKeyboardHidden", value::HIDDEN_YES)?;
        set("navigation", value::NAVIGATION_NONE)?;
        set("navigationHidden", value::HIDDEN_YES)?;
        set("screenLayout", state.screen_layout())?;
        set("uiMode", state.ui_mode())?;
        set("colorMode", value::COLOR_STANDARD)?;
        set("densityDpi", state.display.density as i32)?;
        // Since Android 15 the size of the configuration has the bars in it. Before, it had not.
        let (left, top, right, bottom) = state.app_frame();
        let status = state.status_bar().map_or(0, |bar| bar.3);
        let (width, height) = if self.api >= 35 { (w, h) } else { (right - left, bottom - top - status) };
        let (width, height) = (state.dp(width), state.dp(height));
        set("screenWidthDp", width)?;
        set("screenHeightDp", height)?;
        set("smallestScreenWidthDp", state.dp(w.min(h)))?;
        set("compatScreenWidthDp", width)?;
        set("compatScreenHeightDp", height)?;
        set("compatSmallestScreenWidthDp", state.dp(w.min(h)))?;
        set("seq", state.sequence)?;
        let window: Ref = env.field(object, "windowConfiguration")?;
        let bounds = new_rect(env, 0, 0, w, h)?;
        let free = new_rect(env, left, top, right, bottom)?;
        for (name, rect) in [("setBounds", bounds), ("setMaxBounds", bounds), ("setAppBounds", free)] {
            env.call::<()>(window, name, "(Landroid/graphics/Rect;)V", (rect,))?;
        }
        env.call::<()>(window, "setWindowingMode", "(I)V", (value::WINDOWING_FULLSCREEN,))?;
        env.call::<()>(window, "setDisplayWindowingMode", "(I)V", (value::WINDOWING_FULLSCREEN,))?;
        env.call::<()>(window, "setActivityType", "(I)V", (value::ACTIVITY_STANDARD,))?;
        env.call::<()>(window, "setRotation", "(I)V", (state.rotation(),))?;
        env.call::<()>(window, "setDisplayRotation", "(I)V", (state.rotation(),))?;
        Ok(object)
    }
}

pub(crate) fn new_rect(env: &Env, left: i32, top: i32, right: i32, bottom: i32) -> Result<Ref, Thrown> {
    env.new_object("android/graphics/Rect", "(IIII)V", (left, top, right, bottom))
}

/// The language of the host, from its environment.
pub(crate) fn host_locale() -> String {
    let named = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|name| std::env::var(name).ok());
    let tag = named.unwrap_or_default().split(['.', '@']).next().unwrap_or_default().replace('_', "-");
    if tag.len() < 2 || tag == "POSIX" { "en-US".to_owned() } else { tag }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(width: u32, height: u32, orientation: Orientation, requested: i32) -> State {
        State {
            display: Display { width, height, ..Display::default() },
            orientation,
            requested,
            locked: None,
            ignores_requests: false,
            theme: Theme::Light,
            app_theme: None,
            locale: "en-US".into(),
            app_locales: String::new(),
            font_scale: 1.0,
            battery_percent: 100,
            charging: true,
            position: None,
            sequence: 1,
            system_bars: false,
            in_car: false,
        }
    }

    #[test]
    fn bars_take_room_only_when_they_are_there() {
        let with = |orientation| State { system_bars: true, ..state(1080, 2400, orientation, -1) };
        let phone = state(1080, 2400, Orientation::Portrait, -1);
        assert_eq!((phone.status_bar(), phone.app_frame()), (None, (0, 0, 1080, 2400)));
        let phone = with(Orientation::Portrait);
        assert_eq!(phone.status_bar(), Some((0, 0, 1080, 63)));
        assert_eq!(
            (phone.navigation_bar(), phone.app_frame()),
            (Some((0, 2274, 1080, 2400)), (0, 0, 1080, 2274))
        );
        assert_eq!(with(Orientation::Landscape).app_frame(), (0, 0, 2274, 1080));
        assert_eq!(with(Orientation::ReverseLandscape).app_frame(), (126, 0, 2400, 1080));
    }

    #[test]
    fn activities_choose_their_orientation() {
        use Orientation::*;
        let rotation = |held, requested| state(1080, 2400, held, requested).rotation();
        assert_eq!([rotation(Portrait, -1), rotation(ReverseLandscape, -1)], [0, 3]);
        assert_eq!([rotation(Portrait, 0), rotation(Landscape, 1), rotation(Portrait, 8)], [1, 0, 3]);
        assert_eq!([rotation(ReverseLandscape, 6), rotation(Portrait, 6)], [3, 1]);
        assert_eq!([rotation(ReversePortrait, 7), rotation(Landscape, 7)], [2, 0]);
        assert_eq!(state(1080, 2400, Portrait, 0).size(), (2400, 1080));
        let stubborn = State { ignores_requests: true, ..state(1080, 2400, Portrait, 0) };
        assert_eq!(stubborn.size(), (1080, 2400));
        // A tablet that is wide when it is upright.
        assert_eq!(state(1280, 800, Portrait, 0).size(), (1280, 800));
        assert_eq!(state(1280, 800, Portrait, 1).size(), (800, 1280));
    }

    #[test]
    fn a_locked_screen_stays_as_it_is() {
        let mut state = state(1080, 2400, Orientation::Portrait, 6);
        assert_eq!(state.size(), (2400, 1080));
        state.request(LOCKED);
        assert_eq!(state.size(), (2400, 1080));
        // Somebody turns the device, and the activity asks once more.
        state.orientation = Orientation::ReversePortrait;
        state.request(LOCKED);
        assert_eq!(state.rotation(), 1);
        state.request(UNSPECIFIED);
        assert_eq!(state.rotation(), 2);
    }
}
