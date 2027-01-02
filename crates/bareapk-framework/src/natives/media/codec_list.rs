//! `MediaCodecList`: the decoders and encoders of the device, with what each of them can do.
//!
//! [`engines`] has what works here. An app sees it under the names that Android has for it, or under those of the phone that the option
//! `device` describes. A codec of that phone that nothing here can do is not in the list, because an app counts on each name.

mod engines;

use std::collections::BTreeSet;
use std::sync::Arc;

use bareapk_control::Phone;
use bareapk_control::phone;
use bareapk_media::codec::Codec;
use bareapk_vm::{Env, Ref, Registry, Thrown, Vm};

use self::engines::Engine;
use super::format::Format;
use crate::java;

/// One decoder or encoder as an app knows it.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub name: String,
    /// The name of the codec itself. An entry with another one is an alias.
    pub canonical: String,
    pub codec: Codec,
    pub encoder: bool,
    engine: &'static Engine,
    flags: i32,
    largest: Option<(u32, u32)>,
}

/// `COLOR_FormatYUV420Flexible`, `Planar`, `SemiPlanar` and `Surface`.
const COLORS: [i32; 4] = [0x7f42_0888, 19, 21, 0x7f00_0789];
/// Attributes of a codec: what it does, who made it, and if it is a program or a part of the processor.
const ENCODER: i32 = 1;
const VENDOR: i32 = 1 << 1;
const SOFTWARE_ONLY: i32 = 1 << 2;
const HARDWARE: i32 = 1 << 3;

/// Parts of a name that stand for a way of playing that does not exist here: for protected films, and past the app to the screen.
const SPECIAL: [&str; 2] = ["secure", "tunneled"];
/// The same for a codec that gives each picture at once, as all do here.
const AT_ONCE: [&str; 2] = ["low_latency", "lowlatency"];

fn has_part(name: &str, parts: &[&str]) -> bool {
    name.split('.').any(|part| parts.contains(&part))
}

/// If a codec is a part of Android, and not of the maker of a processor.
fn is_of_android(name: &str) -> bool {
    name.starts_with("c2.android.") || name.starts_with("OMX.google.")
}

/// What does the work of a codec of a phone, and the number of its type.
fn engine_of(codec: &phone::Codec) -> Option<(usize, &'static Engine)> {
    if has_part(&codec.name, &SPECIAL) {
        return None;
    }
    let encoder = codec.is_encoder.unwrap_or_default();
    let of_type =
        |mime: &String| engines::ALL.iter().find(|e| e.encoder == encoder && is_type(e.codec, mime));
    codec.types.iter().enumerate().find_map(|(at, mime)| Some((at, of_type(mime)?)))
}

fn is_type(codec: Codec, mime: &str) -> bool {
    codec.mime().eq_ignore_ascii_case(mime)
}

/// The largest picture of a codec of a phone, which is never larger than what works here.
fn largest_of(codec: &phone::Codec, engine: &Engine) -> Option<(u32, u32)> {
    let (width, height) = engine.largest?;
    let least =
        |given: Option<u64>, own: u32| given.and_then(|n| u32::try_from(n).ok()).map_or(own, |n| n.min(own));
    Some((least(codec.max_width, width), least(codec.max_height, height)))
}

impl Entry {
    fn of_engine(engine: &'static Engine) -> Self {
        Self {
            name: engine.name.to_owned(),
            canonical: engine.name.to_owned(),
            codec: engine.codec,
            encoder: engine.encoder,
            engine,
            flags: SOFTWARE_ONLY | if engine.encoder { ENCODER } else { 0 },
            largest: engine.largest,
        }
    }

    fn of_phone(codec: &phone::Codec) -> Option<Self> {
        let (_, engine) = engine_of(codec)?;
        let is_own = is_of_android(&codec.name);
        let maker = match codec.is_hardware.unwrap_or(!is_own) {
            _ if is_own => SOFTWARE_ONLY,
            true => VENDOR | HARDWARE,
            false => VENDOR | SOFTWARE_ONLY,
        };
        let flags = maker | if engine.encoder { ENCODER } else { 0 };
        let (name, largest) = (codec.name.clone(), largest_of(codec, engine));
        Some(Self { canonical: name.clone(), name, flags, largest, ..Self::of_engine(engine) })
    }

    fn is_alias(&self) -> bool {
        self.name != self.canonical
    }

