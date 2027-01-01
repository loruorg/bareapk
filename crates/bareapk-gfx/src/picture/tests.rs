use std::sync::Arc;

use super::*;
use crate::color::Color;

/// Smooth colours with a transparent corner.
fn sample(w: u32, h: u32, alpha: bool) -> Bitmap {
    let mut b = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let a = if alpha && x < w / 4 && y < h / 4 { 0 } else { 255 };
            let k = |v: u32| if a == 0 { 0 } else { v as u8 };
            b.extend([k(x * 255 / w), k(y * 255 / h), k(128), a]);
        }
    }
    let info = ImageInfo {
        alpha: if alpha { AlphaType::Premultiplied } else { AlphaType::Opaque },
        ..ImageInfo::rgba(w, h)
    };
    Bitmap::from_bytes(info, &b).unwrap()
}

fn written(b: &Bitmap, f: EncodeFormat) -> Vec<u8> {
    let mut out = Vec::new();
    assert!(encode(b, f, &mut out), "{f:?}");
    out
}

fn worst(a: &Bitmap, b: &Bitmap) -> u8 {
    assert_eq!((a.width(), a.height()), (b.width(), b.height()));
    a.read().bytes().iter().zip(b.read().bytes()).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
}

#[test]
fn files_come_back() {
    for alpha in [false, true] {
        let b = sample(61, 43, alpha);
        for (f, format, error) in [
            (EncodeFormat::Png, FileFormat::Png, 0),
            (EncodeFormat::WebpLossless, FileFormat::Webp, 0),
            // Colours next to transparent pixels mix with the black below them.
            (EncodeFormat::WebpLossy(95), FileFormat::Webp, if alpha { 60 } else { 12 }),
            (EncodeFormat::Jpeg(95), FileFormat::Jpeg, 40),
        ] {
            if alpha && format == FileFormat::Jpeg {
                continue;
            }
            let bytes = written(&b, f);
            let info = inspect(&bytes).unwrap();
            assert_eq!((info.format, info.width, info.height, info.has_alpha), (format, 61, 43, alpha));
            let back = decode(&bytes).unwrap();
            let d = worst(&b, &back);
            assert!(d <= error, "{f:?} {alpha}: {d}");
        }
    }
}

#[test]
fn pictures_of_a_movement_share_their_memory_and_nothing_else() {
    let all: Vec<Vec<u8>> =
        (0..6).map(|n| written(&sample(200 + n * 2, 120, false), EncodeFormat::Jpeg(85))).collect();
    // One picture is still on the screen while the next ones come.
    let mut shown: Option<(Bitmap, Bitmap)> = None;
    for file in all.iter().chain(&all) {
        let (new, alone) = (decode_moving(file).unwrap(), decode(file).unwrap());
        assert!(new.info() == alone.info() && new.same_as(&alone));
        if let Some((old, as_it_was)) = shown.replace((new, alone)) {
            assert!(old.same_as(&as_it_was));
        }
    }
    // Another kind of file, one that is cut, and no file at all.
    let png = written(&sample(200, 120, true), EncodeFormat::Png);
    assert!(decode_moving(&png).unwrap().same_as(&decode(&png).unwrap()));
    let cut = &all[0][..all[0].len() * 2 / 3];
    assert!(decode_moving(cut).unwrap().same_as(&decode(cut).unwrap()));
    assert!(decode_moving(b"nothing").is_none());
}

