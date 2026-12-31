//! How long the allocator takes: `speed [ROUNDS]`. Each thread keeps some hundred objects of the sizes that a session has, and
//! gives the oldest back for each new one.

use std::hint::black_box;
use std::time::Instant;

#[global_allocator]
static ALLOCATOR: bareapk_mem::Allocator = bareapk_mem::Allocator;

const KEPT: usize = 256;

fn work(seed: u32, rounds: u32) -> usize {
    let mut kept: Vec<Vec<u8>> = (0..KEPT).map(|_| Vec::new()).collect();
    let (mut x, mut bytes) = (seed | 1, 0);
    for i in 0..rounds as usize {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        let size = match x % 64 {
            0 => 4096 + (x >> 8) as usize % 16_384,
            1..8 => 256 + (x >> 8) as usize % 1024,
            _ => 16 + (x >> 8) as usize % 160,
        };
        let mut new = Vec::with_capacity(size);
        new.push(i as u8);
        bytes += size;
        kept[i % KEPT] = black_box(new);
    }
    bytes
}

fn main() {
    let rounds = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(1_000_000);
    for threads in [1, 2, 4, 6] {
        let start = Instant::now();
        let all: Vec<_> = (0..threads)
            .map(|i| bareapk_mem::spawn("speed", 1 << 20, move || work(i * 77_777 + 5, rounds)).unwrap())
            .collect();
        let bytes: usize = all.into_iter().map(|t| t.join().unwrap()).sum();
        let each = start.elapsed().as_nanos() as f64 / f64::from(rounds);
        println!("{threads} threads: {each:.0} ns for each object, {} MB in all", bytes >> 20);
    }
}