    /// The codec as the option `device` describes it.
    fn describe(&self, aliases: Vec<String>) -> phone::Codec {
        phone::Codec {
            name: self.name.clone(),
            types: vec![self.codec.mime().to_owned()],
            is_encoder: Some(self.encoder),
            is_hardware: Some(self.flags & HARDWARE != 0),
            aliases: Some(aliases).filter(|all| !all.is_empty()),
            max_width: self.largest.map(|size| size.0.into()),
            max_height: self.largest.map(|size| size.1.into()),
        }
    }
}

/// All codecs that an app sees, in their order. Each other name of a codec follows it.
pub(crate) struct List(Vec<Arc<Entry>>);

impl List {
    fn new(phone: &Phone) -> Self {
        let Some(codecs) = &phone.codecs else {
            return Self(engines::ALL.iter().map(|engine| Arc::new(Entry::of_engine(engine))).collect());
        };
        let work: Vec<(&phone::Codec, Entry)> =
            codecs.iter().filter_map(|codec| Some((codec, Entry::of_phone(codec)?))).collect();
        // Each name leads to one codec. One that has it as its own comes before one that has it as an alias.
        let mut taken: BTreeSet<&String> = work.iter().map(|(codec, _)| &codec.name).collect();
        let mut all = Vec::new();
        for (codec, entry) in &work {
            all.push(Arc::new(entry.clone()));
            for name in codec.aliases.iter().flatten() {
                if taken.insert(name) {
                    all.push(Arc::new(Entry { name: name.clone(), ..entry.clone() }));
                }
            }
        }
        Self(all)
    }

    fn at(&self, n: i32) -> Option<&Arc<Entry>> {
        self.0.get(usize::try_from(n).ok()?)
    }

    fn position(&self, name: &str) -> Option<usize> {
        let find = |name: &str| self.0.iter().position(|e| e.name == name);
        find(name).or_else(|| find(engines::ALL.iter().find(|e| e.alias == name)?.name))
    }

    /// The codec with a name, new or old.
    pub fn by_name(&self, name: &str) -> Option<Arc<Entry>> {
        self.position(name).map(|at| self.0[at].clone())
    }

    /// The first codec for a type, which is the one that the phone likes most.
    pub fn by_mime(&self, mime: &str, encoder: bool) -> Option<Arc<Entry>> {
        let fits = |e: &&Arc<Entry>| e.encoder == encoder && !e.is_alias() && is_type(e.codec, mime);
        self.0.iter().find(fits).cloned()
    }

    /// The other names of a codec that stand in the list.
    fn aliases(&self, of: &Entry) -> Vec<String> {
        let own = self.0.iter().filter(|e| e.is_alias() && e.canonical == of.name);
        own.map(|e| e.name.clone()).collect()
    }

    /// The list as the option `device` has it.
    fn describe(&self) -> Vec<phone::Codec> {
        self.0.iter().filter(|e| !e.is_alias()).map(|e| e.describe(self.aliases(e))).collect()
    }
}

/// The codecs of a runtime. They stay the same as long as an app is open.
pub(crate) fn list(vm: &Vm) -> Arc<List> {
    vm.extension_or(|| match crate::session::of(vm) {
        Some(session) => List::new(&session.device.phone()),
        None => List::new(&Phone::default()),
    })
}

/// The codecs that an app sees, as the option `device` has them.
pub(crate) fn seen(vm: &Vm) -> Vec<phone::Codec> {
    list(vm).describe()
}

/// The codecs as `dumpsys media.player` has them.
pub(crate) fn describe(vm: &Vm) -> String {
    let list = list(vm);
    let mut out = String::new();
    for (encoder, title) in [(false, "Decoder"), (true, "Encoder")] {
        out += &format!("{title} infos by media types:\n");
        let own: Vec<&Arc<Entry>> = list.0.iter().filter(|e| e.encoder == encoder && !e.is_alias()).collect();
        let types: BTreeSet<&str> = own.iter().map(|e| e.codec.mime()).collect();
        for mime in types {
            out += &format!("Media type '{mime}':\n");
            for e in own.iter().filter(|e| is_type(e.codec, mime)) {
                let [is_encoder, vendor, software, hardware] =
                    [ENCODER, VENDOR, SOFTWARE_ONLY, HARDWARE].map(|flag| u8::from(e.flags & flag != 0));
                let (name, flags) = (&e.name, e.flags);
                let aliases: Vec<String> = list.aliases(e).iter().map(|alias| format!("{alias:?}")).collect();
                out += &format!(
                    "  {title} \"{name}\" supports\n    aliases: [{}]\n    attributes: {flags:#x}: [\n      \
                     encoder: {is_encoder},\n      vendor: {vendor},\n      software-only: {software},\n      \
                     hw-accelerated: {hardware} ]\n",
                    aliases.join(", ")
                );
                if let Some((width, height)) = e.largest {
                    out += &format!("    size-range: 2x2-{width}x{height}\n");
                }
            }
        }
        out += "\n";
    }
    out
}

