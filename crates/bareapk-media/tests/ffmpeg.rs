//! Files that `ffmpeg` makes, read and decoded here and there. Pictures must have the same bytes, and sound must be the same
//! but for rounding.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use bareapk_media::codec::{Pcm, picture_decoder, sound_decoder};
use bareapk_media::container::{Container, Seek, open};

const PICTURES: &str = "testsrc2=size=352x258:rate=25:duration=2,noise=alls=10:allf=t";
const SOUND: &str =
    "aevalsrc=0.4*sin(2*PI*(300+200*t)*t)+0.05*random(0)|0.4*sin(2*PI*700*t)+0.05*random(1):s=48000:d=3";

struct Case {
    file: &'static str,
    /// Arguments that make the file from pictures and sound.
    make: &'static str,
    /// How near the sound must be, in decibels.
    near: f64,
}

const CASES: &[Case] = &[
    Case { file: "avc.mp4", make: "-map 0 -map 1 -c:v libx264 -bf 3 -c:a aac", near: 90.0 },
    Case {
        file: "parts.mp4",
        make: "-map 0 -map 1 -c:v libx264 -bf 2 -c:a aac -movflags frag_keyframe+empty_moov",
        near: 90.0,
    },
    Case { file: "fields.mkv", make: "-map 0 -vf scale=320:256 -c:v libx264 -flags +ildct+ilme", near: 0.0 },
    Case { file: "hevc.mp4", make: "-map 0 -c:v libx265 -x265-params log-level=error", near: 0.0 },
    Case {
        file: "hevc.mkv",
        make: "-map 0 -map 1 -c:v libx265 -x265-params log-level=error -c:a flac",
        near: 90.0,
    },
    Case { file: "vp8.webm", make: "-map 0 -map 1 -c:v libvpx -b:v 1M -c:a libvorbis", near: 90.0 },
    Case {
        file: "vp9.webm",
        make: "-map 0 -map 1 -c:v libvpx-vp9 -cpu-used 5 -b:v 1M -c:a libopus",
        near: 60.0,
    },
    Case {
        file: "vp9.mp4",
        make: "-map 0 -map 1 -c:v libvpx-vp9 -cpu-used 5 -b:v 1M -c:a libopus",
        near: 60.0,
    },
    Case { file: "av1.mp4", make: "-map 0 -c:v libaom-av1 -cpu-used 8 -b:v 1M", near: 0.0 },
    Case { file: "av1.mkv", make: "-map 0 -c:v libaom-av1 -cpu-used 8 -b:v 1M", near: 0.0 },
    Case { file: "sound.m4a", make: "-map 1 -c:a aac -b:a 96k", near: 90.0 },
    Case { file: "sound.aac", make: "-map 1 -c:a aac", near: 90.0 },
    Case { file: "sound.mp3", make: "-map 1 -c:a libmp3lame -b:a 128k", near: 80.0 },
    Case { file: "low.mp3", make: "-map 1 -ac 1 -ar 22050 -c:a libmp3lame -q:a 6", near: 80.0 },
    Case { file: "sound.ogg", make: "-map 1 -c:a libvorbis -q:a 3", near: 90.0 },
    Case { file: "sound.opus", make: "-map 1 -c:a libopus", near: 60.0 },
    Case { file: "sound.flac", make: "-map 1 -c:a flac", near: 90.0 },
    Case { file: "flac.ogg", make: "-map 1 -c:a flac", near: 90.0 },
    Case { file: "sound.wav", make: "-map 1 -c:a pcm_s16le", near: 90.0 },
    Case { file: "deep.wav", make: "-map 1 -c:a pcm_s24le", near: 90.0 },
    Case { file: "law.wav", make: "-map 1 -ar 8000 -c:a pcm_mulaw", near: 90.0 },
    Case { file: "raw.mov", make: "-map 1 -c:a pcm_s16le", near: 90.0 },
];