#[test]
fn deep_colours_and_other_spaces() {
    let info =
        ImageInfo { format: PixelFormat::RgbaF16, space: ColorSpace::DISPLAY_P3, ..ImageInfo::rgba(8, 8) };
    let b = Bitmap::new(info).unwrap();
    b.erase(Color::new(0.2, 0.7, 0.3, 1.0));
    let bytes = written(&b, EncodeFormat::Png);
    let i = inspect(&bytes).unwrap();
    assert!(i.depth == Depth::Sixteen && i.space == ColorSpace::DISPLAY_P3);
    let o = DecodeOptions { format: Some(PixelFormat::RgbaF16), ..DecodeOptions::default() };
    let back = decode_with(&bytes, &o).unwrap();
    let (c, d) = (b.pixel(3, 3).unwrap(), back.pixel(3, 3).unwrap());
    assert!((c.g - d.g).abs() < 1e-3 && back.info().format == PixelFormat::RgbaF16);
    let jpeg = written(
        &sample(16, 16, false)
            .converted(ImageInfo { space: ColorSpace::DISPLAY_P3, ..*sample(16, 16, false).info() })
            .unwrap(),
        EncodeFormat::Jpeg(90),
    );
    assert_eq!(inspect(&jpeg).unwrap().space, ColorSpace::DISPLAY_P3);
    let o = DecodeOptions { space: Some(ColorSpace::SRGB), ..DecodeOptions::default() };
    assert_eq!(decode_with(&jpeg, &o).unwrap().info().space, ColorSpace::SRGB);
}

#[test]
fn smaller_and_partial_pictures() {
    let b = sample(101, 67, false);
    let png = written(&b, EncodeFormat::Png);
    let jpeg = written(&b, EncodeFormat::Jpeg(90));
    let size = |bytes: &[u8], sample| {
        let o = DecodeOptions { sample, ..DecodeOptions::default() };
        let d = decode_with(bytes, &o).unwrap();
        assert_eq!(sampled_size(&inspect(bytes).unwrap(), sample), (d.width(), d.height()));
        (d.width(), d.height())
    };
    assert_eq!((size(&png, 2), size(&png, 3), size(&png, 200)), ((50, 33), (33, 22), (1, 1)));
    assert_eq!(
        (size(&jpeg, 2), size(&jpeg, 3), size(&jpeg, 8), size(&jpeg, 6)),
        ((51, 34), (33, 22), (13, 9), (17, 11))
    );
    let o = DecodeOptions { region: Some(IRect::new(10, 20, 30, 40)), ..DecodeOptions::default() };
    let part = decode_with(&png, &o).unwrap();
    assert!(part.same_as(&b.cropped(IRect::new(10, 20, 30, 40)).unwrap()));
    let o = DecodeOptions { region: Some(IRect::new(200, 0, 210, 10)), ..DecodeOptions::default() };
    assert!(matches!(decode_with(&png, &o), Err(PictureError::BadOptions(_))));
}

#[test]
fn formats_of_bitmaps() {
    let png = written(&sample(20, 20, false), EncodeFormat::Png);
    let o = DecodeOptions { format: Some(PixelFormat::Rgb565), ..DecodeOptions::default() };
    assert_eq!(decode_with(&png, &o).unwrap().info().format, PixelFormat::Rgb565);
    let clear = written(&sample(20, 20, true), EncodeFormat::Png);
    assert_eq!(decode_with(&clear, &o).unwrap().info().format, PixelFormat::Rgba8888);
    let o = DecodeOptions { unpremultiplied: true, ..DecodeOptions::default() };
    assert_eq!(decode_with(&clear, &o).unwrap().info().alpha, AlphaType::Unpremultiplied);
}

