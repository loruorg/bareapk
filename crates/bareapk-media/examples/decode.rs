//! Decodes every stream of a file as fast as it can, and tells how long that takes: `cargo run --release --example decode FILE`.

use std::sync::Arc;
use std::time::Instant;

use bareapk_media::codec::{BadMedia, Codec, Pcm, picture_decoder, sound_decoder};
use bareapk_media::container::open;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("the name of a file is missing")?;
    let mut file = open(Arc::new(std::fs::read(&path)?))?;
    for (n, track) in file.tracks().to_vec().into_iter().enumerate() {
        let Some(codec) = track.codec else { continue };
        // Reading the file does not count.
        let packets =
            std::iter::from_fn(|| file.read(n).transpose()).collect::<Result<Vec<_>, BadMedia>>()?;
        let start = Instant::now();
        let mut count = 0;
        let what = if let Some(sound) = track.sound {
            let mut decoder = sound_decoder(codec, &track.config, sound.rate, sound.channels)?;
            for p in &packets {
                let mut pcm = Pcm::default();
                decoder.decode(&p.data, &mut pcm)?;
                count += pcm.samples.len() / pcm.channels.max(1);
            }
            "frames of sound"
        } else {
            let mut decoder = picture_decoder(codec)?;
            let mut out = Vec::new();
            // AV1 has its headers in the packets.
            for part in track.config.iter().filter(|_| codec != Codec::Av1) {
                decoder.decode(part, 0, &mut out)?;
            }
            for p in &packets {
                decoder.decode(&p.data, p.time, &mut out)?;
                count += out.drain(..).count();
            }
            decoder.finish(&mut out)?;
            count += out.len();
            "pictures"
        };
        let took = start.elapsed().as_secs_f64();
        println!("{}: {count} {what} in {took:.2} s, {:.0} in a second", track.mime, count as f64 / took);
    }
    Ok(())
}
