//! What can be decoded and encoded here, each with its limits.

use bareapk_media::codec::Codec;

/// A decoder or an encoder that works here.
#[derive(Debug)]
pub(super) struct Engine {
    /// Its name as a part of Android.
    pub name: &'static str,
    /// The name that programs for old versions look for.
    pub alias: &'static str,
    pub codec: Codec,
    pub encoder: bool,
    /// `CodecProfileLevel`: pairs of a profile and the highest level.
    pub profiles: &'static [(i32, i32)],
    /// Width and height of the largest picture.
    pub largest: Option<(u32, u32)>,
    pub details: &'static [(&'static str, &'static str)],
}

const RAW: Codec = Codec::Pcm(bareapk_media::pcm::Sample::I16);

/// Sizes and speeds that hold for all video decoders.
macro_rules! video {
    ($speed:literal) => {
        &[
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

pub(super) static ALL: [Engine; 19] = [
    Engine {
        name: "c2.android.aac.decoder",
        alias: "OMX.google.aac.decoder",
        codec: Codec::Aac,
        encoder: false,
        // LC, HE and HE with parametric stereo.
        profiles: &[(2, 0), (5, 0), (29, 0)],
        largest: None,
        details: sound!(
            "7350,8000,11025,12000,16000,22050,24000,32000,44100,48000,64000,88200,96000",
            "8",
            "8000-960000"
        ),
    },
    Engine {
        name: "c2.android.amrnb.decoder",
        alias: "OMX.google.amrnb.decoder",
        codec: Codec::AmrNb,
        encoder: false,
        profiles: &[],
        largest: None,
        details: sound!("8000", "1", "4750-12200"),
    },
    Engine {
        name: "c2.android.amrwb.decoder",
        alias: "OMX.google.amrwb.decoder",
        codec: Codec::AmrWb,
        encoder: false,
        profiles: &[],
        largest: None,
        details: sound!("16000", "1", "6600-23850"),
    },
    Engine {
        name: "c2.android.flac.decoder",
        alias: "OMX.google.flac.decoder",
        codec: Codec::Flac,
        encoder: false,
        profiles: &[],
        largest: None,
        details: sound!("1-655350", "8", "1-21000000"),
    },
    Engine {
        name: "c2.android.g711.alaw.decoder",
        alias: "OMX.google.g711.alaw.decoder",
        codec: Codec::ALaw,
        encoder: false,
        profiles: &[],
        largest: None,
        details: sound!("8000-48000", "6", "64000-384000"),
    },
    Engine {
        name: "c2.android.g711.mlaw.decoder",
        alias: "OMX.google.g711.mlaw.decoder",
        codec: Codec::MuLaw,
        encoder: false,
        profiles: &[],
        largest: None,
        details: sound!("8000-48000", "6", "64000-384000"),
    },
    Engine {
        name: "c2.android.mp3.decoder",
        alias: "OMX.google.mp3.decoder",
        codec: Codec::Mp3,
        encoder: false,
        profiles: &[],
        largest: None,
        details: sound!("8000,11025,12000,16000,22050,24000,32000,44100,48000", "2", "8000-320000"),
    },
    Engine {
        name: "c2.android.opus.decoder",
        alias: "OMX.google.opus.decoder",
        codec: Codec::Opus,
        encoder: false,
        profiles: &[],
        largest: None,
        details: sound!("8000,12000,16000,24000,48000", "8", "6000-510000"),
    },
    Engine {
        name: "c2.android.raw.decoder",
        alias: "OMX.google.raw.decoder",
        codec: RAW,
        encoder: false,
        profiles: &[],
        largest: None,
        details: sound!("8000-192000", "8", "1-10000000"),
    },
    Engine {
        name: "c2.android.vorbis.decoder",
        alias: "OMX.google.vorbis.decoder",
        codec: Codec::Vorbis,
        encoder: false,
        profiles: &[],
        largest: None,
        details: sound!("8000-96000", "8", "32000-500000"),
    },
    Engine {
        name: "c2.android.avc.decoder",
        alias: "OMX.google.h264.decoder",
        codec: Codec::H264,
        encoder: false,
        // Baseline, Main, High, and the two that are limited, up to level 5.2.
        profiles: &[(1, 0x1_0000), (2, 0x1_0000), (8, 0x1_0000), (0x1_0000, 0x1_0000), (0x8_0000, 0x1_0000)],
        largest: Some((4096, 4096)),
        details: video!("1-1966080"),
    },
    Engine {
        name: "c2.android.hevc.decoder",
        alias: "OMX.google.hevc.decoder",
        codec: Codec::H265,
        encoder: false,
        // Main and Main 10, up to level 5.2.
        profiles: &[(1, 0x4_0000), (2, 0x4_0000)],
        largest: Some((4096, 4096)),
        details: video!("1-1966080"),
    },
    Engine {
        name: "c2.android.vp8.decoder",
        alias: "OMX.google.vp8.decoder",
        codec: Codec::Vp8,
        encoder: false,
        profiles: &[(1, 1)],
        largest: Some((2048, 2048)),
        details: video!("1-1000000"),
    },
    Engine {
        name: "c2.android.vp9.decoder",
        alias: "OMX.google.vp9.decoder",
        codec: Codec::Vp9,
        encoder: false,
        // Profiles 0 and 2, up to level 5.
        profiles: &[(1, 0x100), (4, 0x100)],
        largest: Some((4096, 4096)),
        details: video!("1-1966080"),
    },
    Engine {
        name: "c2.android.av1.decoder",
        alias: "OMX.google.av1.decoder",
        codec: Codec::Av1,
        encoder: false,
        // 8 and 10 bits, up to level 5.1.
        profiles: &[(1, 0x2000), (2, 0x2000)],
        largest: Some((4096, 4096)),
        details: video!("1-1966080"),
    },
    Engine {
        name: "c2.android.aac.encoder",
        alias: "OMX.google.aac.encoder",
        codec: Codec::Aac,
        encoder: true,
        profiles: &[(2, 0)],
        largest: None,
        details: sound!("8000,11025,12000,16000,22050,24000,32000,44100,48000", "2", "8000-512000"),
    },
    Engine {
        name: "c2.android.amrnb.encoder",
        alias: "OMX.google.amrnb.encoder",
        codec: Codec::AmrNb,
        encoder: true,
        profiles: &[],
        largest: None,
        details: sound!("8000", "1", "4750-12200"),
    },
    Engine {
        name: "c2.android.opus.encoder",
        alias: "OMX.google.opus.encoder",
        codec: Codec::Opus,
        encoder: true,
        profiles: &[],
        largest: None,
        details: sound!("8000,12000,16000,24000,48000", "2", "6000-510000"),
    },
    Engine {
        name: "c2.android.avc.encoder",
        alias: "OMX.google.h264.encoder",
        codec: Codec::H264,
        encoder: true,
        // The constrained form of the baseline profile, up to level 5.1.
        profiles: &[(0x10000, 0x8000), (1, 0x8000)],
        largest: Some((4096, 2304)),
        details: video!("1-983040"),
    },
];
