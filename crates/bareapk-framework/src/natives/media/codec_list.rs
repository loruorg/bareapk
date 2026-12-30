//! `MediaCodecList`: the decoders and encoders of the device, with what each of them can do.

use bareapk_media::codec::Codec;
use bareapk_vm::{Env, Ref, Registry, Thrown};

use super::format::Format;
use crate::java;

/// One decoder or encoder as the platform knows it.
pub(crate) struct Entry {
    pub name: &'static str,
    /// The name that programs for old versions look for.
    pub alias: &'static str,
    pub codec: Codec,
    pub encoder: bool,
    /// `CodecProfileLevel`: pairs of a profile and the highest level.
    profiles: &'static [(i32, i32)],
    details: &'static [(&'static str, &'static str)],
}

const RAW: Codec = Codec::Pcm(bareapk_media::pcm::Sample::I16);

/// Sizes and speeds that hold for all video decoders.
macro_rules! video {
    ($size:literal, $speed:literal) => {
        &[
            ("size-range", concat!("2x2-", $size)),
            ("alignment", "2x2"),
            ("block-size", "16x16"),
            ("block-count-range", "1-36864"),
            ("blocks-per-second-range", $speed),
            ("bitrate-range", "1-120000000"),
            ("max-concurrent-instances", "16"),
            ("feature-adaptive-playback", "0"),
        ]
    };
}

macro_rules! sound {
    ($rates:literal, $channels:literal, $bits:literal) => {
        &[
            ("sample-rate-ranges", $rates),
            ("max-channel-count", $channels),
            ("bitrate-range", $bits),
            ("max-concurrent-instances", "32"),
        ]
    };
}