/// What a phone has and an app does not see: whole codecs, single types of them, and sizes above those that work here.
pub(crate) fn not_supported(phone: &Phone) -> Vec<String> {
    let mut all = Vec::new();
    for codec in phone.codecs.iter().flatten() {
        let path = format!("codecs[{:?}]", codec.name);
        let Some((at, engine)) = engine_of(codec) else {
            all.push(path);
            continue;
        };
        let types = codec.types.iter().enumerate().filter(|(n, _)| *n != at);
        all.extend(types.map(|(_, mime)| format!("{path}.types[{mime:?}]")));
        let sizes = [("max_width", codec.max_width), ("max_height", codec.max_height)];
        let most = engine.largest.map(|(width, height)| [width, height]);
        for ((name, given), most) in sizes.into_iter().zip(most.into_iter().flatten()) {
            all.extend(given.filter(|given| *given > most.into()).map(|_| format!("{path}.{name}")));
        }
    }
    all
}

/// The `CodecCapabilities` of a codec.
fn capabilities(env: &Env, e: &Entry) -> Result<Ref, Thrown> {
    let level = "android/media/MediaCodecInfo$CodecProfileLevel";
    let levels = java::array(env, level, e.engine.profiles, |(profile, highest)| {
        let one = env.new_object(level, "()V", ())?;
        env.set_field(one, "profile", *profile)?;
        env.set_field(one, "level", *highest)?;
        Ok(one)
    })?;
    let colors: &[i32] = if e.codec.is_sound() { &[] } else { &COLORS };
    let colors = env.new_array_from(colors)?;
    let mut format = Format::default();
    format.text("mime", e.codec.mime());
    let mut details = Format::default();
    if let Some((width, height)) = e.largest {
        details.text("size-range", &format!("2x2-{width}x{height}"));
        if width != height {
            // A film can stand upright.
            details.int("feature-can-swap-width-height", 1);
        }
    }
    for (name, value) in e.engine.details {
        // Features are numbers, and all others texts.
        match value.parse::<i32>() {
            Ok(n) if name.starts_with("feature-") => details.int(name, n),
            _ => details.text(name, value),
        }
    }
    if has_part(&e.canonical, &AT_ONCE) {
        details.int("feature-low-latency", 0);
    }
    let text = "([Landroid/media/MediaCodecInfo$CodecProfileLevel;[IZLjava/util/Map;Ljava/util/Map;)V";
    let args = (levels, colors, e.encoder, format.to_map(env)?, details.to_map(env)?);
    env.new_object("android/media/MediaCodecInfo$CodecCapabilities", text, args)
}

/// The `MediaCodecInfo` of a codec.
pub(super) fn info(env: &Env, e: &Entry) -> Result<Ref, Thrown> {
    let class = "android/media/MediaCodecInfo$CodecCapabilities";
    let all = java::array(env, class, [e], |e| capabilities(env, e))?;
    let (name, canonical) = (env.new_string(&e.name)?, env.new_string(&e.canonical)?);
    let text = "(Ljava/lang/String;Ljava/lang/String;I[Landroid/media/MediaCodecInfo$CodecCapabilities;)V";
    env.new_object("android/media/MediaCodecInfo", text, (name, canonical, e.flags, all))
}

