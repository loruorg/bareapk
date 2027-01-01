//! Plays files without a loudspeaker and without a screen.

use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bareapk_media::container::Seek;
use bareapk_media::mixer::Mixer;
use bareapk_media::player::{Event, Options, Player};

fn make(folder: &Path, name: &str, args: &str) -> Option<Vec<u8>> {
    let path = folder.join(name);
    let inputs = "-v error -nostdin -y -f lavfi -i testsrc2=size=320x180:rate=25:duration=1 -f lavfi -i sine=frequency=440:duration=1:sample_rate=44100";
    let status =
        Command::new("ffmpeg").args(inputs.split(' ')).args(args.split(' ')).arg(&path).status().ok()?;
    assert!(status.success());
    std::fs::read(path).ok()
}

struct Run {
    player: Player,
    events: Receiver<Event>,
    shown: Arc<Mutex<Vec<i64>>>,
}

fn open(data: Vec<u8>) -> Run {
    let (tell, events) = channel();
    let tell = Mutex::new(tell);
    let tell = Box::new(move |e| {
        let _ = tell.lock().unwrap().send(e);
    });
    let player =
        Player::open(Arc::new(data), Arc::new(Mixer::new(false)), Options { group: 3, tell }).unwrap();
    let shown = Arc::new(Mutex::new(Vec::new()));
    let list = shown.clone();
    player.set_screen(Some(Arc::new(move |p, _| list.lock().unwrap().push(p.time))));
    Run { player, events, shown }
}

impl Run {
    fn wait(&self, want: Event) {
        loop {
            match self.events.recv_timeout(Duration::from_secs(10)) {
                Ok(e) if e == want => return,
                Ok(Event::Shown | Event::Moved) => {}
                other => panic!("{other:?} in place of {want:?}"),
            }
        }
    }
}

#[test]
fn files_play_to_their_end() {
    let folder = std::env::temp_dir().join(format!("bareapk-player-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let kinds = [
        ("both.mp4", "-c:v libx264 -c:a aac", true, true),
        ("both.webm", "-c:v libvpx -c:a libvorbis", true, true),
        ("pictures.mp4", "-map 0 -c:v libx264", true, false),
        ("sound.mp3", "-map 1 -c:a libmp3lame", false, true),
        ("sound.ogg", "-map 1 -c:a libvorbis", false, true),
        ("short.wav", "-map 1 -t 0.05 -c:a pcm_s16le", false, true),
    ];
    std::thread::scope(|s| {
        for (name, args, pictures, _) in kinds {
            let folder = &folder;
            s.spawn(move || {
                let Some(data) = make(folder, name, args) else {
                    eprintln!("skipped: ffmpeg is not installed");
                    return;
                };
                let length = if name == "short.wav" { 50 } else { 1000 };
                let r = open(data);
                assert_eq!((r.player.position(), r.player.is_playing()), (0, false));
                let start = Instant::now();
                r.player.start();
                r.wait(Event::Completed);
                let took = start.elapsed().as_millis() as i64;
                assert!((length * 8 / 10..length + 900).contains(&took), "{name} took {took} ms");
                let end = r.player.position() / 1000;
                assert!((end - length).abs() < 60, "{name} ends at {end}");
                assert!(!r.player.is_playing());
                if pictures {
                    let shown = std::mem::take(&mut *r.shown.lock().unwrap());
                    // A busy computer leaves some out, but never the first one.
                    let whole = shown.len() >= 10 && shown[0] < 40_000 && shown.last() > Some(&900_000);
                    assert!(whole && shown.is_sorted(), "{name}: {shown:?}");
                }

                // Again, with a jump and a pause.
                r.player.start();
                std::thread::sleep(Duration::from_millis(30));
                r.player.pause();
                if length < 1000 {
                    return;
                }
                r.player.seek(600_000, Seek::Closest);
                r.wait(Event::Moved);
                let at = r.player.position() / 1000;
                assert!((at - 600).abs() < 45, "{name} is at {at}");
                std::thread::sleep(Duration::from_millis(100));
                assert_eq!(r.player.position() / 1000, at, "{name} moves in a pause");
                if pictures {
                    let shown = r.shown.lock().unwrap().clone();
                    assert!(shown.iter().any(|t| (t - 600_000).abs() <= 40_000), "{name}: {shown:?}");
                }
                let start = Instant::now();
                r.player.start();
                r.wait(Event::Completed);
                let took = start.elapsed().as_millis();
                assert!((250..1300).contains(&took), "{name}: the rest took {took} ms");

                // Without an end.
                r.player.set_looping(true);
                r.player.start();
                std::thread::sleep(Duration::from_millis(1500));
                assert!(
                    r.player.is_playing() && r.events.try_iter().all(|e| e != Event::Completed),
                    "{name}"
                );
                let at = r.player.position() / 1000;
                assert!((100..900).contains(&at), "{name} repeats, and is at {at}");
            });
        }
    });
    let _ = std::fs::remove_dir_all(&folder);
}