pub(super) const ALL: [Entry; 19] = [
    Entry {
        name: "c2.android.aac.decoder",
        alias: "OMX.google.aac.decoder",
        codec: Codec::Aac,
        encoder: false,
        // LC, HE and HE with parametric stereo.
        profiles: &[(2, 0), (5, 0), (29, 0)],
        details: sound!(
            "7350,8000,11025,12000,16000,22050,24000,32000,44100,48000,64000,88200,96000",
            "8",
            "8000-960000"
        ),
    },
    Entry {
        name: "c2.android.amrnb.decoder",
        alias: "OMX.google.amrnb.decoder",
        codec: Codec::AmrNb,
        encoder: false,
        profiles: &[],
        details: sound!("8000", "1", "4750-12200"),
    },
    Entry {
        name: "c2.android.amrwb.decoder",
        alias: "OMX.google.amrwb.decoder",
        codec: Codec::AmrWb,
        encoder: false,
        profiles: &[],
        details: sound!("16000", "1", "6600-23850"),
    },
    Entry {
        name: "c2.android.flac.decoder",
        alias: "OMX.google.flac.decoder",
        codec: Codec::Flac,
        encoder: false,
        profiles: &[],
        details: sound!("1-655350", "8", "1-21000000"),
    },
    Entry {
        name: "c2.android.g711.alaw.decoder",
        alias: "OMX.google.g711.alaw.decoder",
        codec: Codec::ALaw,
        encoder: false,
        profiles: &[],
        details: sound!("8000-48000", "6", "64000-384000"),
    },
    Entry {
        name: "c2.android.g711.mlaw.decoder",
        alias: "OMX.google.g711.mlaw.decoder",
        codec: Codec::MuLaw,
        encoder: false,
        profiles: &[],
        details: sound!("8000-48000", "6", "64000-384000"),
    },
    Entry {
        name: "c2.android.mp3.decoder",
        alias: "OMX.google.mp3.decoder",
        codec: Codec::Mp3,
        encoder: false,
        profiles: &[],
        details: sound!("8000,11025,12000,16000,22050,24000,32000,44100,48000", "2", "8000-320000"),
    },
    Entry {
        name: "c2.android.opus.decoder",
        alias: "OMX.google.opus.decoder",
        codec: Codec::Opus,
        encoder: false,
        profiles: &[],
        details: sound!("8000,12000,16000,24000,48000", "8", "6000-510000"),
    },
    Entry {
        name: "c2.android.raw.decoder",
        alias: "OMX.google.raw.decoder",
        codec: RAW,
        encoder: false,
        profiles: &[],
        details: sound!("8000-192000", "8", "1-10000000"),
    },
    Entry {
        name: "c2.android.vorbis.decoder",
        alias: "OMX.google.vorbis.decoder",
        codec: Codec::Vorbis,
        encoder: false,
        profiles: &[],
        details: sound!("8000-96000", "8", "32000-500000"),
    },
    Entry {
        name: "c2.android.avc.decoder",
        alias: "OMX.google.h264.decoder",
        codec: Codec::H264,
        encoder: false,
        // Baseline, Main, High, and the two that are limited, up to level 5.2.
        profiles: &[(1, 0x1_0000), (2, 0x1_0000), (8, 0x1_0000), (0x1_0000, 0x1_0000), (0x8_0000, 0x1_0000)],
        details: video!("4096x4096", "1-1966080"),
    },
    Entry {
        name: "c2.android.hevc.decoder",
        alias: "OMX.google.hevc.decoder",
        codec: Codec::H265,
        encoder: false,
        // Main and Main 10, up to level 5.2.
        profiles: &[(1, 0x4_0000), (2, 0x4_0000)],
        details: video!("4096x4096", "1-1966080"),
    },
    Entry {
        name: "c2.android.vp8.decoder",
        alias: "OMX.google.vp8.decoder",
        codec: Codec::Vp8,
        encoder: false,
        profiles: &[(1, 1)],
        details: video!("2048x2048", "1-1000000"),
    },
    Entry {
        name: "c2.android.vp9.decoder",
        alias: "OMX.google.vp9.decoder",
        codec: Codec::Vp9,
        encoder: false,
        // Profiles 0 and 2, up to level 5.
        profiles: &[(1, 0x100), (4, 0x100)],
        details: video!("4096x4096", "1-1966080"),
    },
    Entry {
        name: "c2.android.av1.decoder",
        alias: "OMX.google.av1.decoder",
        codec: Codec::Av1,
        encoder: false,
        // 8 and 10 bits, up to level 5.1.
        profiles: &[(1, 0x2000), (2, 0x2000)],
        details: video!("4096x4096", "1-1966080"),
    },
    Entry {
        name: "c2.android.aac.encoder",
        alias: "OMX.google.aac.encoder",
        codec: Codec::Aac,
        encoder: true,
        profiles: &[(2, 0)],
        details: sound!("8000,11025,12000,16000,22050,24000,32000,44100,48000", "2", "8000-512000"),
    },
    Entry {
        name: "c2.android.amrnb.encoder",
        alias: "OMX.google.amrnb.encoder",
        codec: Codec::AmrNb,
        encoder: true,
        profiles: &[],
        details: sound!("8000", "1", "4750-12200"),
    },
    Entry {
        name: "c2.android.opus.encoder",
        alias: "OMX.google.opus.encoder",
        codec: Codec::Opus,
        encoder: true,
        profiles: &[],
        details: sound!("8000,12000,16000,24000,48000", "2", "6000-510000"),
    },
    Entry {
        name: "c2.android.avc.encoder",
        alias: "OMX.google.h264.encoder",
        codec: Codec::H264,
        encoder: true,
        // The constrained form of the baseline profile, up to level 5.1.
        profiles: &[(0x10000, 0x8000), (1, 0x8000)],
        details: video!("4096x2304", "1-983040"),
    },
];

/// `COLOR_FormatYUV420Flexible`, `Planar`, `SemiPlanar` and `Surface`.
const COLORS: [i32; 4] = [0x7f42_0888, 19, 21, 0x7f00_0789];
/// Attributes of a codec: it is a program, not a part of the device.
const SOFTWARE_ONLY: i32 = 1 << 2;
const ENCODER: i32 = 1;

