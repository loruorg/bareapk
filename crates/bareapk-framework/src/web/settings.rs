//! `WebSettings`: what an app chooses for a web view.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Kind, Ref, This, Thrown};
use bareapk_web::page::{Cache, Settings};

use super::view::View;
use super::{Web, factory};

const CLASS: &str = "com/android/webview/chromium/Settings";

type S = This<Arc<View>>;

/// Makes the values with their setters and getters.
macro_rules! values {
    ($($name:ident: $ty:ty = $first:expr, $set:literal $get:literal;)*) => {
        /// Everything that an app can set, in the units of Android.
        #[derive(Clone)]
        pub(super) struct Values {
            $(pub $name: $ty,)*
            /// None for the name that the engine has by itself.
            pub user_agent: Option<String>,
            pub default_agent: String,
            /// Constants of enumerations, which live as long as the process.
            pub choices: [Option<Arc<Global>>; 4],
        }

        impl Values {
            /// The values of a new view, some of which depend on the platform that the app was made for.
            fn first(sdk: i32, default_agent: String) -> Self {
                Self { $($name: ($first)(sdk),)* user_agent: None, default_agent, choices: Default::default() }
            }
        }

        fn bind(kind: Kind<Arc<View>>) -> Kind<Arc<View>> {
            kind$(
                .method($set, |s: &S, _: &Env, value: $ty| s.change(|v| v.$name = value))
                .method($get, |s: &S, _: &Env| s.values().$name)
            )*
        }
    };
}

values! {
    nav_dump: bool = |_| false, "setNavDump" "getNavDump";
    can_zoom: bool = |_| true, "setSupportZoom" "supportZoom";
    needs_gesture_for_media: bool = |_| true,
        "setMediaPlaybackRequiresUserGesture" "getMediaPlaybackRequiresUserGesture";
    has_zoom_controls: bool = |_| false, "setBuiltInZoomControls" "getBuiltInZoomControls";
    shows_zoom_controls: bool = |_| true, "setDisplayZoomControls" "getDisplayZoomControls";
    file_access: bool = |sdk| sdk < 30, "setAllowFileAccess" "getAllowFileAccess";
    content_access: bool = |_| true, "setAllowContentAccess" "getAllowContentAccess";
    overview: bool = |_| false, "setLoadWithOverviewMode" "getLoadWithOverviewMode";
    smooth: bool = |_| false, "setEnableSmoothTransition" "enableSmoothTransition";
    over_scroll: bool = |_| false,
        "setUseWebViewBackgroundForOverscrollBackground" "getUseWebViewBackgroundForOverscrollBackground";
    save_forms: bool = |_| false, "setSaveFormData" "getSaveFormData";
    save_passwords: bool = |_| false, "setSavePassword" "getSavePassword";
    text_zoom: i32 = |_| 100, "setTextZoom" "getTextZoom";
    third_party_cookies: bool = |sdk| sdk < 21, "setAcceptThirdPartyCookies" "getAcceptThirdPartyCookies";
    light_touch: bool = |_| false, "setLightTouchEnabled" "getLightTouchEnabled";
    agent_number: i32 = |_| 0, "setUserAgent" "getUserAgent";
    wide: bool = |_| false, "setUseWideViewPort" "getUseWideViewPort";
    windows: bool = |_| false, "setSupportMultipleWindows" "supportMultipleWindows";
    least_font: i32 = |_| 8, "setMinimumFontSize" "getMinimumFontSize";
    least_logical_font: i32 = |_| 8, "setMinimumLogicalFontSize" "getMinimumLogicalFontSize";
    font_size: i32 = |_| 16, "setDefaultFontSize" "getDefaultFontSize";
    fixed_font_size: i32 = |_| 13, "setDefaultFixedFontSize" "getDefaultFixedFontSize";
    loads_images: bool = |_| true, "setLoadsImagesAutomatically" "getLoadsImagesAutomatically";
    blocks_images: bool = |_| false, "setBlockNetworkImage" "getBlockNetworkImage";
    blocks_network: bool = |_| false, "setBlockNetworkLoads" "getBlockNetworkLoads";
    scripts: bool = |_| false, "setJavaScriptEnabled" "getJavaScriptEnabled";
    universal_file_access: bool = |sdk| sdk < 16,
        "setAllowUniversalAccessFromFileURLs" "getAllowUniversalAccessFromFileURLs";
    file_access_from_files: bool = |sdk| sdk < 16,
        "setAllowFileAccessFromFileURLs" "getAllowFileAccessFromFileURLs";
    plugins: bool = |_| false, "setPluginsEnabled" "getPluginsEnabled";
    database: bool = |_| false, "setDatabaseEnabled" "getDatabaseEnabled";
    storage: bool = |_| false, "setDomStorageEnabled" "getDomStorageEnabled";
    opens_windows: bool = |_| false,
        "setJavaScriptCanOpenWindowsAutomatically" "getJavaScriptCanOpenWindowsAutomatically";
    cache: i32 = |_| -1, "setCacheMode" "getCacheMode";
    mixed: i32 = |sdk| if sdk < 21 { 0 } else { 1 }, "setMixedContentMode" "getMixedContentMode";
    overlay: bool = |_| false,
        "setVideoOverlayForEmbeddedEncryptedVideoEnabled" "getVideoOverlayForEmbeddedEncryptedVideoEnabled";
    raster_ahead: bool = |_| false, "setOffscreenPreRaster" "getOffscreenPreRaster";
    safe_browsing: bool = |_| true, "setSafeBrowsingEnabled" "getSafeBrowsingEnabled";
    menu_items: i32 = |_| 0, "setDisabledActionModeMenuItems" "getDisabledActionModeMenuItems";
    force_dark: i32 = |_| 1, "setForceDark" "getForceDark";
    darkens: bool = |_| false, "setAlgorithmicDarkeningAllowed" "isAlgorithmicDarkeningAllowed";
}

