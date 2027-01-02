use std::collections::HashSet;
use std::sync::Arc;

use parking_lot::Mutex;

use super::work::Deep;
use super::{Composer, Gpu, open, start, texture, with};
use crate::device::{
    Attachment, Buffer, Clear, Description, Device, Kind, Rect, Region, Target, Texture, next_target_number,
};
use crate::pixels::format::{Base, Format};
use crate::show::{Piece, Pixels, Place, Scene, Source};

const SIZE: u32 = 4;

/// Each test holds this while it has a card. An app has one, and the driver of Windows that draws on the processor ends the program
/// when two cards compile their shaders at the same time.
static ONE: Mutex<()> = Mutex::new(());

fn picture(gpu: &Arc<Gpu>, format: Format) -> Arc<dyn Texture> {
    sized(gpu, format, SIZE, SIZE)
}

fn sized(gpu: &Arc<Gpu>, format: Format, width: u32, height: u32) -> Arc<dyn Texture> {
    let description = Description {
        kind: Kind::D2,
        format,
        width,
        height,
        depth: 1,
        levels: 1,
        samples: 1,
        target: true,
        storage: false,
    };
    gpu.texture(description).expect("memory for a picture")
}

fn target(picture: &Arc<dyn Texture>) -> Target {
    let texture = picture.clone();
    let color = Attachment { texture, level: 0, layer: 0, layers: 1, base: Base::Rgba };
    let number = next_target_number();
    let (width, height) = (picture.description().width, picture.description().height);
    Target { colors: vec![Some(color)], width, height, samples: 1, number, ..Target::default() }
}

/// The card of this computer, which the processor fills with commands and, if the card can do that, by writing into its memory.
fn both_ways() -> Vec<Arc<Gpu>> {
    let wish = std::env::var("BAREAPK_GL").ok();
    let plain = start::open(wish.as_deref()).map(|card| start::Card { shares: false, ..card });
    if plain.is_none() {
        eprintln!("no graphics card, so nothing is tested");
    }
    let shared = start::open_shared(wish.as_deref());
    if shared.is_none() {
        eprintln!("the processor cannot write into the memory of the card, so there is only one way");
    }
    plain.into_iter().chain(shared).map(with).collect()
}

/// The last triangle of an app can have three indices of 16 bits.
#[test]
fn all_bytes_of_a_buffer_get_to_the_card() {
    let _one = ONE.lock();
    for gpu in both_ways() {
        for len in (1..=17).chain([4095, 4102]) {
            let buffer = Arc::new(Buffer::default());
            assert!(buffer.allocate(len));
            let bytes: Vec<u8> = (0..len).map(|i| (i % 250 + 1) as u8).collect();
            buffer.write().change(0..len).copy_from_slice(&bytes);
            let size = (len as u64).next_multiple_of(4);
            let to = gpu.card.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            {
                let mut work = gpu.work.lock();
                let place = gpu.place(&mut work, &buffer, false).expect("a place on the card");
                work.encoder(&gpu).copy_buffer_to_buffer(&place.buffer, place.offset, &to, 0, size);
                work.send(&gpu);
            }
            let got = gpu.read_mapped(&to, size).expect("the bytes of the card");
            assert_eq!(got[..len], bytes, "{len} bytes, shared: {}", gpu.card.shares);
        }
        assert_eq!(gpu.take_errors(), Vec::<String>::new());
    }
}

