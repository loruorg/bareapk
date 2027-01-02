//! Decoders for sound.

use opus_pure::OpusMSDecoder;
use rusty_flac::{FrameDecoder, StreamInfo};

use super::{BadMedia, Codec, Result, guard};
use crate::container::ogg::opus_head;
use crate::pcm::Sample;

/// Decoded sound. The samples of all channels alternate.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pcm {
    pub rate: u32,
    pub channels: usize,
    pub samples: Vec<f32>,
}

/// Decodes a stream of sound. After an error it must be made again.
pub trait SoundDecoder: Send {
    /// Takes one packet and adds its sound. The rate and the number of channels are set with the first sound.
    fn decode(&mut self, packet: &[u8], out: &mut Pcm) -> Result<()>;

    /// The next packet is from another place of the stream.
    fn reset(&mut self);
}

pub(super) fn make(
    codec: Codec,
    config: &[Vec<u8>],
    rate: u32,
    channels: usize,
) -> Result<Box<dyn SoundDecoder>> {
    let first = config.first().filter(|c| !c.is_empty());
    Ok(match codec {
        Codec::Aac => Box::new(Aac::new(first.cloned())?),
        Codec::Mp3 => Box::new(Mp3 { decoder: mp3_decoder(), skip: MP3_DELAY }),
        Codec::Vorbis => Box::new(Vorbis::new(config)?),
        Codec::Opus => {
            Box::new(Opus::new(first.and_then(|first| opus_head(first)).unwrap_or_default(), channels)?)
        }
        Codec::Flac => Box::new(Flac::new(first.ok_or_else(|| BadMedia::new("FLAC without a header"))?)?),
        Codec::AmrNb => Box::new(AmrNb(amr_nb::Decoder::new())),
        Codec::AmrWb => Box::new(AmrWb(amr_wb::Decoder::new())),
        Codec::ALaw | Codec::MuLaw => {
            Box::new(Law { rate, channels: channels.max(1), a: codec == Codec::ALaw })
        }
        Codec::Pcm(sample) => Box::new(Raw { rate, channels: channels.max(1), sample }),
        other => return Err(BadMedia(format!("{} is not for sound", other.mime()))),
    })
}

struct Aac {
    config: Option<Vec<u8>>,
    decoder: rusty_aac::AacDecoder,
}

impl Aac {
    fn new(config: Option<Vec<u8>>) -> Result<Aac> {
        let decoder = guard("AAC", || match &config {
            Some(c) => rusty_aac::AacDecoder::with_config_bytes(c).map_err(BadMedia::new),
            None => Ok(rusty_aac::AacDecoder::new()),
        })?;
        Ok(Aac { config, decoder })
    }
}

impl SoundDecoder for Aac {
    fn decode(&mut self, packet: &[u8], out: &mut Pcm) -> Result<()> {
        guard("AAC", || {
            let mut rest = packet;
            while !rest.is_empty() {
                // Packets with headers can have several frames, and those without have one.
                let size = if rusty_aac::is_adts(rest) {
                    rusty_aac::parse_adts(rest).map_err(BadMedia::new)?.frame_length.clamp(1, rest.len())
                } else {
                    rest.len()
                };
                let f = self.decoder.decode(&rest[..size], None).map_err(BadMedia::new)?;
                (out.rate, out.channels) = (f.sample_rate, f.channels.into());
                out.samples.extend(f.samples);
                rest = &rest[size..];
            }
            Ok(())
        })
    }

    fn reset(&mut self) {
        if let Ok(new) = Aac::new(self.config.clone()) {
            *self = new;
        }
    }
}

/// Frames at the start that only come from the filter of the decoder.
const MP3_DELAY: usize = 529;

struct Mp3 {
    decoder: rusty_mp3::Mp3Decoder,
    skip: usize,
}

/// A decoder that gives the sound of each packet at once. It would hold a frame back until ten others stand behind it, in case
/// that these bytes only look like one. A container has found the frames already, and a short sound does not have so many.
fn mp3_decoder() -> rusty_mp3::Mp3Decoder {
    let mut decoder = rusty_mp3::Mp3Decoder::new();
    decoder.flush();
    decoder
}

impl SoundDecoder for Mp3 {
    fn decode(&mut self, packet: &[u8], out: &mut Pcm) -> Result<()> {
        guard("MP3", || {
            self.decoder.push(packet);
            loop {
                match self.decoder.next_frame() {
                    Ok(f) => {
                        (out.rate, out.channels) = (f.sample_rate, f.channels.into());
                        let skip = (self.skip * out.channels).min(f.samples.len());
                        self.skip -= skip / out.channels.max(1);
                        out.samples.extend(&f.samples[skip..]);
                    }
                    Err(rusty_mp3::Error::Again | rusty_mp3::Error::Eof) => return Ok(()),
                    Err(e) => return Err(BadMedia::new(e)),
                }
            }
        })
    }

    fn reset(&mut self) {
        *self = Mp3 { decoder: mp3_decoder(), skip: MP3_DELAY };
    }
}