fn ffmpeg(args: &[&str]) -> Vec<u8> {
    let out = Command::new("ffmpeg").args(["-v", "error", "-nostdin", "-y"]).args(args).output().unwrap();
    assert!(out.status.success(), "ffmpeg {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    out.stdout
}

fn make(folder: &Path, case: &Case) -> PathBuf {
    let path = folder.join(case.file);
    let mut args = vec!["-f", "lavfi", "-i", PICTURES, "-f", "lavfi", "-i", SOUND, "-pix_fmt", "yuv420p"];
    args.extend(case.make.split(' '));
    args.push(path.to_str().unwrap());
    ffmpeg(&args);
    path
}

/// Decibels between a sound and its difference from another. The start may be cut off in another way.
fn nearness(ours: &[f32], theirs: &[f32], channels: usize) -> (f64, i64) {
    let score = |shift: i64, from: usize, to: usize| {
        let (mut sound, mut error) = (1e-12f64, 1e-12f64);
        for (n, own) in ours.iter().enumerate().take(to).skip(from) {
            let at = n as i64 + shift * channels as i64;
            if let Some(t) = usize::try_from(at).ok().and_then(|at| theirs.get(at)) {
                sound += f64::from(*t).powi(2);
                error += f64::from(own - t).powi(2);
            }
        }
        10.0 * (sound / error).log10()
    };
    let part = ours.len() / 2;
    let best =
        (-3000..=3000).map(|s| (score(s, part, part + 800 * channels), s)).max_by(|a, b| a.0.total_cmp(&b.0));
    let shift = best.map_or(0, |b| b.1);
    (score(shift, 4000 * channels, ours.len()), shift)
}

fn check_pictures(c: &mut dyn Container, track: usize, path: &Path) -> Result<usize, String> {
    let codec = c.tracks()[track].codec.ok_or("no decoder for the pictures")?;
    let mut decoder = picture_decoder(codec).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for part in c.tracks()[track].config.clone() {
        if codec != bareapk_media::codec::Codec::Av1 {
            decoder.decode(&part, 0, &mut out).map_err(|e| e.to_string())?;
        }
    }
    while let Some(p) = c.read(track).map_err(|e| e.to_string())? {
        decoder.decode(&p.data, p.time, &mut out).map_err(|e| e.to_string())?;
    }
    decoder.finish(&mut out).map_err(|e| e.to_string())?;
    let theirs = ffmpeg(&[
        "-i",
        path.to_str().unwrap(),
        "-map",
        "0:v",
        "-fps_mode",
        "passthrough",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "yuv420p",
        "-",
    ]);
    let size = c.tracks()[track].picture.map_or(1, |p| p.width * p.height * 3 / 2);
    if theirs.len() != out.len() * size {
        return Err(format!("{} pictures and not {}", out.len(), theirs.len() / size));
    }
    for (n, (p, t)) in out.iter().zip(theirs.chunks(size)).enumerate() {
        if p.to_planar() != t {
            return Err(format!("picture {n} differs"));
        }
        let want = n as i64 * 40_000;
        if (p.time - out[0].time - want).abs() > 1000 {
            return Err(format!("picture {n} comes at {} and not at {want}", p.time));
        }
    }
    Ok(out.len())
}

fn check_sound(c: &mut dyn Container, track: usize, path: &Path, near: f64) -> Result<f64, String> {
    let t = c.tracks()[track].clone();
    let facts = t.sound.ok_or("no facts about the sound")?;
    let codec = t.codec.ok_or("no decoder for the sound")?;
    let mut decoder =
        sound_decoder(codec, &t.config, facts.rate, facts.channels).map_err(|e| e.to_string())?;
    let mut out = Pcm::default();
    let mut last = 0;
    while let Some(p) = c.read(track).map_err(|e| e.to_string())? {
        decoder.decode(&p.data, &mut out).map_err(|e| e.to_string())?;
        last = p.time;
    }
    if (out.rate, out.channels) != (facts.rate, facts.channels) {
        return Err(format!("{} Hz and {} channels, but the file says {facts:?}", out.rate, out.channels));
    }
    if !(2_800_000..3_200_000).contains(&last)
        || t.duration.is_some_and(|d| !(2_900_000..3_200_000).contains(&d))
    {
        return Err(format!("the last packet is at {last}, and the file lasts {:?}", t.duration));
    }
    let theirs = ffmpeg(&["-i", path.to_str().unwrap(), "-map", "0:a", "-f", "f32le", "-"]);
    let theirs: Vec<f32> = theirs.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
    if out.samples.len().abs_diff(theirs.len()) > 6000 * out.channels {
        return Err(format!("{} samples and not {}", out.samples.len(), theirs.len()));
    }
    let (score, shift) = nearness(&out.samples, &theirs, out.channels);
    if score < near { Err(format!("only {score:.1} dB, moved by {shift}")) } else { Ok(score) }
}

fn check_jumps(c: &mut dyn Container, track: usize) -> Result<(), String> {
    let start = c.seek(track, 0, Seek::Before).map_err(|e| e.to_string())?.unwrap_or(0);
    for time in [1_500_000, 0, 1_000_000, 700_000].map(|t| start.max(t)) {
        let first = c
            .seek(track, time, Seek::Before)
            .map_err(|e| e.to_string())?
            .ok_or("a jump into the file finds nothing")?;
        let p = c.read(track).map_err(|e| e.to_string())?.ok_or("nothing after a jump")?;
        if p.time != first || !p.key || first > time || time - first > 2_100_000 {
            return Err(format!("a jump to {time} comes to {first}, and then to {} {}", p.time, p.key));
        }
        if c.tracks()[track].sound.is_some() && time - first > 200_000 {
            return Err(format!("a jump to {time} comes to {first} in the sound"));
        }
    }
    Ok(())
}

#[test]
fn files_are_read_as_ffmpeg_reads_them() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("skipped: ffmpeg is not installed");
        return;
    }
    let folder = std::env::temp_dir().join(format!("bareapk-media-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let only = std::env::var("CASE").ok();
    let wanted = |c: &&Case| only.as_ref().is_none_or(|o| c.file.contains(o.as_str()));
    let failed: Vec<String> = std::thread::scope(|s| {
        let jobs: Vec<_> = CASES
            .iter()
            .filter(wanted)
            .map(|case| {
                let folder = &folder;
                s.spawn(move || {
                    let path = make(folder, case);
                    let mut c = open(Arc::new(std::fs::read(&path).unwrap()))
                        .map_err(|e| format!("{}: {e}", case.file))?;
                    for n in 0..c.tracks().len() {
                        let kind = if c.tracks()[n].picture.is_some() {
                            check_pictures(&mut *c, n, &path).map(|n| format!("{n} pictures"))
                        } else {
                            check_sound(&mut *c, n, &path, case.near).map(|d| format!("sound, {d:.0} dB"))
                        };
                        let kind = kind.and_then(|k| check_jumps(&mut *c, n).map(|()| k));
                        eprintln!("{} {}: {kind:?}", case.file, c.tracks()[n].mime);
                        kind.map_err(|e| format!("{} stream {n}: {e}", case.file))?;
                    }
                    Ok::<(), String>(())
                })
            })
            .collect();
        jobs.into_iter().filter_map(|j| j.join().unwrap_or_else(|_| Err("a panic".into())).err()).collect()
    });
    let _ = std::fs::remove_dir_all(&folder);
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}