/// An app changes a part of a large buffer in each frame, and the card still works on the frames before.
#[test]
fn a_large_buffer_changes_in_parts() {
    const LEN: usize = (1 << 20) + 6;
    const BATCHES: usize = 24;
    let _one = ONE.lock();
    for gpu in both_ways() {
        let buffer = Arc::new(Buffer::default());
        assert!(buffer.allocate(LEN));
        let size = (LEN as u64).next_multiple_of(4);
        let usage = wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST;
        let result = || {
            let descriptor = wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false };
            gpu.card.device.create_buffer(&descriptor)
        };
        let mut bytes = vec![0; LEN];
        for waits in [false, true] {
            let (mut results, mut numbers) = (Vec::new(), HashSet::new());
            for batch in 1..=BATCHES {
                let mut work = gpu.work.lock();
                // The second change comes after a command has read the first one. The last one ends with the buffer.
                let parts: &[usize] = match batch % 4 {
                    0 => &[batch * 999, 5],
                    1 => &[LEN - 77],
                    _ => &[batch * 999],
                };
                for (i, start) in parts.iter().enumerate() {
                    let part = *start..*start + 77;
                    buffer.write().change(part.clone())[part.clone()].fill((batch + i) as u8);
                    bytes[part].fill((batch + i) as u8);
                    let place = gpu.place(&mut work, &buffer, false).expect("a place on the card");
                    numbers.insert(place.number);
                    let to = result();
                    work.encoder(&gpu).copy_buffer_to_buffer(&place.buffer, place.offset, &to, 0, size);
                    results.push((to, bytes.clone()));
                }
                work.send(&gpu);
                if waits {
                    gpu.card.device.poll(wgpu::PollType::wait_indefinitely()).expect("the card works");
                }
            }
            let shared = gpu.card.shares;
            for (i, (to, wanted)) in results.iter().enumerate() {
                let got = gpu.read_mapped(to, size).expect("the bytes of the card");
                let wrong = got.iter().zip(wanted).position(|(a, b)| a != b);
                assert_eq!(wrong, None, "copy {i}, shared: {shared}, waits: {waits}");
            }
            // A command changes the only copy. In shared memory, one that the card has given back is used again.
            let few = if shared { 2..=4 } else { 1..=1 };
            assert!(!waits || few.contains(&numbers.len()), "{} copies, shared: {shared}", numbers.len());
        }
        assert_eq!(gpu.take_errors(), Vec::<String>::new());
    }
}

#[test]
fn a_wrong_command_costs_no_other_draw_after_the_first_time() {
    let _one = ONE.lock();
    let Some(gpu) = open(std::env::var("BAREAPK_GL").ok().as_deref()) else {
        eprintln!("no graphics card, so nothing is tested");
        return;
    };
    let (good, bad) = (picture(&gpu, Format::Rgba8), picture(&gpu, Format::Rgba8));
    let (good_target, bad_target) = (target(&good), target(&bad));
    let whole = Region { level: 0, at: [0; 3], size: [SIZE, SIZE, 1] };
    for red in [0.2f32, 0.4, 0.6, 0.8, 1.0] {
        let mut clear = Clear { area: Rect::new(0, 0, SIZE as i32, SIZE as i32), ..Clear::default() };
        clear.colors[0] = Some(([red.to_bits(), 0, 0, 1f32.to_bits()], 15));
        gpu.clear(&good_target, &clear);
        {
            let mut work = gpu.work.lock();
            work.part(&gpu);
            let pass = work.pass(&gpu, &bad_target, None, None, Deep::Apart).expect("a pass");
            // No card takes this one.
            pass.pass.set_viewport(-1e9, 0.0, 1.0, 1.0, 0.0, 1.0);
            work.part(&gpu);
        }
        let first = good.read(whole)[0];
        assert!(!gpu.take_errors().is_empty(), "the card has seen the wrong command");
        if red > 0.2 {
            assert_eq!(first, (red * 255.0).round() as u8);
        }
    }
}

