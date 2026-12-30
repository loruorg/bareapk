//! The device of a session: its screen, language and other settings, which can change while an app runs.

use bareapk_apk::res::Config;
use bareapk_control::{Display, Orientation, SessionOptions, Theme};
use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::RwLock;

/// Numbers of `android.content.res.Configuration`.
mod value {
    pub const ORIENTATION_PORTRAIT: i32 = 1;
    pub const ORIENTATION_LANDSCAPE: i32 = 2;
    pub const TOUCHSCREEN_FINGER: i32 = 3;
    pub const KEYBOARD_NONE: i32 = 1;
    pub const HIDDEN_YES: i32 = 2;
    pub const NAVIGATION_NONE: i32 = 1;
    pub const UI_NORMAL: i32 = 1;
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
    pub orientation: Orientation,
    pub theme: Theme,
    /// BCP 47 tag.
    pub locale: String,
    pub battery_percent: u8,
    pub charging: bool,
    /// Counts changes, for `Configuration.seq`.
    pub sequence: i32,
}

pub(crate) struct Device {
    state: RwLock<State>,
    /// API level of the platform.
    pub api: u32,
}

/// Heights of the bars of the system, in dp.
const STATUS_BAR: f32 = 24.0;
const NAVIGATION_BAR: f32 = 24.0;

impl State {
    /// Width and height in pixels, as the device is held now.
    pub fn size(&self) -> (i32, i32) {
        let (w, h) = (self.display.width as i32, self.display.height as i32);
        if self.is_turned() { (h, w) } else { (w, h) }
    }

    fn is_turned(&self) -> bool {
        matches!(self.orientation, Orientation::Landscape | Orientation::ReverseLandscape)
    }

    /// `Surface.ROTATION_*`.
    pub fn rotation(&self) -> i32 {
        match self.orientation {
            Orientation::Portrait => 0,
            Orientation::Landscape => 1,
            Orientation::ReversePortrait => 2,
            Orientation::ReverseLandscape => 3,
        }
    }

    pub fn scale(&self) -> f32 {
        self.display.density as f32 / 160.0
    }

    fn pixels(&self, dp: f32) -> i32 {
        (dp * self.scale()).round() as i32
    }

    pub fn status_bar(&self) -> i32 {
        self.pixels(STATUS_BAR)
    }

    pub fn navigation_bar(&self) -> i32 {
        self.pixels(NAVIGATION_BAR)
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
        let direction = if is_right_to_left(&self.locale) { value::LAYOUT_RTL } else { value::LAYOUT_LTR };
        // Not round.
        size | long | direction | 0x100
    }

    fn ui_mode(&self) -> i32 {
        value::UI_NORMAL | if self.theme == Theme::Dark { value::UI_NIGHT } else { value::UI_DAY }
    }

    /// The configuration for resources that are read before the app runs.
    pub fn config(&self, api: u32) -> Config {
        let (w, h) = self.size();
        let mut config = Config::default();
        config.set_locale(&self.locale);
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
        let state = State {
            display: options.display,
            orientation: options.orientation,
            theme: options.theme,
            locale: options.locale.clone().unwrap_or_else(host_locale),
            battery_percent: 100,
            charging: true,
            sequence: 1,
        };
        Self { state: RwLock::new(state), api }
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

    /// Makes a `android.content.res.Configuration` for the present state.
    pub fn configuration(&self, env: &Env) -> Result<Ref, Thrown> {
        let state = self.state();
        let (w, h) = state.size();
        let object = env.new_object("android/content/res/Configuration", "()V", ())?;
        let set = |name: &str, value: i32| env.set_field(object, name, value);
        env.set_field(object, "fontScale", 1.0f32)?;
        let locale = env.new_string(&state.locale)?;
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
        let bars = if self.api >= 35 { 0 } else { state.status_bar() + state.navigation_bar() };
        let (width, height) = (state.dp(w), state.dp(h - bars));
        set("screenWidthDp", width)?;
        set("screenHeightDp", height)?;
        set("smallestScreenWidthDp", state.dp(w.min(h)))?;
        set("compatScreenWidthDp", width)?;
        set("compatScreenHeightDp", height)?;
        set("compatSmallestScreenWidthDp", state.dp(w.min(h)))?;
        set("seq", state.sequence)?;
        let window: Ref = env.field(object, "windowConfiguration")?;
        let bounds = new_rect(env, 0, 0, w, h)?;
        for name in ["setBounds", "setMaxBounds", "setAppBounds"] {
            env.call::<()>(window, name, "(Landroid/graphics/Rect;)V", (bounds,))?;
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
fn host_locale() -> String {
    let named = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|name| std::env::var(name).ok());
    let tag = named.unwrap_or_default().split(['.', '@']).next().unwrap_or_default().replace('_', "-");
    if tag.len() < 2 || tag == "POSIX" { "en-US".to_owned() } else { tag }
}
