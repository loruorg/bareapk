//! `android.view.KeyCharacterMap` and the names of keys.

mod map;
mod names;

use std::sync::Arc;

use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

pub(crate) use map::KeyMap;

use super::input::{self, Key};
use crate::raw::nothing;

const CLASS: &str = "android/view/KeyCharacterMap";
/// `KeyEvent.FLAG_FROM_SYSTEM` is not set on strokes that an app asks for.
const NO_FLAGS: i32 = 0;

#[derive(Default)]
struct Virtual(std::sync::OnceLock<Arc<KeyMap>>);

/// The map of the virtual keyboard, which is the only one: keys of the host arrive as codes of Android.
pub(crate) fn virtual_map(env: &Env) -> Arc<KeyMap> {
    let shared = env.vm().extension::<Virtual>();
    if let Some(known) = shared.0.get() {
        return known.clone();
    }
    // Read before the slot is taken: a thread that waits for a slot holds a collection up.
    let path = env.vm().image().join("input/keychars/Virtual.kcm");
    let text = env.blocking(|| std::fs::read_to_string(path).unwrap_or_default());
    shared.0.get_or_init(|| Arc::new(KeyMap::parse(&text))).clone()
}

/// A `KeyCharacterMap` object.
pub(crate) fn object(env: &Env, map: Arc<KeyMap>) -> Result<Ref, Thrown> {
    env.new_object(CLASS, "(J)V", (Peer::new(env, map).raw(),))
}

type Map = Peer<Arc<KeyMap>>;

fn events(env: &Env, map: Map, text: Ref) -> Result<Ref, Thrown> {
    let units = env.elements::<u16>(text)?;
    let mut all = vec![0u16; units.len()];
    units.read(0, &mut all);
    let Some(strokes) = map.strokes(&all) else { return Ok(Ref::NULL) };
    let now = env.vm().os().monotonic_nanos() / 1_000_000;
    let out = env.ref_vec();
    for stroke in strokes {
        let key = Key {
            action: i32::from(!stroke.down),
            code: stroke.code,
            meta: stroke.meta,
            repeat: 0,
            down_time: now,
            event_time: now,
        };
        out.push(input::key_object(env, &key, NO_FLAGS)?);
    }
    out.to_array(env.find_class("android/view/KeyEvent")?)
}

fn fallback(env: &Env, map: Map, code: i32, meta: i32, out: Ref) -> Result<bool, Thrown> {
    let Some((code, meta)) = map.fallback(code, meta) else { return Ok(false) };
    env.set_field(out, "keyCode", code)?;
    env.set_field(out, "metaState", meta)?;
    Ok(true)
}

fn best(env: &Env, map: Map, code: i32, wanted: Ref, meta: i32) -> Result<u16, Thrown> {
    let units = env.elements::<u16>(wanted)?;
    let mut all = vec![0u16; units.len()];
    units.read(0, &mut all);
    Ok(map.best(code, &all, meta))
}

/// Parcels carry only whether there is a map, because there is one.
fn from_parcel(env: &Env, parcel: Ref) -> Result<Peer<Arc<KeyMap>>, Thrown> {
    let _: i32 = env.call(parcel, "readInt", "()I", ())?;
    Ok(Peer::new(env, virtual_map(env)))
}

fn to_parcel(env: &Env, _map: Map, parcel: Ref) -> Result<(), Thrown> {
    env.call(parcel, "writeInt", "(I)V", (1,))
}

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method("nativeGetCharacter", "(JII)C", |_: &Env, m: Map, code: i32, meta: i32| {
            m.character(code, meta)
        })
        .method("nativeGetNumber", "(JI)C", |_: &Env, m: Map, code: i32| m.number(code))
        .method("nativeGetDisplayLabel", "(JI)C", |_: &Env, m: Map, code: i32| m.label(code))
        .method("nativeGetKeyboardType", "(J)I", |_: &Env, m: Map| m.kind)
        .method("nativeGetMatch", "(JI[CI)C", best)
        .method("nativeGetFallbackAction", "(JIILandroid/view/KeyCharacterMap$FallbackAction;)Z", fallback)
        .method("nativeGetEvents", "(J[C)[Landroid/view/KeyEvent;", events)
        .method("nativeEquals", "(JJ)Z", |_: &Env, a: Map, b: Map| **a == **b)
        .method(
            "nativeObtainEmptyKeyCharacterMap",
            "(I)Landroid/view/KeyCharacterMap;",
            |env: &Env, _: i32| object(env, Arc::default()),
        )
        .method("nativeReadFromParcel", "(Landroid/os/Parcel;)J", from_parcel)
        .method("nativeWriteToParcel", "(JLandroid/os/Parcel;)V", to_parcel)
        .method("nativeDispose", "(J)V", |_: &Env, map: Map| map.free());
    reg.class("android/view/KeyEvent")
        .method("nativeKeyCodeToString", "(I)Ljava/lang/String;", |_: &Env, code: i32| {
            map::name_of(code).map(str::to_owned)
        })
        .method("nativeKeyCodeFromString", "(Ljava/lang/String;)I", |_: &Env, name: String| {
            // `KEYCODE_UNKNOWN`.
            map::code_of(&name).unwrap_or(0)
        });
    // Windows of the system are not shown to apps.
    nothing(
        reg,
        "android/window/WindowInfosListener",
        &[("nativeRegister", "(J)Landroid/util/Pair;"), ("nativeUnregister", "(J)V")],
    );
}
