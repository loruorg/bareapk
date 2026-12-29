use super::*;

/// A configuration from a folder name, for tests only: locale, `sw`, `w`, `h`, size, orientation, night, density, version.
fn config(name: &str) -> Config {
    let mut c = Config::default();
    for part in name.split('-').filter(|p| !p.is_empty()) {
        let number =
            |before: &str, after: &str| part.strip_prefix(before)?.strip_suffix(after)?.parse::<u16>().ok();
        if let Some(n) = number("sw", "dp") {
            c.smallest_width_dp = n;
        } else if let Some(n) = number("w", "dp") {
            c.width_dp = n;
        } else if let Some(n) = number("h", "dp") {
            c.height_dp = n;
        } else if let Some(n) = number("v", "") {
            c.sdk = n;
        } else if let Some(n) = number("mcc", "") {
            c.mcc = n;
        } else {
            match part {
                "small" => c.screen_layout |= 1,
                "normal" => c.screen_layout |= 2,
                "large" => c.screen_layout |= 3,
                "long" => c.screen_layout |= 0x20,
                "ldltr" => c.screen_layout |= 0x40,
                "ldrtl" => c.screen_layout |= 0x80,
                "port" => c.orientation = 1,
                "land" => c.orientation = 2,
                "notnight" => c.ui_mode |= 0x10,
                "night" => c.ui_mode |= 0x20,
                "mdpi" => c.density = 160,
                "hdpi" => c.density = 240,
                "xhdpi" => c.density = 320,
                "xxhdpi" => c.density = 480,
                "xxxhdpi" => c.density = 640,
                "nodpi" => c.density = density::NONE,
                "anydpi" => c.density = density::ANY,
                "finger" => c.touchscreen = 3,
                other => locale(&mut c, &other.replace('_', "-")),
            }
        }
    }
    c
}

/// Sets a locale as a table has it: without a computed script.
fn locale(c: &mut Config, tag: &str) {
    c.set_locale(tag);
    if c.script_was_computed {
        (c.script, c.script_was_computed) = ([0; 4], false);
    }
}

fn device(tag: &str, rest: &str) -> Config {
    let mut c = config(rest);
    c.set_locale(tag);
    c
}

/// The best of some configurations, chosen as the asset manager does it.
fn best<'a>(names: &[&'a str], device: &Config) -> &'a str {
    let mut best: Option<(&str, Config)> = None;
    for name in names {
        let c = config(name);
        if c.matches(device) && best.is_none_or(|(_, b)| c.is_better_than(&b, device)) {
            best = Some((name, c));
        }
    }
    best.map_or("nothing", |(name, _)| name)
}

#[test]
fn densities() {
    let all = ["", "mdpi", "hdpi", "xhdpi", "xxhdpi"];
    assert_eq!(best(&all, &config("hdpi")), "hdpi");
    assert_eq!(best(&all, &device("", "xxxhdpi")), "xxhdpi");
    let phone = Config { density: 420, ..Config::default() };
    assert_eq!(best(&all, &phone), "xxhdpi");
    assert_eq!(best(&["mdpi", "xhdpi"], &config("hdpi")), "xhdpi");
    assert_eq!(best(&["xhdpi", "anydpi", "hdpi"], &config("hdpi")), "anydpi");
    assert_eq!(best(&["anydpi-v26", "xxhdpi"], &config("xxhdpi-v25")), "xxhdpi");
}

#[test]
fn sizes() {
    let tablet = config("sw800dp-w1280dp-h800dp-large-long-land-hdpi-v34");
    assert_eq!(best(&["", "sw600dp", "sw720dp", "sw900dp"], &tablet), "sw720dp");
    assert_eq!(best(&["w600dp", "w1000dp", "w1300dp"], &tablet), "w1000dp");
    assert_eq!(best(&["", "land", "port"], &tablet), "land");
    assert_eq!(best(&["", "normal", "large"], &tablet), "large");
    assert_eq!(best(&["small", ""], &tablet), "");
    assert_eq!(best(&["", "normal"], &tablet), "normal");
    assert_eq!(best(&["v21", "v29", "v35", ""], &tablet), "v29");
    // Smallest width comes before orientation.
    assert_eq!(best(&["land", "sw600dp"], &tablet), "sw600dp");
}

#[test]
fn locales() {
    let all = ["", "de", "en-GB", "en-001", "es", "es-419", "pt", "pt-PT", "zh-CN", "zh-TW", "sr", "sr-Latn"];
    let names: Vec<String> = all.iter().map(|n| n.replace('-', "_")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let find = |tag: &str| best(&names, &device(tag, ""));
    assert_eq!(find("de-AT"), "de");
    assert_eq!(find("fr-FR"), "");
    assert_eq!(find("en-US"), "");
    assert_eq!(find("en-AU"), "en_001");
    assert_eq!(find("en-GB"), "en_GB");
    assert_eq!(find("es-AR"), "es_419");
    assert_eq!(find("es-ES"), "es");
    assert_eq!(find("pt-BR"), "pt");
    assert_eq!(find("pt-AO"), "pt_PT");
    assert_eq!(find("zh-HK"), "zh_TW");
    assert_eq!(find("zh-SG"), "zh_CN");
    assert_eq!(find("sr-RS"), "sr");
    assert_eq!(find("sr-Latn-RS"), "sr_Latn");
    // Filipino and Tagalog are one language, and the exact code is better.
    assert_eq!(best(&["tl"], &device("fil-PH", "")), "tl");
    assert_eq!(best(&["tl", "fil"], &device("fil-PH", "")), "fil");
}

#[test]
fn directions_and_night() {
    let phone = device("ar-EG", "ldrtl-night-v34");
    assert_eq!(best(&["", "ldrtl", "ldltr"], &phone), "ldrtl");
    assert_eq!(best(&["", "night", "notnight"], &phone), "night");
    // The locale is more important than anything that follows it.
    assert_eq!(best(&["night", "ar"], &phone), "ar");
}

#[test]
fn names() {
    for name in
        ["", "mcc310-de-rAT-sw600dp-large-land-night-xhdpi-finger-v21", "ldrtl-w600dp-h900dp-anydpi-v26"]
    {
        assert_eq!(config(&name.replace("de-rAT", "de_AT")).to_string(), name);
    }
    for (tag, folder) in [
        ("fil", "fil"),
        ("es-419", "es-r419"),
        ("sr-Latn-RS", "b+sr+Latn+RS"),
        ("en-US-posix", "b+en+US+posix"),
        ("ar-EG-u-nu-latn", "b+ar+EG+u+nu+latn"),
    ] {
        let mut c = Config::default();
        c.set_locale(tag);
        assert_eq!(c.to_string(), folder);
        assert_eq!(c.locale_tag(false), tag);
    }
    let mut c = Config::default();
    c.set_locale("tl-PH");
    assert_eq!((c.locale_tag(true), c.locale_tag(false)), ("fil-PH".into(), "tl-PH".into()));
}

#[test]
fn differences() {
    let (a, b) = (config("de-land-xhdpi"), config("fr-port-xhdpi"));
    assert_eq!(a.diff(&b), change::LOCALE | change::ORIENTATION);
    assert_eq!(a.diff(&a), 0);
    assert_eq!(config("ldrtl").diff(&config("large")), change::LAYOUT_DIRECTION | change::SCREEN_LAYOUT);
    assert_ne!(a.cmp(&b), Ordering::Equal);
    assert!(config("de-land").is_more_specific_than(&config("de")));
    assert!(!config("land").is_more_specific_than(&config("de")));
}