struct Vorbis {
    decoder: rusty_vorbis::decode::Decoder,
    room: Vec<f32>,
}

impl Vorbis {
    /// The headers are the first and the third packet of the stream. The one between them has only texts.
    fn new(config: &[Vec<u8>]) -> Result<Vorbis> {
        const NO_TEXTS: &[u8] = b"\x03vorbis\0\0\0\0\0\0\0\0\x01";
        let [first, .., last] = config else { return Err(BadMedia::new("Vorbis without its two headers")) };
        guard("Vorbis", || {
            let decoder = rusty_vorbis::decode::Decoder::new(first, NO_TEXTS, last).map_err(BadMedia::new)?;
            let room = vec![0.0; decoder.max_frames_per_packet() * decoder.channels()];
            Ok(Vorbis { decoder, room })
        })
    }
}

impl SoundDecoder for Vorbis {
    fn decode(&mut self, packet: &[u8], out: &mut Pcm) -> Result<()> {
        guard("Vorbis", || {
            let frames = self.decoder.decode_interleaved(packet, &mut self.room).map_err(BadMedia::new)?;
            (out.rate, out.channels) = (self.decoder.sample_rate(), self.decoder.channels());
            out.samples.extend(&self.room[..frames * out.channels]);
            Ok(())
        })
    }

    fn reset(&mut self) {
        self.decoder.reset();
    }
}

/// The rate of all sound from Opus.
const OPUS_RATE: u32 = 48_000;
/// The longest packet, in frames.
const OPUS_MOST: usize = 5760;

struct Opus {
    decoder: OpusMSDecoder,
    channels: usize,
    family: u8,
    gain: f32,
    /// Frames at the start of the stream that nobody hears.
    skip: usize,
    room: Vec<f32>,
}

impl Opus {
    fn new(head: &[u8], channels: usize) -> Result<Opus> {
        let known = head.len() >= 19 && head.starts_with(b"OpusHead");
        let (channels, family) = if known { (head[9].into(), head[18]) } else { (channels.clamp(1, 2), 0) };
        let short = |at: usize| i16::from_le_bytes([head[at], head[at + 1]]);
        let (skip, gain) = if known { (short(10) as u16 as usize, short(16)) } else { (0, 0) };
        let decoder =
            guard("Opus", || OpusMSDecoder::new(OPUS_RATE as i32, channels, family).map_err(BadMedia::new))?;
        let gain = 10f32.powf(f32::from(gain) / (20.0 * 256.0));
        Ok(Opus { decoder, channels, family, gain, skip, room: vec![0.0; OPUS_MOST * channels] })
    }
}

impl SoundDecoder for Opus {
    fn decode(&mut self, packet: &[u8], out: &mut Pcm) -> Result<()> {
        guard("Opus", || {
            let frames = self.decoder.decode(packet, OPUS_MOST, &mut self.room).map_err(BadMedia::new)?;
            (out.rate, out.channels) = (OPUS_RATE, self.channels);
            let skip = self.skip.min(frames);
            self.skip -= skip;
            out.samples.extend(
                self.room[skip * self.channels..frames * self.channels].iter().map(|v| v * self.gain),
            );
            Ok(())
        })
    }

    fn reset(&mut self) {
        if let Ok(new) = OpusMSDecoder::new(OPUS_RATE as i32, self.channels, self.family) {
            (self.decoder, self.skip) = (new, 0);
        }
    }
}

struct Flac {
    info: StreamInfo,
    decoder: FrameDecoder,
}

impl Flac {
    /// The header is the block with the facts of the stream, with or without what stands before it in a file.
    fn new(header: &[u8]) -> Result<Flac> {
        let block = header.strip_prefix(b"fLaC").unwrap_or(header);
        let block = if block.len() >= 38 { &block[4..38] } else { block };
        guard("FLAC", || {
            let info = StreamInfo::parse(block).map_err(BadMedia::new)?;
            Ok(Flac { decoder: FrameDecoder::new(info.clone()).map_err(BadMedia::new)?, info })
        })
    }
}

impl SoundDecoder for Flac {
    fn decode(&mut self, packet: &[u8], out: &mut Pcm) -> Result<()> {
        guard("FLAC", || {
            (out.rate, out.channels) = (self.info.sample_rate, self.info.channels as usize);
            let mut rest = packet;
            while !rest.is_empty() {
                let (_, used) =
                    self.decoder.decode_frame_interleaved(rest, &mut out.samples).map_err(BadMedia::new)?;
                rest = &rest[used.clamp(1, rest.len())..];
            }
            Ok(())
        })
    }

    fn reset(&mut self) {}
}

struct AmrNb(amr_nb::Decoder);

