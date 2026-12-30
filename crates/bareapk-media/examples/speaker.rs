//! Plays a quiet tone for two seconds, and tells what the microphone hears meanwhile: `cargo run --example speaker`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use bareapk_media::device;
use bareapk_media::ear::Ear;

const RATE: u32 = 48_000;

fn main() -> std::io::Result<()> {
    let frames = Arc::new(AtomicUsize::new(0));
    let count = frames.clone();
    let fill = Box::new(move |out: &mut [[f32; 2]]| {
        let start = count.fetch_add(out.len(), Ordering::Relaxed);
        for (n, frame) in out.iter_mut().enumerate() {
            let turns = (start + n) as f64 * 440.0 / f64::from(RATE);
            *frame = [0.1 * (turns * std::f64::consts::TAU).sin() as f32; 2];
        }
    });
    let start = Instant::now();
    let speaker = device::open(RATE, fill);
    let ear = Ear::new(RATE, RATE as usize, |e| println!("{e}"))?;
    std::thread::sleep(Duration::from_secs(2));
    let took = start.elapsed().as_secs_f64();
    match speaker {
        Ok(speaker) => {
            let n = frames.load(Ordering::Relaxed);
            println!("{n} frames in {took:.2} s, lost: {}", speaker.is_lost());
        }
        Err(e) => println!("{e}"),
    }
    let heard = ear.take(RATE as usize);
    let loudest = heard.iter().flatten().fold(0.0f32, |a, v| a.max(v.abs()));
    // A tone goes up through zero as often as it has waves.
    let waves = heard.windows(2).filter(|w| w[0][0] < 0.0 && w[1][0] >= 0.0).count();
    println!("heard {} frames, the last {} up to {loudest:.3} with {waves} waves", ear.total(), heard.len());
    Ok(())
}