#[test]
fn a_depth_that_nobody_looks_at_has_no_memory() {
    let _one = ONE.lock();
    let Some(gpu) = open(std::env::var("BAREAPK_GL").ok().as_deref()) else {
        eprintln!("no graphics card, so nothing is tested");
        return;
    };
    let deep = picture(&gpu, Format::Depth32Stencil8);
    let is_made = || texture::own(&deep).expect("a picture of the card").is_made();
    let mut target = target(&picture(&gpu, Format::Rgba8));
    let texture = deep.clone();
    let depth = Attachment { texture, level: 0, layer: 0, layers: 1, base: Base::DepthStencil };
    (target.depth, target.stencil) = (Some(depth.clone()), Some(depth));
    let all = Rect::new(0, 0, SIZE as i32, SIZE as i32);
    // Frames of an app that clears everything and draws without a test.
    for depth in [1.0, 0.5, 0.25] {
        let mut clear = Clear { area: all, depth: Some(depth), stencil: Some((7, 255)), ..Clear::default() };
        clear.colors[0] = Some(([0; 4], 15));
        gpu.clear(&target, &clear);
        gpu.tools().darken(&gpu, &target, 0.5, all);
        gpu.flush();
    }
    assert!(!is_made(), "a clear has made the depth");
    // A clear of a part is a draw. Outside of it, the last clear counts.
    let part = Clear { area: Rect::new(0, 0, 1, 1), depth: Some(0.75), ..Clear::default() };
    gpu.clear(&target, &part);
    assert!(is_made());
    let texels = deep.read(Region { level: 0, at: [0; 3], size: [2, 1, 1] });
    let depth = |i: usize| f32::from_le_bytes(texels[i * 8..][..4].try_into().unwrap());
    assert_eq!((depth(0), depth(1), texels[4], texels[12]), (0.75, 0.25, 7, 7));
    assert!(gpu.take_errors().is_empty());
}

#[test]
fn a_target_that_nobody_uses_has_no_memory() {
    let _one = ONE.lock();
    let Some(gpu) = open(std::env::var("BAREAPK_GL").ok().as_deref()) else {
        eprintln!("no graphics card, so nothing is tested");
        return;
    };
    let whole = Region { level: 0, at: [0; 3], size: [SIZE, SIZE, 1] };
    let is_made = |t: &Arc<dyn Texture>| texture::own(t).expect("a picture of the card").is_made();
    let (read, written, cleared) =
        (picture(&gpu, Format::Rgba8), picture(&gpu, Format::Rgba8), picture(&gpu, Format::Rgba8));
    let all = [&read, &written, &cleared];
    let target = target(&cleared);
    gpu.flush();
    assert!(!all.into_iter().any(is_made));
    // The first use of each kind makes it, and what nobody has written is empty.
    assert!(read.read(whole).iter().all(|byte| *byte == 0));
    let bytes = vec![9; (SIZE * SIZE * 4) as usize];
    written.write(whole, &bytes);
    let mut clear = Clear { area: Rect::new(0, 0, SIZE as i32, SIZE as i32), ..Clear::default() };
    clear.colors[0] = Some(([1f32.to_bits(); 4], 15));
    gpu.clear(&target, &clear);
    assert!(all.into_iter().all(is_made));
    assert!(written.read(whole) == bytes && cleared.read(whole).iter().all(|byte| *byte == 255));
    assert!(gpu.take_errors().is_empty());
}

#[test]
fn a_window_gets_the_same_pixels() {
    let _one = ONE.lock();
    for gpu in both_ways() {
        for (width, height) in [(1, 1), (5, 7), (64, 48), (257, 3)] {
            let picture = sized(&gpu, Format::Rgba8, width, height);
            let bytes: Vec<u8> = (0..width * height * 4).map(|i| (i * 31 % 251) as u8).collect();
            let row = width as usize * 4;
            for opaque in [false, true] {
                picture.write(Region { level: 0, at: [0; 3], size: [width, height, 1] }, &bytes);
                let mut got = Vec::new();
                gpu.look(&picture, opaque, &mut |seen, stride| {
                    got = seen.chunks(stride).flat_map(|r| &r[..row]).copied().collect();
                });
                // The first row of a picture is the lowest one.
                let mut wanted: Vec<u8> = bytes.chunks(row).rev().flatten().copied().collect();
                if opaque {
                    wanted.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
                }
                let wrong = got.iter().zip(&wanted).position(|(a, b)| a != b);
                let near =
                    wrong.map(|i| (i, got[i & !3..].first_chunk::<4>(), wanted[i & !3..].first_chunk::<4>()));
                assert!(got == wanted, "{width}x{height}, shared: {}, {near:?}", gpu.card.shares);
            }
        }
        assert!(gpu.take_errors().is_empty());
    }
}