fn bmp(bits: u16, compression: u32, palette: &[[u8; 4]], pixels: &[u8], w: i32, h: i32) -> Vec<u8> {
    let start = 54 + palette.len() as u32 * 4;
    let mut b = b"BM".to_vec();
    b.extend((start + pixels.len() as u32).to_le_bytes());
    b.extend([0; 4]);
    b.extend(start.to_le_bytes());
    b.extend(40u32.to_le_bytes());
    b.extend(w.to_le_bytes());
    b.extend(h.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(bits.to_le_bytes());
    b.extend(compression.to_le_bytes());
    b.extend((pixels.len() as u32).to_le_bytes());
    b.extend([0; 8]);
    b.extend((palette.len() as u32).to_le_bytes());
    b.extend([0; 4]);
    b.extend(palette.as_flattened());
    b.extend(pixels);
    b
}

#[test]
fn bmp_files() {
    let at = |b: &[u8], x, y| decode(b).unwrap().pixel(x, y).unwrap().to_argb();
    // Rows run from the bottom to the top.
    let f = bmp(24, 0, &[], &[1, 2, 3, 4, 5, 6, 0, 0, 7, 8, 9, 10, 11, 12, 0, 0], 2, 2);
    assert_eq!((at(&f, 0, 0), at(&f, 1, 1)), (0xff090807, 0xff060504));
    let f = bmp(24, 0, &[], &[1, 2, 3, 0, 4, 5, 6, 0], 1, -2);
    assert_eq!((at(&f, 0, 0), at(&f, 0, 1)), (0xff030201, 0xff060504));
    let palette = [[0, 0, 0, 0], [0, 0, 255, 0], [0, 255, 0, 0]];
    let f = bmp(8, 1, &palette, &[3, 1, 0, 0, 0, 3, 2, 1, 2, 0, 0, 1], 3, 2);
    assert_eq!((at(&f, 2, 1), at(&f, 0, 0), at(&f, 1, 0)), (0xffff0000, 0xff00ff00, 0xffff0000));
    let f = bmp(1, 0, &palette[..2], &[0b0100_0000, 0, 0, 0], 2, 1);
    assert_eq!((at(&f, 0, 0), at(&f, 1, 0)), (0xff000000, 0xffff0000));
    let f = bmp(16, 0, &[], &[0x1f, 0, 0, 0x7c], 2, 1);
    assert_eq!((at(&f, 0, 0), at(&f, 1, 0)), (0xff0000ff, 0xffff0000));
}

#[test]
fn moving_pictures() {
    let mut bytes = Vec::new();
    {
        let palette = [0, 0, 0, 255, 0, 0, 0, 255, 0];
        let mut e = gif::Encoder::new(&mut bytes, 4, 4, &palette).unwrap();
        e.set_repeat(gif::Repeat::Finite(2)).unwrap();
        let mut frame =
            gif::Frame { width: 4, height: 4, buffer: vec![1; 16].into(), delay: 5, ..gif::Frame::default() };
        e.write_frame(&frame).unwrap();
        frame = gif::Frame {
            width: 2,
            height: 2,
            left: 1,
            top: 1,
            buffer: vec![2; 4].into(),
            delay: 7,
            ..gif::Frame::default()
        };
        frame.dispose = gif::DisposalMethod::Previous;
        e.write_frame(&frame).unwrap();
        frame =
            gif::Frame { width: 1, height: 1, buffer: vec![2; 1].into(), delay: 0, ..gif::Frame::default() };
        e.write_frame(&frame).unwrap();
    }
    assert!(inspect(&bytes).unwrap().animated);
    let mut a = Animation::new(&bytes).unwrap();
    assert_eq!((a.frames, a.repeats, a.width()), (3, Some(2), 4));
    for _ in 0..2 {
        let frames: Vec<Frame> = std::iter::from_fn(|| a.next_frame()).collect();
        assert_eq!(frames.iter().map(|f| f.millis).collect::<Vec<_>>(), [50, 70, 100]);
        let at = |i: usize, x, y| frames[i].bitmap.pixel(x, y).unwrap().to_argb();
        assert_eq!((at(0, 1, 1), at(1, 1, 1), at(1, 0, 0)), (0xffff0000, 0xff00ff00, 0xffff0000));
        assert_eq!((at(2, 1, 1), at(2, 0, 0)), (0xffff0000, 0xff00ff00));
        a.rewind().unwrap();
    }
}

#[test]
fn small_formats() {
    let w = [0, 0, 9, 2, 0b1000_0000, 0b1000_0000, 0, 0];
    let b = decode(&w).unwrap();
    assert_eq!((b.width(), b.height()), (9, 2));
    assert_eq!(
        (b.pixel(0, 0).unwrap().r, b.pixel(1, 0).unwrap().r, b.pixel(8, 0).unwrap().r),
        (1.0, 0.0, 1.0)
    );
    // An icon with a picture of 32 bits.
    let mut dib = bmp(32, 0, &[], &[1, 2, 3, 255, 4, 5, 6, 0], 2, 2)[14..].to_vec();
    dib.extend([0; 4]);
    let mut ico = vec![0, 0, 1, 0, 1, 0, 2, 1, 0, 0, 1, 0, 32, 0];
    ico.extend((dib.len() as u32).to_le_bytes());
    ico.extend(22u32.to_le_bytes());
    ico.extend(dib);
    let b = decode(&ico).unwrap();
    assert_eq!((b.width(), b.height()), (2, 1));
    assert_eq!((b.pixel(0, 0).unwrap().to_argb(), b.pixel(1, 0).unwrap().a), (0xff030201, 0.0));
}

#[test]
fn broken_files_give_errors() {
    let b = sample(40, 40, true);
    let files = [
        written(&b, EncodeFormat::Png),
        written(&b, EncodeFormat::Jpeg(80)),
        written(&b, EncodeFormat::WebpLossy(80)),
        written(&b, EncodeFormat::WebpLossless),
        bmp(8, 1, &[[0; 4]; 4], &[3, 1, 0, 0, 0, 3, 2, 1, 2, 0, 0, 1], 3, 2),
    ];
    assert_eq!(inspect(b"").unwrap_err(), PictureError::UnknownFormat);
    // Nothing panics, whatever is missing or wrong.
    let mut seed = 7u32;
    for f in &files {
        for cut in (0..f.len()).step_by((f.len() / 40).max(1)) {
            let _ = decode(&f[..cut]);
        }
        for _ in 0..200 {
            let mut g = f.clone();
            for _ in 0..3 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                let at = (seed >> 8) as usize % g.len();
                g[at] = (seed >> 3) as u8;
            }
            if inspect(&g).is_ok_and(|i| i.width < 4000 && i.height < 4000) {
                let _ = decode(&g);
            }
        }
    }
}