/// Texts, whose setters take null.
#[derive(Clone)]
pub(super) struct Texts {
    fonts: [String; 6],
    encoding: String,
    database_path: String,
    geolocation: bool,
}

impl Default for Texts {
    fn default() -> Self {
        Self {
            fonts: Settings::default().fonts,
            encoding: "UTF-8".into(),
            database_path: String::new(),
            geolocation: true,
        }
    }
}

impl Texts {
    pub fn has_geolocation(&self) -> bool {
        self.geolocation
    }
}

impl Values {
    /// Sizes of letters stay between these, whatever an app wants.
    pub fn limit(&mut self) {
        let sizes = [
            &mut self.least_font,
            &mut self.least_logical_font,
            &mut self.font_size,
            &mut self.fixed_font_size,
        ];
        sizes.into_iter().for_each(|size| *size = (*size).clamp(1, 72));
    }

    pub fn is_forced_dark(&self) -> bool {
        /// `WebSettings.FORCE_DARK_ON`.
        const ON: i32 = 2;
        self.force_dark == ON
    }
}

pub(super) fn first(env: &Env, web: &Web) -> Result<Values, Thrown> {
    Ok(Values::first(web.session.app.manifest.target_sdk, factory::user_agent(env, web)?))
}

/// The `WebSettings` of a view.
pub(super) fn object(env: &Env, view: &Arc<View>) -> Result<Ref, Thrown> {
    Kind::ensure(env, CLASS, kind)?;
    env.new_of_kind(CLASS, "()V", (), view.clone())
}

/// Constants that an app sets, with the enumeration and the first value of each.
const CHOICES: [(&str, &str); 4] = [
    ("android/webkit/WebSettings$ZoomDensity", "MEDIUM"),
    ("android/webkit/WebSettings$LayoutAlgorithm", "NARROW_COLUMNS"),
    ("android/webkit/WebSettings$PluginState", "OFF"),
    ("android/webkit/WebSettings$RenderPriority", "NORMAL"),
];

fn choice(s: &S, env: &Env, index: usize) -> Result<Ref, Thrown> {
    if let Some(known) = &s.values().choices[index] {
        return Ok(known.get(env));
    }
    let (class, name) = CHOICES[index];
    env.static_field(class, name)
}

fn choose(s: &S, env: &Env, index: usize, value: Ref) {
    let value = Arc::new(env.global(value));
    s.change(|v| v.choices[index] = Some(value));
}