/// A picture in memory.
struct Memory((u32, u32), Vec<u8>);

impl Pixels for Memory {
    fn size(&self) -> (u32, u32) {
        self.0
    }

    fn version(&self) -> u64 {
        0
    }

    fn see(&self, f: &mut dyn FnMut(&[u8])) {
        f(&self.1);
    }
}

#[test]
fn a_screen_in_a_window_is_as_sharp_as_without_a_card() {
    let _one = ONE.lock();
    let size = (90, 120);
    let bytes: Vec<u8> = (0..size.0 * size.1)
        .flat_map(|n| [(n * 37 % 251) as u8, (n / size.0 * 9) as u8, if n % 7 < 2 { 0 } else { 255 }, 255])
        .collect();
    let picture: Arc<dyn Pixels> = Arc::new(Memory(size, bytes.clone()));
    for gpu in both_ways() {
        let mut composer = Composer::new(&gpu);
        // Smaller, larger, and smaller in one direction only.
        for (width, height) in [(41, 50), (200, 260), (90, 60)] {
            let window = sized(&gpu, Format::Rgba8, width + 3, height + 5);
            let source = Source::Memory(picture.clone());
            let piece = Piece { source, x: 0, y: 0, size, alpha: 1.0, dim: 0.0 };
            let scene = Scene { width: size.0, height: size.1, pieces: vec![piece] };
            composer.draw(&scene, &target(&window), Place { left: 2, top: 4, width, height });
            let read = |at: [u32; 2], size: [u32; 2]| {
                window.read(Region { level: 0, at: [at[0], at[1], 0], size: [size[0], size[1], 1] })
            };
            let got = read([2, 4], [width, height]);
            let mut scaler = bareapk_gfx::scale::Scaler::new(size, (width, height));
            let mut row = vec![0; width as usize];
            for (y, got) in got.chunks(width as usize * 4).enumerate() {
                scaler.row(&bytes, size.0 as usize * 4, y as u32, 0..width, &mut row);
                for (x, (got, want)) in got.as_chunks::<4>().0.iter().zip(&row).enumerate() {
                    let want = want.to_be_bytes();
                    let far = (0..3).map(|c| got[c].abs_diff(want[c + 1])).max().unwrap_or(0);
                    // Both have other small numbers between the directions.
                    assert!(far <= 1, "{width}x{height} at {x},{y}: {got:?} and {want:?}");
                }
            }
            assert_eq!(read([0, 0], [1, 1])[..3], [0; 3], "the rest of the window is black");
        }
        assert!(gpu.take_errors().is_empty());
    }
}

#[test]
fn batches_keep_their_own_numbers() {
    const COUNT: u32 = 200;
    let _one = ONE.lock();
    for gpu in both_ways() {
        let picture = sized(&gpu, Format::Rgba8, COUNT, 1);
        let target = target(&picture);
        // Nobody waits for the card between them.
        for i in 0..COUNT {
            let mut clear = Clear { area: Rect::new(i as i32, 0, 1, 1), ..Clear::default() };
            clear.colors[0] = Some(([(i as f32 / 255.0).to_bits(), 0, 0, 1f32.to_bits()], 15));
            gpu.clear(&target, &clear);
            gpu.flush();
        }
        let got = picture.read(Region { level: 0, at: [0; 3], size: [COUNT, 1, 1] });
        let reds: Vec<u32> = got.iter().step_by(4).map(|r| u32::from(*r)).collect();
        assert_eq!(reds, (0..COUNT).collect::<Vec<_>>(), "shared: {}", gpu.card.shares);
        assert!(gpu.take_errors().is_empty());
    }
}
