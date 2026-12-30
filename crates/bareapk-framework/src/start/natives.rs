//! The natives of the framework that static initializers may call while a start image is made, see
//! [`ahead`](bareapk_vm::ClassNatives::ahead).

use bareapk_vm::Registry;

/// Natives that make or change objects of the host. Fonts of the platform are opened when a text needs them, so to repeat
/// these calls takes little time.
const AGAIN: &[(&str, &[&str])] = &[
    ("android/graphics/fonts/Font$Builder", &["nInitBuilder", "nAddAxis", "nBuild", "nClone"]),
    ("android/graphics/fonts/Font", &["nCloneFont"]),
    ("android/graphics/fonts/FontFamily$Builder", &["nInitBuilder", "nAddFont", "nBuild"]),
    ("android/graphics/fonts/FontFamily", &["nGetFont"]),
    (
        "android/graphics/Typeface",
        &[
            "nativeCreateFromTypeface",
            "nativeCreateFromTypefaceWithExactStyle",
            "nativeCreateWeightAlias",
            "nativeCreateFromArray",
            "nativeSetDefault",
        ],
    ),
];

/// Natives that only read objects of the host, or give numbers that are always the same.
const SOME: &[(&str, &[&str])] = &[
    (
        "android/graphics/fonts/Font",
        &[
            "nGetReleaseNativeFont",
            "nGetPackedStyle",
            "nGetFontPath",
            "nGetIndex",
            "nGetLocaleList",
            "nGetAxisCount",
            "nGetAxisInfo",
        ],
    ),
    ("android/graphics/fonts/FontFamily$Builder", &["nGetReleaseNativeFamily"]),
    ("android/graphics/fonts/FontFamily", &["nGetFontSize", "nGetLangTags", "nGetVariant"]),
    (
        "android/graphics/Typeface",
        &[
            "nativeGetReleaseFunc",
            "nativeGetStyle",
            "nativeGetWeight",
            "nativeForceSetStaticFinalField",
            "nativeWarmUpCache",
            "nativeAddFontCollections",
            "nativeRegisterGenericFamily",
            "nativeRegisterLocaleList",
        ],
    ),
];

pub(super) fn register(reg: &mut Registry) {
    for (class, names) in AGAIN {
        reg.class(class).ahead_again(names);
    }
    for (class, names) in SOME {
        reg.class(class).ahead(names);
    }
    let get = ["native_get", "native_get_int", "native_get_long", "native_get_boolean"];
    reg.class("android/os/SystemProperties").ahead_if(&get, |env, args| {
        let name = env.text_of_argument(args, 0)?;
        (name.starts_with("persist.") || name == "ro.sf.lcd_density").then(|| format!("the property {name}"))
    });
}