pub(super) fn register(reg: &mut Registry) {
    fn entry(env: &Env, n: i32) -> Result<Arc<Entry>, Thrown> {
        let known = list(env.vm()).at(n).cloned();
        known.ok_or_else(|| env.throw("java/lang/IllegalArgumentException", ""))
    }
    reg.class("android/media/MediaCodecList")
        .method("native_init", "()V", |_: &Env| {})
        .method("native_getCodecCount", "()I", |env: &Env| list(env.vm()).0.len() as i32)
        .method("getCodecName", "(I)Ljava/lang/String;", |env: &Env, n: i32| {
            entry(env, n).map(|e| e.name.clone())
        })
        .method("getCanonicalName", "(I)Ljava/lang/String;", |env: &Env, n: i32| {
            entry(env, n).map(|e| e.canonical.clone())
        })
        .method("getAttributes", "(I)I", |env: &Env, n: i32| entry(env, n).map(|e| e.flags))
        .method("getSupportedTypes", "(I)[Ljava/lang/String;", |env: &Env, n: i32| {
            env.new_string_array(&[entry(env, n)?.codec.mime()])
        })
        .method(
            "getCodecCapabilities",
            "(ILjava/lang/String;)Landroid/media/MediaCodecInfo$CodecCapabilities;",
            |env: &Env, n: i32, mime: String| {
                let e = entry(env, n)?;
                if !is_type(e.codec, &mime) {
                    return Err(env.throw("java/lang/IllegalArgumentException", ""));
                }
                capabilities(env, &e)
            },
        )
        .method("findCodecByName", "(Ljava/lang/String;)I", |env: &Env, name: String| {
            // `-ENOENT`.
            list(env.vm()).position(&name).map_or(-2, |n| n as i32)
        })
        .method("native_getGlobalSettings", "()Ljava/util/Map;", |env: &Env| {
            env.new_object("java/util/HashMap", "()V", ()) as Result<Ref, Thrown>
        });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn phone(codecs: serde_json::Value) -> Phone {
        serde_json::from_value(json!({ "codecs": codecs })).unwrap()
    }

    #[test]
    fn without_a_phone_all_that_works_is_there() {
        let list = List::new(&Phone::default());
        assert_eq!(list.0.len(), engines::ALL.len());
        let old = list.by_name("OMX.google.h264.decoder").unwrap();
        assert_eq!((old.name.as_str(), old.flags), ("c2.android.avc.decoder", SOFTWARE_ONLY));
        assert_eq!(list.by_mime("video/avc", true).unwrap().name, "c2.android.avc.encoder");
        assert!(not_supported(&Phone::default()).is_empty());
    }

    #[test]
    fn a_phone_has_its_own_names() {
        let phone = phone(json!([
            { "name": "c2.exynos.h264.decoder", "types": ["video/avc"], "is_hardware": true, "max_width": 7680, "max_height": 2160 },
            { "name": "c2.exynos.h264.decoder.secure", "types": ["video/avc"] },
            { "name": "c2.exynos.hevc.encoder", "types": ["video/hevc"], "is_encoder": true },
            { "name": "c2.mtk.hevc.decoder", "types": ["video/dolby-vision", "video/hevc"] },
            { "name": "c2.google.av1.decoder", "types": ["video/av01"], "is_hardware": false, "max_width": 1920 },
            {
                "name": "c2.android.avc.decoder", "types": ["video/avc"],
                "aliases": ["OMX.google.h264.decoder", "c2.exynos.h264.decoder"]
            },
        ]));
        let list = List::new(&phone);
        let names: Vec<(&str, &str, i32)> =
            list.0.iter().map(|e| (e.name.as_str(), e.canonical.as_str(), e.flags)).collect();
        assert_eq!(
            names,
            [
                ("c2.exynos.h264.decoder", "c2.exynos.h264.decoder", VENDOR | HARDWARE),
                ("c2.mtk.hevc.decoder", "c2.mtk.hevc.decoder", VENDOR | HARDWARE),
                ("c2.google.av1.decoder", "c2.google.av1.decoder", VENDOR | SOFTWARE_ONLY),
                ("c2.android.avc.decoder", "c2.android.avc.decoder", SOFTWARE_ONLY),
                ("OMX.google.h264.decoder", "c2.android.avc.decoder", SOFTWARE_ONLY),
            ]
        );
        assert_eq!(list.by_mime("video/avc", false).unwrap().name, "c2.exynos.h264.decoder");
        assert_eq!(list.by_name("c2.google.av1.decoder").unwrap().largest, Some((1920, 4096)));
        assert!(
            list.by_name("c2.exynos.h264.decoder.secure").is_none()
                && list.by_mime("video/avc", true).is_none()
        );
        assert_eq!(
            not_supported(&phone),
            [
                "codecs[\"c2.exynos.h264.decoder\"].max_width",
                "codecs[\"c2.exynos.h264.decoder.secure\"]",
                "codecs[\"c2.exynos.hevc.encoder\"]",
                "codecs[\"c2.mtk.hevc.decoder\"].types[\"video/dolby-vision\"]",
            ]
        );
        // What an app sees can start the next session, and then nothing is left out.
        let again = Phone { codecs: Some(list.describe()), ..Phone::default() };
        assert_eq!(List::new(&again).describe(), list.describe());
        assert!(not_supported(&again).is_empty());
    }
}