#[test]
fn a_container_without_a_frame_is_an_error() {
    let mut f = Vec::new();
    let boxed = |name: &[u8; 4], body: &[u8]| {
        let mut b = (body.len() as u32 + 8).to_be_bytes().to_vec();
        b.extend(name);
        b.extend(body);
        b
    };
    f.extend(boxed(b"ftyp", b"heic\0\0\0\0mif1heic"));
    let ispe = boxed(b"ispe", &[0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 1, 0]);
    let ipma = boxed(b"ipma", &[0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 1, 1]);
    let iprp = boxed(b"iprp", &[boxed(b"ipco", &ispe), ipma].concat());
    let pitm = boxed(b"pitm", &[0, 0, 0, 0, 0, 1]);
    f.extend(boxed(b"meta", &[vec![0; 4], pitm, iprp].concat()));
    let i = inspect(&f).unwrap();
    assert_eq!((i.format, i.width, i.height), (FileFormat::Heif, 512, 256));
    assert!(matches!(decode_with(&f, &DecodeOptions::default()), Err(PictureError::Broken(..))));
}

#[test]
fn an_animation_runs_and_ends() {
    use crate::canvas::{Live, Surface};
    // Two frames of one pixel, red for 100 ms and blue for 200 ms, shown twice.
    let mut gif = Vec::new();
    {
        let mut e = gif::Encoder::new(&mut gif, 1, 1, &[255, 0, 0, 0, 0, 255]).unwrap();
        e.set_repeat(gif::Repeat::Finite(1)).unwrap();
        for (index, delay) in [(0u8, 10u16), (1, 20)] {
            let frame = gif::Frame {
                width: 1,
                height: 1,
                delay,
                buffer: vec![index].into(),
                ..gif::Frame::default()
            };
            e.write_frame(&frame).unwrap();
        }
    }
    let m = Moving::new(&gif, Shape { width: 4, height: 4, ..Shape::default() }).unwrap();
    m.look(|l| l.bounds = crate::geom::Rect::new(0.0, 0.0, 4.0, 4.0));
    let color = || {
        let b = Bitmap::new(ImageInfo::rgba(4, 4)).unwrap();
        Surface::new(&b).draw(|c| m.draw(c));
        b.pixel(2, 2).unwrap().to_argb()
    };
    let ended = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let count = ended.clone();
    m.set_listener(Some(Arc::new(move || _ = count.fetch_add(1, std::sync::atomic::Ordering::Relaxed))));
    assert_eq!((m.repeats(), color()), (Some(1), 0xffff_0000));
    assert!(m.start() && !m.start());
    let at = |ms: i64| m.advance(ms * 1_000_000, true);
    assert!(at(1000) && !at(1050) && color() == 0xffff_0000);
    assert!(at(1100) && color() == 0xff00_00ff);
    assert!(!at(1250) && at(1300) && color() == 0xffff_0000);
    assert!(at(1400) && !m.is_running());
    assert!(!at(1600));
    assert_eq!((ended.load(std::sync::atomic::Ordering::Relaxed), color()), (1, 0xff00_00ff));
}

