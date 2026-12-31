//! `android.view.KeyCharacterMap` and the names of keys.

mod map;
mod names;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

use map::KeyMap;

use super::input::{self, Key};
use crate::raw::nothing;

const CLASS: &str = "android/view/KeyCharacterMap";
/// `KeyEvent.FLAG_FROM_SYSTEM` is not set on strokes that an app asks for.
const NO_FLAGS: i32 = 0;

/// The keys of a device. Each app gets the devices at its start, and few ask for a key, so the file is read then.
#[derive(Default)]
pub(crate) struct Keys {
    /// None for a device without keys.
    file: Option<PathBuf>,
    map: OnceLock<KeyMap>,
}

impl std::ops::Deref for Keys {
    type Target = KeyMap;

    fn deref(&self) -> &KeyMap {
        if let Some(known) = self.map.get() {
            return known;
        }
        // Another thread can read it already, and a collection must not wait for that one.
        bareapk_vm::outside(|| {
            self.map.get_or_init(|| match &self.file {
                Some(file) => KeyMap::parse(&std::fs::read_to_string(file).unwrap_or_default()),
                None => KeyMap::default(),
            })
        })
    }
}

#[derive(Default)]
struct Virtual(OnceLock<Arc<Keys>>);

/// The map of the virtual keyboard, which is the only one: keys of the host arrive as codes of Android.
pub(crate) fn virtual_map(env: &Env) -> Arc<Keys> {
    let shared = env.vm().extension::<Virtual>();
    let make = || {
        let file = Some(env.vm().image().join("input/keychars/Virtual.kcm"));
        Arc::new(Keys { file, map: OnceLock::new() })
    };
    shared.0.get_or_init(make).clone()
}

/// A `KeyCharacterMap` object.
pub(crate) fn object(env: &Env, map: Arc<Keys>) -> Result<Ref, Thrown> {
    env.new_object(CLASS, "(J)V", (Peer::new(env, map).raw(),))
}

type Map = Peer<Arc<Keys>>;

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
fn from_parcel(env: &Env, parcel: Ref) -> Result<Map, Thrown> {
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
        .method("nativeEquals", "(JJ)Z", |_: &Env, a: Map, b: Map| ***a == ***b)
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
