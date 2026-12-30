//! Opens the loudspeaker and gives it silence for a second: `cargo run --example speaker`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

fn main() {
    let frames = Arc::new(AtomicUsize::new(0));
    let count = frames.clone();
    let fill = Box::new(move |out: &mut [[f32; 2]]| {
        out.fill([0.0; 2]);
        count.fetch_add(out.len(), Ordering::Relaxed);
    });
    let start = Instant::now();
    match bareapk_media::device::open(48_000, fill) {
        Ok(device) => {
            std::thread::sleep(Duration::from_secs(1));
            let (n, took) = (frames.load(Ordering::Relaxed), start.elapsed().as_secs_f64());
            println!("{n} frames in {took:.2} s, lost: {}", device.is_lost());
        }
        Err(e) => println!("{e}"),
    }
}