#[test]
fn an_overlay_is_drawn_on_each_frame() {
    use crate::canvas::{Live, Op, Paint, Recorder, Surface};
    use crate::geom::Rect;
    let mut gif = Vec::new();
    {
        let mut e = gif::Encoder::new(&mut gif, 4, 4, &[255, 0, 0]).unwrap();
        let frame = gif::Frame { width: 4, height: 4, buffer: vec![0; 16].into(), ..gif::Frame::default() };
        e.write_frame(&frame).unwrap();
    }
    let mut r = Recorder::new(4, 4);
    r.push(Op::Rect(Rect::new(1.0, 1.0, 3.0, 3.0), Arc::new(Paint::fill(crate::color::Color::WHITE))));
    let shape = Shape { overlay: Some(Arc::new(r.finish())), ..Shape::default() };
    let m = Moving::new(&gif, shape).unwrap();
    m.look(|l| l.bounds = Rect::new(0.0, 0.0, 8.0, 8.0));
    let b = Bitmap::new(ImageInfo::rgba(8, 8)).unwrap();
    Surface::new(&b).draw(|c| m.draw(c));
    let at = |x, y| b.pixel(x, y).unwrap().to_argb();
    assert_eq!(
        [at(1, 1), at(2, 2), at(5, 5), at(6, 6)],
        [0xffff_0000, 0xffff_ffff, 0xffff_ffff, 0xffff_0000]
    );
}

#[test]
fn frames_of_videos_are_pictures() {
    // Red, green, blue and white, 64 x 32 pixels each.
    let files: [(&[u8], FileFormat); 2] = [
        (include_bytes!("files/four.heic"), FileFormat::Heif),
        (include_bytes!("files/four.avif"), FileFormat::Avif),
    ];
    for (file, format) in files {
        let i = inspect(file).unwrap();
        assert_eq!((i.format, i.width, i.height, i.depth), (format, 128, 64, Depth::Eight));
        let b = decode_with(file, &DecodeOptions::default()).unwrap();
        let near = |x, y, wanted: [f32; 3]| {
            let c = b.pixel(x, y).unwrap();
            let far = [c.r, c.g, c.b].iter().zip(wanted).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(far < 0.04, "{format:?} at {x}, {y}: {c:?}");
        };
        near(20, 10, [1.0, 0.0, 0.0]);
        near(100, 10, [0.0, 1.0, 0.0]);
        near(20, 50, [0.0, 0.0, 1.0]);
        near(100, 50, [1.0, 1.0, 1.0]);
        // Files that end early or have wrong bytes are errors or pictures, never faults.
        for at in (0..file.len()).step_by(7) {
            let mut wrong = file.to_vec();
            wrong[at] ^= 0x41;
            let _ = decode_with(&wrong, &DecodeOptions::default());
            let _ = decode_with(&file[..at], &DecodeOptions::default());
        }
    }
}