/// The decoder with a name, new or old.
pub(crate) fn by_name(name: &str) -> Option<&'static Entry> {
    ALL.iter().find(|e| e.name == name || e.alias == name)
}

pub(crate) fn by_mime(mime: &str, encoder: bool) -> Option<&'static Entry> {
    ALL.iter().find(|e| e.encoder == encoder && e.codec.mime().eq_ignore_ascii_case(mime))
}

fn flags(e: &Entry) -> i32 {
    SOFTWARE_ONLY | if e.encoder { ENCODER } else { 0 }
}

fn entry(env: &Env, n: i32) -> Result<&'static Entry, Thrown> {
    let known = usize::try_from(n).ok().and_then(|n| ALL.get(n));
    known.ok_or_else(|| env.throw("java/lang/IllegalArgumentException", ""))
}

/// The `CodecCapabilities` of a decoder.
fn capabilities(env: &Env, e: &Entry) -> Result<Ref, Thrown> {
    let level = "android/media/MediaCodecInfo$CodecProfileLevel";
    let levels = java::array(env, level, e.profiles, |(profile, highest)| {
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
    for (name, value) in e.details {
        // Features are numbers, and all others texts.
        match value.parse::<i32>() {
            Ok(n) if name.starts_with("feature-") => details.int(name, n),
            _ => details.text(name, value),
        }
    }
    let text = "([Landroid/media/MediaCodecInfo$CodecProfileLevel;[IZLjava/util/Map;Ljava/util/Map;)V";
    let args = (levels, colors, e.encoder, format.to_map(env)?, details.to_map(env)?);
    env.new_object("android/media/MediaCodecInfo$CodecCapabilities", text, args)
}

/// The `MediaCodecInfo` of a decoder.
pub(super) fn info(env: &Env, e: &'static Entry) -> Result<Ref, Thrown> {
    let class = "android/media/MediaCodecInfo$CodecCapabilities";
    let all = java::array(env, class, [e], |e| capabilities(env, e))?;
    let name = env.new_string(e.name)?;
    let text = "(Ljava/lang/String;Ljava/lang/String;I[Landroid/media/MediaCodecInfo$CodecCapabilities;)V";
    env.new_object("android/media/MediaCodecInfo", text, (name, name, flags(e), all))
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/media/MediaCodecList")
        .method("native_init", "()V", |_: &Env| {})
        .method("native_getCodecCount", "()I", |_: &Env| ALL.len() as i32)
        .method("getCodecName", "(I)Ljava/lang/String;", |env: &Env, n: i32| {
            entry(env, n).map(|e| e.name.to_owned())
        })
        .method("getCanonicalName", "(I)Ljava/lang/String;", |env: &Env, n: i32| {
            entry(env, n).map(|e| e.name.to_owned())
        })
        .method("getAttributes", "(I)I", |env: &Env, n: i32| entry(env, n).map(flags))
        .method("getSupportedTypes", "(I)[Ljava/lang/String;", |env: &Env, n: i32| {
            env.new_string_array(&[entry(env, n)?.codec.mime()])
        })
        .method(
            "getCodecCapabilities",
            "(ILjava/lang/String;)Landroid/media/MediaCodecInfo$CodecCapabilities;",
            |env: &Env, n: i32, mime: String| {
                let e = entry(env, n)?;
                if !e.codec.mime().eq_ignore_ascii_case(&mime) {
                    return Err(env.throw("java/lang/IllegalArgumentException", ""));
                }
                capabilities(env, e)
            },
        )
        .method("findCodecByName", "(Ljava/lang/String;)I", |_: &Env, name: String| {
            // `-ENOENT`.
            ALL.iter().position(|e| e.name == name || e.alias == name).map_or(-2, |n| n as i32)
        })
        .method("native_getGlobalSettings", "()Ljava/util/Map;", |env: &Env| {
            env.new_object("java/util/HashMap", "()V", ()) as Result<Ref, Thrown>
        });
}
