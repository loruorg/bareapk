//! `AssetManager`: values, bags, names and configurations.

use bareapk_apk::res::{AssetManager, Config, Cookie, Selected, Value, kind};
use bareapk_vm::{Env, NativeCode, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;
use std::sync::{Arc, OnceLock, Weak};

use super::apk_assets::Loaded;
use super::{STYLE_LEN, java_cookie, store_value, style_words};
use crate::java;

/// The Rust side of an `AssetManager`.
pub(crate) struct Assets(pub Arc<Mutex<AssetManager>>);

/// All that there are.
#[derive(Default)]
struct Managers(Mutex<Vec<Weak<Mutex<AssetManager>>>>);

fn create(env: &Env) -> A {
    let assets = Arc::new(Mutex::new(AssetManager::new()));
    env.vm().extension::<Managers>().0.lock().push(Arc::downgrade(&assets));
    Peer::new(env, Assets(assets))
}

/// Drops what the managers keep to save time. Those that work at this moment are left out.
pub(crate) fn release_memory(vm: &Vm) {
    let managers = vm.extension::<Managers>();
    let mut all = managers.0.lock();
    all.retain(|manager| manager.strong_count() > 0);
    for manager in all.iter().filter_map(Weak::upgrade) {
        if let Some(mut manager) = manager.try_lock() {
            manager.release_memory();
        }
    }
}

type A = Peer<Assets>;

/// Position of an APK from the number that Java code uses. 0 stands for all.
pub(super) fn cookie(java: i32) -> Option<Cookie> {
    u32::try_from(java).ok()?.checked_sub(1)
}

fn set_apks(env: &Env, assets: A, array: Ref, _forget: bool) -> Result<(), Thrown> {
    let mut apks = Vec::new();
    for apk in env.elements::<Ref>(array)?.iter() {
        let raw = env.field::<i64>(apk, "mNativePtr")?;
        let loaded = Peer::<Loaded>::from_raw(env, raw);
        let loaded = loaded.ok_or_else(|| env.throw_state("an ApkAssets was closed"))?;
        apks.push(loaded.assets.clone());
    }
    assets.0.lock().set_apks(apks);
    Ok(())
}

/// The method has more arguments than a Rust function can bind, so it reads the raw words.
fn set_config(env: &Env, words: &[u32]) -> Result<(), Thrown> {
    let raw = i64::from(words[0]) | i64::from(words[1]) << 32;
    let assets = Peer::<Assets>::from_raw(env, raw);
    let assets = assets.ok_or_else(|| env.throw_state("the AssetManager was destroyed"))?;
    let (mcc, mnc, locale, rest) = (words[2], words[3], Ref::from_offset(words[4]), &words[5..]);
    let [
        orientation,
        touchscreen,
        density,
        keyboard,
        keyboard_hidden,
        navigation,
        screen_width,
        screen_height,
        smallest_width,
        width,
        height,
        screen_layout,
        ui_mode,
        color_mode,
        gender,
        sdk,
        ..,
    ] = *rest
    else {
        return Err(env.throw_argument("too few numbers for a configuration"));
    };
    let mut config = Config::default();
    if let Some(locale) = locale.non_null() {
        config.set_locale(&env.string(locale)?);
    }
    (config.mcc, config.mnc) = (mcc as u16, mnc as u16);
    (config.orientation, config.touchscreen, config.density) =
        (orientation as u8, touchscreen as u8, density as u16);
    (config.keyboard, config.input_flags, config.navigation) =
        (keyboard as u8, keyboard_hidden as u8, navigation as u8);
    (config.screen_width, config.screen_height) = (screen_width as u16, screen_height as u16);
    config.smallest_width_dp = smallest_width as u16;
    (config.width_dp, config.height_dp) = (width as u16, height as u16);
    config.screen_layout = screen_layout as u8;
    // Round screens have their own byte in a table.
    config.screen_layout2 = (screen_layout >> 8 & 3) as u8;
    (config.ui_mode, config.color_mode) = (ui_mode as u8, color_mode as u8);
    (config.grammatical_gender, config.sdk) = (gender as u8, sdk as u16);
    assets.0.lock().set_config(config);
    Ok(())
}

/// Sizes of the bars of the system, by the names that apps use to leave room for them.
const BAR_SIZES: [&str; 9] = [
    "status_bar_height",
    "status_bar_height_default",
    "status_bar_height_landscape",
    "status_bar_height_portrait",
    "navigation_bar_frame_height",
    "navigation_bar_height",
    "navigation_bar_height_landscape",
    "navigation_bar_height_portrait",
    "navigation_bar_width",
];

/// The numbers of [`BAR_SIZES`] on a screen without bars, where these sizes are 0.
#[derive(Default)]
struct NoBars(OnceLock<Vec<u32>>);

fn is_missing_bar(env: &Env, assets: &AssetManager, id: u32) -> bool {
    // Only the platform has them.
    if id >> 24 != 1 {
        return false;
    }
    let find = || match crate::session::of(env.vm()) {
        Some(session) if !session.options.system_bars => {
            BAR_SIZES.iter().filter_map(|name| assets.find(name, "dimen", "android")).collect()
        }
        _ => Vec::new(),
    };
    env.vm().extension::<NoBars>().0.get_or_init(find).contains(&id)
}

fn value(env: &Env, assets: A, id: i32, density: i16, out: Ref, resolve: bool) -> Result<i32, Thrown> {
    let found = {
        let mut assets = assets.0.lock();
        assets.value(id as u32, false, density as u16).and_then(|mut value| {
            if is_missing_bar(env, &assets, id as u32) {
                value.value = Value { kind: kind::DIMENSION, data: 0 };
            }
            let done = !resolve || assets.resolve(&mut value).is_some();
            done.then_some(value)
        })
    };
    found.map_or(Ok(-1), |value| store_value(env, &value, out))
}

/// The values of a bag with their keys, after references were followed. A value whose resource is missing is `None`.
fn bag_values(assets: &Assets, id: i32) -> Option<Vec<(u32, Selected, bool)>> {
    let mut assets = assets.0.lock();
    let bag = assets.bag(id as u32)?;
    let one = |entry: &bareapk_apk::res::BagEntry| {
        let mut value = Selected {
            value: entry.value,
            cookie: Some(entry.cookie),
            flags: bag.flags,
            ..Selected::default()
        };
        let found = assets.resolve(&mut value).is_some();
        (entry.key, value, found)
    };
    Some(bag.entries.iter().map(one).collect())
}

fn bag_value(env: &Env, assets: A, id: i32, key: i32, out: Ref) -> Result<i32, Thrown> {
    let values = bag_values(&assets, id);
    let found = values.into_iter().flatten().find(|(k, _, found)| *k == key as u32 && *found);
    found.map_or(Ok(-1), |(_, value, _)| store_value(env, &value, out))
}

fn numbers(env: &Env, values: Option<Vec<i32>>) -> Result<Ref, Thrown> {
    values.map_or(Ok(Ref::NULL), |v| env.new_array_from(&v))
}

fn style_attributes(env: &Env, assets: A, id: i32) -> Result<Ref, Thrown> {
    let bag = assets.0.lock().bag(id as u32);
    numbers(env, bag.map(|b| b.entries.iter().map(|e| e.key as i32).collect()))
}

fn string_array(env: &Env, assets: A, id: i32) -> Result<Ref, Thrown> {
    let Some(values) = bag_values(&assets, id) else { return Ok(Ref::NULL) };
    let texts: Vec<Option<String>> = {
        let assets = assets.0.lock();
        values.iter().map(|(_, value, found)| if *found { assets.text(value) } else { None }).collect()
    };
    java::array(env, "java/lang/String", texts, |text| java::text(env, text.as_deref()))
}

/// The APK and the place in its pool for each text.
fn string_array_info(env: &Env, assets: A, id: i32) -> Result<Ref, Thrown> {
    let one = |(_, value, found): (u32, Selected, bool)| {
        let is_text = found && value.value.kind == kind::STRING;
        if is_text { [java_cookie(&value, -1), value.value.data as i32] } else { [-1, -1] }
    };
    numbers(env, bag_values(&assets, id).map(|values| values.into_iter().flat_map(one).collect()))
}

fn int_array(env: &Env, assets: A, id: i32) -> Result<Ref, Thrown> {
    let one = |(_, value, found): (u32, Selected, bool)| {
        if found && value.value.is_int() { value.value.data as i32 } else { 0 }
    };
    numbers(env, bag_values(&assets, id).map(|values| values.into_iter().map(one).collect()))
}

fn array_size(_: &Env, assets: A, id: i32) -> i32 {
    assets.0.lock().bag(id as u32).map_or(-1, |bag| bag.entries.len() as i32)
}

fn array(env: &Env, assets: A, id: i32, out: Ref) -> Result<i32, Thrown> {
    let Some(values) = bag_values(&assets, id).filter(|v| v.iter().all(|(_, _, found)| *found)) else {
        return Ok(-1);
    };
    let out = env.elements::<i32>(out)?;
    if out.len() < values.len() * STYLE_LEN {
        return Err(env.throw_argument("Input array is not large enough"));
    }
    for (n, (_, mut value, _)) in values.iter().copied().enumerate() {
        if value.value == Value::reference(0) {
            value.value = Value::default();
        }
        // The last word is the source of a style, which an array does not have.
        let words = style_words(&bareapk_apk::res::Styled { selected: value, source: 0 });
        out.write(n * STYLE_LEN, &words[..STYLE_LEN - 1]);
    }
    Ok(values.len() as i32)
}

fn find(_: &Env, assets: A, name: String, kind: Option<String>, package: Option<String>) -> i32 {
    let found = assets.0.lock().find(&name, &kind.unwrap_or_default(), &package.unwrap_or_default());
    found.unwrap_or(0) as i32
}

fn name(assets: &Assets, id: i32) -> Option<bareapk_apk::res::ResourceName> {
    assets.0.lock().name(id as u32)
}

fn packages(env: &Env, assets: A, _overlays: bool, _loaders: bool) -> Result<Ref, Thrown> {
    let packages: Vec<(u8, String)> =
        assets.0.lock().packages().into_iter().map(|(id, name)| (id, name.to_owned())).collect();
    let map = env.new_object("android/util/SparseArray", "()V", ())?;
    for (id, name) in packages {
        let name = env.new_string(&name)?;
        env.call::<()>(map, "put", "(ILjava/lang/Object;)V", (i32::from(id), name))?;
    }
    Ok(map)
}

fn locales(env: &Env, assets: A, without_system: bool) -> Result<Ref, Thrown> {
    let locales: Vec<String> = assets.0.lock().locales(without_system, true).into_iter().collect();
    env.new_string_array(&locales)
}

/// `Configuration` objects with the parts that matter for sizes.
fn size_configs(env: &Env, assets: &Assets, with_ui_mode: bool) -> Result<Ref, Thrown> {
    let configs = assets.0.lock().configs(true, false);
    java::array(env, "android/content/res/Configuration", configs, |config| {
        let object = env.new_object("android/content/res/Configuration", "()V", ())?;
        env.set_field(object, "smallestScreenWidthDp", i32::from(config.smallest_width_dp))?;
        env.set_field(object, "screenWidthDp", i32::from(config.width_dp))?;
        env.set_field(object, "screenHeightDp", i32::from(config.height_dp))?;
        env.set_field(object, "screenLayout", i32::from(config.screen_layout))?;
        if with_ui_mode {
            env.set_field(object, "uiMode", i32::from(config.ui_mode))?;
        }
        Ok(object)
    })
}

pub(super) fn register(reg: &mut Registry) {
    const CLASS: &str = "android/content/res/AssetManager";
    reg.class(CLASS)
        .method("nativeCreate", "()J", create)
        .method("nativeDestroy", "(J)V", |_: &Env, assets: A| assets.free())
        .method("nativeSetApkAssets", "(J[Landroid/content/res/ApkAssets;Z)V", set_apks)
        .method("nativeGetAssignedPackageIdentifiers", "(JZZ)Landroid/util/SparseArray;", packages)
        .method("nativeContainsAllocatedTable", "(J)Z", |_: &Env, _: A| false)
        .method("nativeGetResourceValue", "(JISLandroid/util/TypedValue;Z)I", value)
        .method("nativeGetResourceBagValue", "(JIILandroid/util/TypedValue;)I", bag_value)
        .method("nativeGetStyleAttributes", "(JI)[I", style_attributes)
        .method("nativeGetResourceStringArray", "(JI)[Ljava/lang/String;", string_array)
        .method("nativeGetResourceStringArrayInfo", "(JI)[I", string_array_info)
        .method("nativeGetResourceIntArray", "(JI)[I", int_array)
        .method("nativeGetResourceArraySize", "(JI)I", array_size)
        .method("nativeGetResourceArray", "(JI[I)I", array)
        .method("nativeGetParentThemeIdentifier", "(JI)I", |_: &Env, assets: A, id: i32| {
            assets.0.lock().parent(id as u32).unwrap_or(0) as i32
        })
        .method(
            "nativeGetResourceIdentifier",
            "(JLjava/lang/String;Ljava/lang/String;Ljava/lang/String;)I",
            find,
        )
        .method("nativeGetResourceName", "(JI)Ljava/lang/String;", |_: &Env, assets: A, id: i32| {
            name(&assets, id).map(|n| n.to_string())
        })
        .method("nativeGetResourcePackageName", "(JI)Ljava/lang/String;", |_: &Env, assets: A, id: i32| {
            name(&assets, id).map(|n| n.package)
        })
        .method("nativeGetResourceTypeName", "(JI)Ljava/lang/String;", |_: &Env, assets: A, id: i32| {
            name(&assets, id).map(|n| n.kind)
        })
        .method("nativeGetResourceEntryName", "(JI)Ljava/lang/String;", |_: &Env, assets: A, id: i32| {
            name(&assets, id).map(|n| n.entry)
        })
        .method("nativeSetResourceResolutionLoggingEnabled", "(JZ)V", |_: &Env, _: A, _: bool| {})
        .method("nativeGetLastResourceResolution", "(J)Ljava/lang/String;", |_: &Env, _: A| "")
        .method("nativeGetLocales", "(JZ)[Ljava/lang/String;", locales)
        .method(
            "nativeGetSizeConfigurations",
            "(J)[Landroid/content/res/Configuration;",
            |env: &Env, a: A| size_configs(env, &a, false),
        )
        .method(
            "nativeGetSizeAndUiModeConfigurations",
            "(J)[Landroid/content/res/Configuration;",
            |env: &Env, a: A| size_configs(env, &a, true),
        )
        .method(
            "nativeGetOverlayableMap",
            "(JLjava/lang/String;)Ljava/util/Map;",
            |_: &Env, _: A, _: String| Ref::NULL,
        )
        .method(
            "nativeGetOverlayablesToString",
            "(JLjava/lang/String;)Ljava/lang/String;",
            |_: &Env, _: A, _: String| "",
        )
        .method("getGlobalAssetCount", "()I", |_: &Env| 0)
        .method("getGlobalAssetManagerCount", "()I", |_: &Env| 0)
        .method("getAssetAllocations", "()Ljava/lang/String;", |_: &Env| "");
    reg.class(CLASS).raw(
        "nativeSetConfiguration",
        "(JIILjava/lang/String;IIIIIIIIIIIIIIII)V",
        NativeCode::raw(|env, _, words| set_config(env, words).map(|()| 0)),
    );
}

#[allow(dead_code)] // The natives of the fonts call it.
/// The assets behind an `AssetManager` object.
pub(crate) fn of_object(env: &Env, assets: Ref) -> Result<Peer<Assets>, Thrown> {
    let raw = env.field::<i64>(assets, "mObject")?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("the AssetManager was destroyed"))
}
