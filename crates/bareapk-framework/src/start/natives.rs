//! The natives of the framework that static initializers may call while a start image is made, see
//! [`ahead`](bareapk_vm::ClassNatives::ahead). [`survey_start_image`](crate::survey_start_image) finds those that are missing
//! here.

use bareapk_vm::Registry;

/// Natives that make or change objects of the host. Fonts of the platform are opened when a text needs them, so to repeat
/// these calls takes little time.
const AGAIN: &[(&str, &[&str])] = &[
    ("android/graphics/ColorSpace$Rgb", &["nativeCreate"]),
    ("android/graphics/Matrix", &["nCreate"]),
    ("android/graphics/Path", &["nInit", "nMoveTo", "nCubicTo"]),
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
    ("android/os/Binder", &["getNativeBBinderHolder"]),
];

/// Natives that only read objects of the host, or give numbers that are always the same.
const SOME: &[(&str, &[&str])] = &[
    ("android/content/res/AssetManager", &["nativeGetThemeFreeFunction"]),
    ("android/graphics/Canvas", &["nGetNativeFinalizer"]),
    ("android/graphics/ColorFilter", &["nativeGetFinalizer"]),
    ("android/graphics/ColorSpace$Rgb", &["nativeGetNativeFinalizer"]),
    ("android/graphics/Gainmap", &["nGetFinalizer"]),
    ("android/graphics/HardwareBufferRenderer", &["nGetFinalizer"]),
    ("android/graphics/HardwareRenderer", &["isWebViewOverlaysEnabled"]),
    ("android/graphics/Matrix", &["nGetNativeFinalizer"]),
    ("android/graphics/Mesh", &["nativeGetFinalizer"]),
    ("android/graphics/MeshSpecification", &["nativeGetFinalizer"]),
    ("android/graphics/Paint", &["nGetNativeFinalizer"]),
    ("android/graphics/Path", &["nApproximate", "nGetFinalizer"]),
    ("android/graphics/RenderNode", &["nGetNativeFinalizer"]),
    ("android/graphics/RuntimeShader", &["nativeGetFinalizer"]),
    ("android/graphics/Shader", &["nativeGetFinalizer"]),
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
    ("android/graphics/text/LineBreaker", &["nGetReleaseFunc", "nGetReleaseResultFunc"]),
    ("android/graphics/text/MeasuredText", &["nGetReleaseFunc"]),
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
    ("android/hardware/SyncFence", &["nGetDestructor"]),
    ("android/os/Binder", &["getNativeFinalizer"]),
    ("android/os/SystemProperties", &["digestOf"]),
    // No session sets a property for the level of a tag.
    ("android/util/Log", &["isLoggable", "logger_entry_max_payload_native", "println_native"]),
    ("android/view/DisplayEventReceiver", &["nativeGetDisplayEventReceiverFinalizer"]),
    ("android/view/InputChannel", &["nativeGetFinalizer"]),
    (
        "android/view/SurfaceControl",
        &["nativeGetNativeSurfaceControlFinalizer", "nativeGetNativeTransactionFinalizer"],
    ),
];

/// The properties that differ between the sessions of a platform. [`launch::properties`](crate::launch::properties) sets them.
pub(super) const OF_SESSION: &[&str] = &["persist.sys.locale", "persist.sys.timezone", "ro.sf.lcd_density"];

pub(super) fn register(reg: &mut Registry) {
    for (class, names) in AGAIN {
        reg.class(class).ahead_again(names);
    }
    for (class, names) in SOME {
        reg.class(class).ahead(names);
    }
    // The language of the user only says which fonts are opened early, and here they are opened late.
    reg.class("android/graphics/Typeface").starts_aside();
    let get = ["native_get", "native_get_int", "native_get_long", "native_get_boolean"];
    reg.class("android/os/SystemProperties").ahead_if(&get, |env, args| {
        let name = env.text_of_argument(args, 0)?;
        OF_SESSION.contains(&name.as_str()).then(|| format!("the property {name}"))
    });
}
