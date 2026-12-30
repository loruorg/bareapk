//! Decoders for compressed sound and pictures.

mod av1;
pub mod encode;
pub mod film;
pub mod h264;
pub mod h265;
mod nal;
mod picture;
mod sound;
mod vpx;

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};

pub use encode::{Coded, SoundEncoder, sound_encoder};
pub use nal::{BitReader, start_codes, to_start_codes};
pub use picture::{Colors, Picture, PictureDecoder, Plane};
pub use sound::{Pcm, SoundDecoder};

/// What a stream of packets is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Codec {
    /// All kinds of AAC, with or without headers of its own.
    Aac,
    Mp3,
    Vorbis,
    Opus,
    Flac,
    AmrNb,
    AmrWb,
    ALaw,
    MuLaw,
    /// Samples as they are.
    Pcm(crate::pcm::Sample),
    H264,
    H265,
    Vp8,
    Vp9,
    Av1,
}

impl Codec {
    pub const SOUND: [Codec; 9] = [
        Codec::Aac,
        Codec::Mp3,
        Codec::Vorbis,
        Codec::Opus,
        Codec::Flac,
        Codec::AmrNb,
        Codec::AmrWb,
        Codec::ALaw,
        Codec::MuLaw,
    ];
    pub const PICTURES: [Codec; 5] = [Codec::H264, Codec::H265, Codec::Vp8, Codec::Vp9, Codec::Av1];

    /// The name that Android gives it.
    pub fn mime(self) -> &'static str {
        match self {
            Codec::Aac => "audio/mp4a-latm",
            Codec::Mp3 => "audio/mpeg",
            Codec::Vorbis => "audio/vorbis",
            Codec::Opus => "audio/opus",
            Codec::Flac => "audio/flac",
            Codec::AmrNb => "audio/3gpp",
            Codec::AmrWb => "audio/amr-wb",
            Codec::ALaw => "audio/g711-alaw",
            Codec::MuLaw => "audio/g711-mlaw",
            Codec::Pcm(_) => "audio/raw",
            Codec::H264 => "video/avc",
            Codec::H265 => "video/hevc",
            Codec::Vp8 => "video/x-vnd.on2.vp8",
            Codec::Vp9 => "video/x-vnd.on2.vp9",
            Codec::Av1 => "video/av01",
        }
    }

    pub fn from_mime(mime: &str) -> Option<Codec> {
        let raw = Codec::Pcm(crate::pcm::Sample::I16);
        Codec::SOUND
            .into_iter()
            .chain(Codec::PICTURES)
            .chain([raw])
            .find(|c| c.mime().eq_ignore_ascii_case(mime))
    }

    pub fn is_sound(self) -> bool {
        !Codec::PICTURES.contains(&self)
    }
}

/// Why a packet or a stream cannot be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadMedia(pub String);

impl BadMedia {
    pub fn new(text: impl fmt::Display) -> BadMedia {
        BadMedia(text.to_string())
    }
}

impl fmt::Display for BadMedia {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "damaged or unknown media: {}", self.0)
    }
}

impl std::error::Error for BadMedia {}

pub type Result<T> = std::result::Result<T, BadMedia>;

/// Runs a decoder on data that nobody has checked. A fault inside of it is an error of the stream.
pub(crate) fn guard<T>(name: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
    // The callers make a new decoder after an error, so a half finished state is never used again.
    catch_unwind(AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(BadMedia(format!("the {name} decoder has failed"))))
}

/// Makes the decoder for a stream of sound. `config` are the packets that come before the first one, as Android gives them in
/// `csd-0`, `csd-1` and so on. `rate` and `channels` are used when the stream does not say them.
pub fn sound_decoder(
    codec: Codec,
    config: &[Vec<u8>],
    rate: u32,
    channels: usize,
) -> Result<Box<dyn SoundDecoder>> {
    sound::make(codec, config, rate, channels)
}

/// Makes the decoder for a stream of pictures.
pub fn picture_decoder(codec: Codec) -> Result<Box<dyn PictureDecoder>> {
    Ok(match codec {
        Codec::H264 => Box::new(h264::Decoder::default()),
        Codec::H265 => Box::new(h265::Decoder::default()),
        Codec::Vp8 => Box::new(vpx::Vp8::default()),
        Codec::Vp9 => Box::new(vpx::Vp9::default()),
        Codec::Av1 => Box::new(av1::Decoder::new()?),
        other => return Err(BadMedia(format!("{} is not for pictures", other.mime()))),
    })
}
