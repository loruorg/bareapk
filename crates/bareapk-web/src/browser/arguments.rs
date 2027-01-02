//! How the browser is started: its arguments, the list of its fonts and the programs that it may not start.

use std::path::{Path, PathBuf};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use sha2::{Digest, Sha256};

use super::Options;

pub(super) fn arguments(options: &Options, relay: u16) -> Vec<String> {
    const RELAY: &str = "relay.bareapk.invalid";
    // Features of a browser for people that a page in an app does not have, or that talk to the maker of the browser. One of
    // them goes back to the page before when a finger moves to the side. The last ones keep two pages for the list below the
    // address bar ready in each window, in a process of their own.
    const OFF: &str = "--disable-features=IsolateOrigins,site-per-process,Translate,OptimizationHints,MediaRouter,\
        BackForwardCache,DialMediaRouteProvider,AutofillServerCommunication,CertificateTransparencyComponentUpdater,\
        InterestFeedContentSuggestions,GlobalMediaControls,HttpsUpgrades,HttpsFirstBalancedModeAutoEnable,\
        PaintHolding,LocalNetworkAccessChecks,NetworkTimeServiceQuerying,\
        OverscrollHistoryNavigation,AsyncDns,WebUIOmniboxPopup,WebUIOmniboxAimPopup,WebUIOmniboxFullPopup,\
        WebPayments";
    // What a browser for people has and the pages of an app on a phone do not. A page that finds such an object uses it, or
    // it makes one of its own with this name, and the browser refuses that.
    const ABSENT: &str = "--disable-blink-features=ScriptedSpeechSynthesis,Notifications,PushMessaging,SharedWorker,\
        Presentation,RemotePlayback,MediaSession,FileSystemAccessLocal,WebShare,WebUSB,WebHID,Serial,WebBluetooth,\
        EyeDropperAPI,DocumentPictureInPictureAPI,FontAccess,GetDisplayMedia,BackgroundFetch,PeriodicBackgroundSync,\
        InstalledApp,WebAppLaunchQueue,TranslationAPI,AIPromptAPI,AISummarizationAPI,AIWriterAPI,AIRewriterAPI,\
        AutomationControlled,AudioOutputDevices,CaptureController,CaptureHandle,CapturedSurfaceControl,\
        ElementCapture,RegionCapture,ComputePressure,DevicePosture,ViewportSegments,DigitalGoods,FedCm,WebAuth,WebOTP,\
        WebIdentityDigitalCredentials,FencedFrames,Fledge,AdInterestGroupAPI,FileSystem,FileSystemObserver,FileHandling,\
        LanguageDetectionAPI,NavigatorContentUtils,WebXR,GeolocationElement,UserMediaElement,CameraAndMicrophoneElements,\
        MediaStreamTrackWebSpeech,WebSpeechRecognitionContext,ScrollbarColor,ScrollbarWidth";
    // What only the browser of a phone has.
    const PRESENT: &str = "--enable-blink-features=OrientationEvent,NetInfoDownlinkMax";
    const FIXED: [&str; 36] = [
        "--headless=new",
        // Each page has a setting for this, which is obeyed where its requests are looked at.
        "--allow-file-access-from-files",
        "--no-first-run",
        "--no-default-browser-check",
        "--no-startup-window",
        "--no-pings",
        "--disable-auto-reload",
        "--disable-background-networking",
        "--disable-breakpad",
        "--disable-client-side-phishing-detection",
        "--disable-component-extensions-with-background-pages",
        "--disable-component-update",
        "--disable-crash-reporter",
        "--disable-default-apps",
        "--disable-domain-reliability",
        "--disable-extensions",
        "--disable-popup-blocking",
        "--disable-prompt-on-repost",
        "--disable-search-engine-choice-screen",
        "--disable-site-isolation-trials",
        "--disable-sync",
        "--metrics-recording-only",
        "--password-store=basic",
        "--use-mock-keychain",
        "--use-fake-ui-for-media-stream",
        // Every phone has WebGL. Without a graphics card, the browser draws it on the processor. Its process for graphics has
        // a sandbox, so it must not be a part of the main one.
        "--enable-unsafe-swiftshader",
        "--renderer-process-limit=1",
        // It asks its maker for parts and for accounts at each start, whatever the arguments above say. No browser connects to
        // this port.
        "--component-updater=url-source=http://127.0.0.1:9/",
        "--gaia-url=http://127.0.0.1:9/",
        // Everything that does not go through a proxy.
        "--disable-quic",
        "--dns-prefetch-disable",
        "--webrtc-ip-handling-policy=disable_non_proxied_udp",
        // Without this rule, it would connect to the computer itself.
        "--proxy-bypass-list=<-loopback>",
        OFF,
        ABSENT,
        PRESENT,
    ];
    let mut out: Vec<String> = FIXED.iter().map(|s| s.to_string()).collect();
    out.push(format!("--force-device-scale-factor={}", options.density.max(0.5)));
    // The same list for pages, for workers and for the header of each request.
    if let Some(languages) = &options.languages {
        out.push(format!("--accept-lang={languages}"));
    }
    // Its only name is that of the relay, so it asks no server for any other.
    out.push(format!("--proxy-server=http://{RELAY}:{relay}"));
    out.push(format!("--host-resolver-rules=MAP {RELAY} 127.0.0.1:{relay},MAP * ~NOTFOUND"));
    if !options.authorities.is_empty() {
        let hashes = options.authorities.iter().map(|key| BASE64_STANDARD.encode(Sha256::digest(key)));
        let hashes: Vec<String> = hashes.collect();
        out.push(format!("--ignore-certificate-errors-spki-list={}", hashes.join(",")));
    }
    if options.is_without_card {
        out.push("--disable-gpu".into());
    } else if cfg!(target_os = "linux") && has_card() {
        // Without a window, the browser takes the processor on Linux when nobody names another way. A card is many times faster.
        out.push("--use-angle=gl-egl".into());
    }
    // The sandbox of the browser needs rights that a container or a process of the administrator does not have.
    #[cfg(target_os = "linux")]
    {
        // SAFETY: the call has no conditions.
        if unsafe { libc::geteuid() } == 0 {
            out.push("--no-sandbox".into());
        }
    }
    out
}

