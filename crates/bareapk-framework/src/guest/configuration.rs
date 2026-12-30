//! `AConfiguration`: the settings that choose among resources.

use std::sync::Arc;

use bareapk_apk::res::Config;
use bareapk_native::{Thread, user};
use bareapk_vm::Peer;
use parking_lot::Mutex;

use super::{Answer, Guest, Library};
use crate::natives::content::asset_manager::Assets;

pub(super) struct Configuration(Mutex<Config>);

fn get(g: &Guest, t: &Thread, f: impl FnOnce(&Config) -> u32) -> Answer {
    Ok(g.configurations.get(t.argument(0)).map_or(0, |c| f(&c.0.lock())).into())
}

fn set(g: &Guest, t: &Thread, f: impl FnOnce(&mut Config, u32)) -> Answer {
    if let Some(c) = g.configurations.get(t.argument(0)) {
        f(&mut c.0.lock(), t.argument(1) as u32);
    }
    Ok(0)
}

/// Bits of a number from `at` on.
fn part(v: u8, at: u32, bits: u32) -> u32 {
    u32::from(v) >> at & ((1 << bits) - 1)
}

fn put(v: &mut u8, at: u32, bits: u32, new: u32) {
    let mask = ((1u32 << bits) - 1) << at;
    *v = (u32::from(*v) & !mask | new << at & mask) as u8;
}

/// Two letters without a zero at the end.
fn write_code(t: &Thread, code: &str) -> Answer {
    let mut out = [0; 2];
    for (to, from) in out.iter_mut().zip(code.bytes()) {
        *to = from;
    }
    let _ = user::write(t.argument(1), out);
    Ok(0)
}

fn read_code(t: &Thread) -> String {
    let code: [u8; 2] = user::read(t.argument(1)).unwrap_or_default();
    code.iter().filter(|c| c.is_ascii_alphabetic()).map(|c| char::from(*c)).collect()
}

fn set_code(g: &Guest, t: &Thread, is_country: bool) -> Answer {
    let code = read_code(t);
    if let Some(c) = g.configurations.get(t.argument(0)) {
        let mut c = c.0.lock();
        let (language, country) = if is_country { (c.language(), code) } else { (code, c.region()) };
        let tag = if country.is_empty() { language } else { format!("{language}-{country}") };
        c.set_locale(&tag);
    }
    Ok(0)
}

fn from_assets(g: &Guest, t: &mut Thread) -> Answer {
    let assets = g.vm().and_then(|vm| Peer::<Assets>::from_raw_in(&vm, g.number_of(t, t.argument(1))));
    if let (Some(c), Some(assets)) = (g.configurations.get(t.argument(0)), assets) {
        *c.0.lock() = *assets.0.lock().config();
    }
    Ok(0)
}

fn copy(g: &Guest, t: &mut Thread) -> Answer {
    if let (Some(to), Some(from)) = (g.configurations.get(t.argument(0)), g.configurations.get(t.argument(1)))
    {
        let from = *from.0.lock();
        *to.0.lock() = from;
    }
    Ok(0)
}