fn kind() -> Kind<Arc<View>> {
    fn font(kind: Kind<Arc<View>>, set: &'static str, get: &'static str, index: usize) -> Kind<Arc<View>> {
        kind.method(set, move |s: &S, _: &Env, name: Option<String>| {
            s.change_texts(|t| t.fonts[index] = name.unwrap_or_default());
        })
        .method(get, move |s: &S, _: &Env| s.texts().fonts[index].clone())
    }
    let mut kind = bind(Kind::new(CLASS, "android/webkit/WebSettings", &[]));
    for (index, (set, get)) in [
        ("setStandardFontFamily", "getStandardFontFamily"),
        ("setFixedFontFamily", "getFixedFontFamily"),
        ("setSerifFontFamily", "getSerifFontFamily"),
        ("setSansSerifFontFamily", "getSansSerifFontFamily"),
        ("setCursiveFontFamily", "getCursiveFontFamily"),
        ("setFantasyFontFamily", "getFantasyFontFamily"),
    ]
    .into_iter()
    .enumerate()
    {
        kind = font(kind, set, get, index);
    }
    kind.method("setDefaultZoom", |s: &S, env: &Env, v: Ref| choose(s, env, 0, v))
        .method("getDefaultZoom", |s: &S, env: &Env| choice(s, env, 0))
        .method("setLayoutAlgorithm", |s: &S, env: &Env, v: Ref| choose(s, env, 1, v))
        .method("getLayoutAlgorithm", |s: &S, env: &Env| choice(s, env, 1))
        .method("setPluginState", |s: &S, env: &Env, v: Ref| choose(s, env, 2, v))
        .method("getPluginState", |s: &S, env: &Env| choice(s, env, 2))
        .method("setRenderPriority", |s: &S, env: &Env, v: Ref| choose(s, env, 3, v))
        .method("setNeedInitialFocus", |_: &S, _: &Env, _: bool| {})
        .method("setUserAgentString", |s: &S, _: &Env, agent: Option<String>| {
            s.change(|v| v.user_agent = agent.filter(|a| !a.is_empty()));
        })
        .method("getUserAgentString", |s: &S, _: &Env| s.values().agent())
        .method("setDefaultTextEncodingName", |s: &S, _: &Env, name: Option<String>| {
            s.change_texts(|t| t.encoding = name.unwrap_or_default());
        })
        .method("getDefaultTextEncodingName", |s: &S, _: &Env| s.texts().encoding)
        .method("setDatabasePath", |s: &S, _: &Env, path: Option<String>| {
            s.change_texts(|t| t.database_path = path.unwrap_or_default());
        })
        .method("getDatabasePath", |s: &S, _: &Env| s.texts().database_path)
        .method("setGeolocationDatabasePath", |_: &S, _: &Env, _: Option<String>| {})
        .method("setGeolocationEnabled", |s: &S, _: &Env, on: bool| s.change_texts(|t| t.geolocation = on))
}

impl Values {
    pub fn agent(&self) -> String {
        self.user_agent.clone().unwrap_or_else(|| self.default_agent.clone())
    }

    /// The same choices for an engine.
    pub fn for_engine(&self, texts: &Texts, has_network: bool) -> Settings {
        /// `WebSettings.LOAD_CACHE_ELSE_NETWORK`, `LOAD_NO_CACHE`, `LOAD_CACHE_ONLY`.
        const ELSE_NETWORK: i32 = 1;
        const NO_CACHE: i32 = 2;
        const CACHE_ONLY: i32 = 3;
        let size = |points: i32| points.clamp(1, 72) as u32;
        Settings {
            runs_scripts: self.scripts,
            user_agent: Some(self.agent()),
            usual_agent: Some(self.default_agent.clone()),
            text_zoom: self.text_zoom.max(1) as u32,
            wide_viewport: self.wide,
            overview: self.overview,
            can_zoom: self.can_zoom,
            loads_images: self.loads_images,
            blocks_network_images: self.blocks_images,
            blocks_network: self.blocks_network || !has_network,
            file_access_from_files: self.file_access_from_files,
            universal_access_from_files: self.universal_file_access,
            has_storage: self.storage,
            opens_windows: self.opens_windows,
            can_have_windows: self.windows,
            needs_gesture_for_media: self.needs_gesture_for_media,
            allows_mixed_content: self.mixed == 0,
            cache: match self.cache {
                ELSE_NETWORK => Cache::ElseNetwork,
                NO_CACHE => Cache::Never,
                CACHE_ONLY => Cache::Only,
                _ => Cache::Default,
            },
            encoding: texts.encoding.clone(),
            fonts: texts.fonts.clone(),
            font_size: size(self.font_size),
            fixed_font_size: size(self.fixed_font_size),
            least_font_size: size(self.least_font),
            least_logical_font_size: size(self.least_logical_font),
            third_party_cookies: self.third_party_cookies,
            ..Settings::default()
        }
    }
}