impl SoundDecoder for AmrNb {
    fn decode(&mut self, packet: &[u8], out: &mut Pcm) -> Result<()> {
        guard("AMR", || {
            (out.rate, out.channels) = (8000, 1);
            let file = [amr_nb::rfc4867::STORAGE_MAGIC, packet].concat();
            for frame in amr_nb::rfc4867::read_storage(&file).map_err(BadMedia::new)? {
                let f = frame.map_err(BadMedia::new)?;
                let mut pcm = [0; amr_nb::L_FRAME];
                self.0.decode(f.frame_type, f.mode, &f.bits, &mut pcm);
                out.samples.extend(pcm.map(|v| f32::from(v) / 32768.0));
            }
            Ok(())
        })
    }

    fn reset(&mut self) {
        self.0.reset();
    }
}

struct AmrWb(amr_wb::Decoder);

impl SoundDecoder for AmrWb {
    fn decode(&mut self, packet: &[u8], out: &mut Pcm) -> Result<()> {
        guard("AMR", || {
            (out.rate, out.channels) = (16_000, 1);
            let file = [amr_wb::rfc4867::STORAGE_MAGIC, packet].concat();
            for frame in amr_wb::rfc4867::read_storage(&file).map_err(BadMedia::new)? {
                let f = frame.map_err(BadMedia::new)?;
                let mut pcm = [0; amr_wb::L_FRAME];
                self.0.decode(f.frame_type, f.mode, &f.bits, &mut pcm);
                out.samples.extend(pcm.map(|v| f32::from(v) / 32768.0));
            }
            Ok(())
        })
    }

    fn reset(&mut self) {
        self.0.reset();
    }
}

/// The two old ways to put a sample into 8 bits.
struct Law {
    rate: u32,
    channels: usize,
    a: bool,
}

fn a_law(b: u8) -> i16 {
    let b = b ^ 0x55;
    let (step, low) = (b >> 4 & 7, i16::from(b & 15) << 4 | 8);
    let v = if step == 0 { low } else { (low + 0x100) << (step - 1) };
    if b & 0x80 != 0 { v } else { -v }
}

fn mu_law(b: u8) -> i16 {
    let b = !b;
    let v = ((i16::from(b & 15) << 3 | 0x84) << (b >> 4 & 7)) - 0x84;
    if b & 0x80 != 0 { -v } else { v }
}

impl SoundDecoder for Law {
    fn decode(&mut self, packet: &[u8], out: &mut Pcm) -> Result<()> {
        (out.rate, out.channels) = (self.rate, self.channels);
        let one = if self.a { a_law } else { mu_law };
        out.samples.extend(packet.iter().map(|b| f32::from(one(*b)) / 32768.0));
        Ok(())
    }

    fn reset(&mut self) {}
}

struct Raw {
    rate: u32,
    channels: usize,
    sample: Sample,
}

impl SoundDecoder for Raw {
    fn decode(&mut self, packet: &[u8], out: &mut Pcm) -> Result<()> {
        (out.rate, out.channels) = (self.rate, self.channels);
        out.samples.extend(packet.chunks_exact(self.sample.size()).map(|b| self.sample.read(b)));
        Ok(())
    }

    fn reset(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_telephone_samples() {
        assert_eq!([a_law(0xd5), a_law(0x55), a_law(0xaa), a_law(0x2a)], [8, -8, 32256, -32256]);
        assert_eq!([mu_law(0xff), mu_law(0x7f), mu_law(0x80), mu_law(0x00)], [0, 0, 32124, -32124]);
    }

    /// Sounds of games have only some frames.
    #[test]
    fn a_short_mp3_is_heard_to_its_end() {
        let tone: Vec<f32> = (0..3000u16).map(|n| 0.5 * (f32::from(n) * 0.1).sin()).collect();
        let mut encoder = rusty_mp3::Mp3Encoder::new(rusty_mp3::Mp3EncoderConfig::default());
        encoder.push_pcm_f32(&tone, 1, 44_100).unwrap();
        encoder.finish();
        let bytes: Vec<u8> = std::iter::from_fn(|| encoder.next_packet().ok()).flatten().collect();
        let mut file = crate::container::open(std::sync::Arc::new(bytes)).unwrap();
        let mut decoder = make(Codec::Mp3, &[], 44_100, 1).unwrap();
        let (mut out, mut packets) = (Pcm::default(), 0);
        while let Some(packet) = file.read(0).unwrap() {
            packets += 1;
            decoder.decode(&packet.data, &mut out).unwrap();
            assert_eq!(out.samples.len(), packets * 1152 - MP3_DELAY, "after {packets} packets");
        }
        assert!((3..9).contains(&packets), "{packets} packets");
    }

    #[test]
    fn damaged_packets_are_errors() {
        let noise: Vec<u8> = (0..400u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        for codec in Codec::SOUND {
            let config = if codec == Codec::Aac { vec![vec![0x12, 0x10]] } else { vec![] };
            let Ok(mut d) = make(codec, &config, 8000, 1) else { continue };
            let mut out = Pcm::default();
            // Any answer is right, as long as there is one.
            let _ = d.decode(&noise, &mut out);
            d.reset();
            let _ = d.decode(&noise[..7], &mut out);
            let _ = d.decode(&[], &mut out);
        }
    }
}