fn other(g: &Guest, t: &Thread, i: usize) -> Option<Config> {
    g.configurations.get(t.argument(i)).map(|c| *c.0.lock())
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("AConfiguration_new", |g, _| Ok(g.configurations.lend(Arc::new(Configuration(Mutex::default()))))),
        ("AConfiguration_delete", |g, t| Ok(g.configurations.release(t.argument(0)) as u64)),
        ("AConfiguration_fromAssetManager", from_assets),
        ("AConfiguration_copy", copy),
        ("AConfiguration_diff", |g, t| {
            Ok(other(g, t, 0).zip(other(g, t, 1)).map_or(0, |(a, b)| a.diff(&b)).into())
        }),
        ("AConfiguration_match", |g, t| {
            Ok(other(g, t, 0).zip(other(g, t, 1)).is_some_and(|(a, b)| a.matches(&b)) as u64)
        }),
        ("AConfiguration_isBetterThan", |g, t| {
            let (Some(base), Some(test)) = (other(g, t, 0), other(g, t, 1)) else { return Ok(0) };
            let requested = other(g, t, 2).unwrap_or_default();
            Ok(test.is_better_than(&base, &requested) as u64)
        }),
        ("AConfiguration_getMcc", |g, t| get(g, t, |c| c.mcc.into())),
        ("AConfiguration_setMcc", |g, t| set(g, t, |c, v| c.mcc = v as u16)),
        // 0xffff is the code for a network whose number is zero.
        ("AConfiguration_getMnc", |g, t| get(g, t, |c| if c.mnc == 0xffff { 0 } else { c.mnc.into() })),
        ("AConfiguration_setMnc", |g, t| set(g, t, |c, v| c.mnc = v as u16)),
        ("AConfiguration_getLanguage", |g, t| {
            let code = other(g, t, 0).unwrap_or_default().language();
            write_code(t, &code)
        }),
        ("AConfiguration_setLanguage", |g, t| set_code(g, t, false)),
        ("AConfiguration_getCountry", |g, t| {
            let code = other(g, t, 0).unwrap_or_default().region();
            write_code(t, &code)
        }),
        ("AConfiguration_setCountry", |g, t| set_code(g, t, true)),
        ("AConfiguration_getOrientation", |g, t| get(g, t, |c| c.orientation.into())),
        ("AConfiguration_setOrientation", |g, t| set(g, t, |c, v| c.orientation = v as u8)),
        ("AConfiguration_getTouchscreen", |g, t| get(g, t, |c| c.touchscreen.into())),
        ("AConfiguration_setTouchscreen", |g, t| set(g, t, |c, v| c.touchscreen = v as u8)),
        ("AConfiguration_getDensity", |g, t| get(g, t, |c| c.density.into())),
        ("AConfiguration_setDensity", |g, t| set(g, t, |c, v| c.density = v as u16)),
        ("AConfiguration_getKeyboard", |g, t| get(g, t, |c| c.keyboard.into())),
        ("AConfiguration_setKeyboard", |g, t| set(g, t, |c, v| c.keyboard = v as u8)),
        ("AConfiguration_getNavigation", |g, t| get(g, t, |c| c.navigation.into())),
        ("AConfiguration_setNavigation", |g, t| set(g, t, |c, v| c.navigation = v as u8)),
        ("AConfiguration_getKeysHidden", |g, t| get(g, t, |c| part(c.input_flags, 0, 2))),
        ("AConfiguration_setKeysHidden", |g, t| set(g, t, |c, v| put(&mut c.input_flags, 0, 2, v))),
        ("AConfiguration_getNavHidden", |g, t| get(g, t, |c| part(c.input_flags, 2, 2))),
        ("AConfiguration_setNavHidden", |g, t| set(g, t, |c, v| put(&mut c.input_flags, 2, 2, v))),
        ("AConfiguration_getSdkVersion", |g, t| get(g, t, |c| c.sdk.into())),
        ("AConfiguration_setSdkVersion", |g, t| set(g, t, |c, v| c.sdk = v as u16)),
        ("AConfiguration_getScreenSize", |g, t| get(g, t, |c| part(c.screen_layout, 0, 4))),
        ("AConfiguration_setScreenSize", |g, t| set(g, t, |c, v| put(&mut c.screen_layout, 0, 4, v))),
        ("AConfiguration_getScreenLong", |g, t| get(g, t, |c| part(c.screen_layout, 4, 2))),
        ("AConfiguration_setScreenLong", |g, t| set(g, t, |c, v| put(&mut c.screen_layout, 4, 2, v))),
        ("AConfiguration_getLayoutDirection", |g, t| get(g, t, |c| part(c.screen_layout, 6, 2))),
        ("AConfiguration_setLayoutDirection", |g, t| set(g, t, |c, v| put(&mut c.screen_layout, 6, 2, v))),
        ("AConfiguration_getScreenRound", |g, t| get(g, t, |c| part(c.screen_layout2, 0, 2))),
        ("AConfiguration_getUiModeType", |g, t| get(g, t, |c| part(c.ui_mode, 0, 4))),
        ("AConfiguration_setUiModeType", |g, t| set(g, t, |c, v| put(&mut c.ui_mode, 0, 4, v))),
        ("AConfiguration_getUiModeNight", |g, t| get(g, t, |c| part(c.ui_mode, 4, 2))),
        ("AConfiguration_setUiModeNight", |g, t| set(g, t, |c, v| put(&mut c.ui_mode, 4, 2, v))),
        ("AConfiguration_getScreenWidthDp", |g, t| get(g, t, |c| c.width_dp.into())),
        ("AConfiguration_setScreenWidthDp", |g, t| set(g, t, |c, v| c.width_dp = v as u16)),
        ("AConfiguration_getScreenHeightDp", |g, t| get(g, t, |c| c.height_dp.into())),
        ("AConfiguration_setScreenHeightDp", |g, t| set(g, t, |c, v| c.height_dp = v as u16)),
        ("AConfiguration_getSmallestScreenWidthDp", |g, t| get(g, t, |c| c.smallest_width_dp.into())),
        ("AConfiguration_setSmallestScreenWidthDp", |g, t| set(g, t, |c, v| c.smallest_width_dp = v as u16)),
        ("AConfiguration_getGrammaticalGender", |g, t| get(g, t, |c| c.grammatical_gender.into())),
        ("AConfiguration_setGrammaticalGender", |g, t| set(g, t, |c, v| c.grammatical_gender = v as u8)),
    ])
}