/// Whether this user can draw with a graphics card of a Linux computer.
fn has_card() -> bool {
    let devices = std::fs::read_dir("/dev/dri").into_iter().flatten().flatten();
    let mut devices = devices.filter(|d| d.file_name().to_string_lossy().starts_with("renderD"));
    devices.any(|d| std::fs::File::options().read(true).write(true).open(d.path()).is_ok())
}

/// A search path whose first programs do nothing. With these names, the browser would start others for a link, and that is
/// for the app to decide.
#[cfg(target_os = "linux")]
pub(super) fn quiet_programs(folder: &Path) -> std::io::Result<std::ffi::OsString> {
    use std::os::unix::fs::PermissionsExt;
    let own = folder.join("bin");
    std::fs::create_dir_all(&own)?;
    for name in ["xdg-open", "xdg-email", "xdg-settings"] {
        let file = own.join(name);
        if !file.exists() {
            std::fs::write(&file, "#!/bin/sh\nexit 1\n")?;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    let old = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::iter::once(own).chain(std::env::split_paths(&old)))
        .map_err(std::io::Error::other)
}

/// Names of families on a phone, as its `fonts.xml` has them, and the fonts behind them.
const FAMILIES: [(&str, &[&str]); 7] = [
    ("Roboto", &["sans-serif", "arial", "helvetica", "tahoma", "verdana", "sans-serif-condensed"]),
    (
        "Noto Serif",
        &[
            "serif",
            "times",
            "times new roman",
            "palatino",
            "georgia",
            "baskerville",
            "goudy",
            "fantasy",
            "ITC Stone Serif",
        ],
    ),
    ("Droid Sans Mono", &["monospace", "sans-serif-monospace", "monaco"]),
    ("Cutive Mono", &["serif-monospace", "courier", "courier new"]),
    ("Dancing Script", &["cursive"]),
    ("Coming Soon", &["casual"]),
    ("Carrois Gothic SC", &["sans-serif-smallcaps"]),
];

/// A list for the font library of Linux. It has the fonts of the platform alone, drawn as a phone draws them: a page looks the
/// same on each computer, and finds none of its fonts.
pub(super) fn font_list(fonts: &Path, folder: &Path) -> Option<PathBuf> {
    const LOOK: &str = "<match target=\"font\"><edit name=\"antialias\" mode=\"assign\"><bool>true</bool></edit>\
        <edit name=\"hinting\" mode=\"assign\"><bool>false</bool></edit>\
        <edit name=\"hintstyle\" mode=\"assign\"><const>hintnone</const></edit>\
        <edit name=\"rgba\" mode=\"assign\"><const>none</const></edit></match>";
    let file = folder.join("fonts.conf");
    let alias = |(family, names): (&str, &[&str])| -> String {
        let one = |name: &&str| {
            format!(
                "<match target=\"pattern\"><test name=\"family\"><string>{name}</string></test>\
                 <edit name=\"family\" mode=\"prepend\" binding=\"strong\"><string>{family}</string></edit></match>"
            )
        };
        names.iter().map(one).collect()
    };
    // It takes a while to read all fonts for the first time, so every profile uses the same list.
    let cache = fonts.with_file_name("fontconfig");
    let cache = std::fs::create_dir_all(&cache).map(|()| format!("<cachedir>{}</cachedir>", cache.display()));
    let text = format!(
        "<?xml version=\"1.0\"?><!DOCTYPE fontconfig SYSTEM \"fonts.dtd\"><fontconfig><dir>{}</dir>{}{}{LOOK}</fontconfig>",
        fonts.display(),
        // Without a place for it, each profile makes its own.
        cache.unwrap_or_default(),
        FAMILIES.map(alias).concat(),
    );
    std::fs::write(&file, text).ok().map(|()| file)
}
