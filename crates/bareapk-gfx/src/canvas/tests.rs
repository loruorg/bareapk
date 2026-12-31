//! Pictures whose pixels can be computed by hand.

use std::sync::Arc;

use super::*;
use crate::bitmap::{Bitmap, ImageInfo};
use crate::color::{Color, ColorSpace, Xform};
use crate::filter::{ImageFilter, Light};
use crate::geom::{IRect, Matrix, RRect, Rect, pt};
use crate::path::{Direction, Path, Stroke};
use crate::raster::{BlendMode, PixelFormat, Pool};
use crate::shader::gradient::{Gradient, GradientKind};
use crate::shader::{Shader, TileMode};

fn white(w: u32, h: u32) -> Bitmap {
    let b = Bitmap::new(ImageInfo::rgba(w, h)).unwrap();
    b.erase(Color::WHITE);
    b
}

fn argb(b: &Bitmap, x: u32, y: u32) -> u32 {
    b.pixel(x, y).unwrap().to_argb()
}

fn draw(w: u32, h: u32, f: impl FnOnce(&mut Painter)) -> Bitmap {
    let b = white(w, h);
    Surface::new(&b).draw(f);
    b
}

const RED: Color = Color::new(1.0, 0.0, 0.0, 1.0);
const BLUE: Color = Color::new(0.0, 0.0, 1.0, 1.0);

#[test]
fn half_covered_pixels() {
    let b = draw(10, 10, |c| c.draw_rect(&Rect::new(2.0, 2.5, 5.0, 6.0), &Paint::fill(Color::BLACK)));
    assert_eq!((argb(&b, 2, 2), argb(&b, 2, 3), argb(&b, 5, 3)), (0xff7f7f7f, 0xff000000, 0xffffffff));
    let sharp = Paint { anti_alias: false, ..Paint::default() };
    let b = draw(10, 10, |c| c.draw_rect(&Rect::new(2.4, 2.6, 5.6, 6.0), &sharp));
    assert_eq!((argb(&b, 2, 3), argb(&b, 2, 2), argb(&b, 5, 3)), (0xff000000, 0xffffffff, 0xff000000));
}

#[test]
fn clips_nest_and_come_back() {
    let b = draw(20, 20, |c| {
        c.save();
        assert!(c.clip_rect(&Rect::new(2.0, 2.0, 12.0, 12.0), false));
        c.save();
        c.clip_path(&Path::from_rect(Rect::new(4.0, 4.0, 6.0, 6.0)), true);
        c.draw_color(RED, BlendMode::SrcOver);
        c.restore();
        assert_eq!(c.device_clip(), IRect::new(2, 2, 12, 12));
        c.translate(100.0, 0.0);
        assert!(c.quick_reject(&Rect::new(0.0, 0.0, 10.0, 10.0)));
        c.restore();
        assert!(!c.restore());
        c.draw_rect(&Rect::new(15.0, 15.0, 16.0, 16.0), &Paint::fill(BLUE));
    });
    let at = |x, y| argb(&b, x, y);
    assert_eq!(
        (at(1, 5), at(2, 5), at(5, 5), at(11, 11), at(12, 11)),
        (0xffffffff, 0xffff0000, 0xffffffff, 0xffff0000, 0xffffffff)
    );
    assert_eq!(at(15, 15), 0xff0000ff);
}

#[test]
fn a_step_leaves_the_rest_alone() {
    // The same steps, each by itself and all together.
    let steps = |c: &mut Painter, i: i32| {
        let at = pt((i * 37 % 200) as f32, (i * 53 % 300) as f32);
        c.save();
        c.clip_rect(&Rect::new(10.0, 5.0, 190.0, 280.0), i % 3 == 0);
        let paint = Paint::fill(Color::new((i % 5) as f32 / 5.0, 0.5, 0.2, 0.7));
        if i % 4 == 0 {
            c.save_layer(None, &LayerPaint { alpha: 0.5, ..LayerPaint::default() });
            c.draw_rect(&Rect::new(at.x, at.y, at.x + 30.0, at.y + 9.5), &paint);
            c.restore();
        } else {
            c.draw_circle(at, 4.0 + i as f32, &paint);
        }
        c.restore();
    };
    let (alone, together) = (white(200, 300), white(200, 300));
    let mut surface = Surface::new(&alone);
    (0..40).for_each(|i| surface.draw(|c| steps(c, i)));
    let mut painter = Surface::new(&together);
    painter.draw(|c| (0..40).for_each(|i| steps(c, i)));
    assert!(alone.same_as(&together));
    let before = alone.generation();
    surface.draw(|c| c.draw_circle(pt(-50.0, 10.0), 5.0, &Paint::fill(RED)));
    assert_eq!(alone.generation(), before, "nothing was painted");
}

#[test]
fn layers_mix_as_a_whole() {
    let b = draw(20, 20, |c| {
        c.save_layer(None, &LayerPaint { alpha: 0.5, ..LayerPaint::default() });
        c.draw_rect(&Rect::new(0.0, 0.0, 10.0, 10.0), &Paint::fill(RED));
        c.draw_rect(&Rect::new(5.0, 0.0, 15.0, 10.0), &Paint::fill(BLUE));
        c.restore();
    });
    assert_eq!((argb(&b, 2, 2), argb(&b, 7, 2), argb(&b, 12, 2)), (0xffff7f7f, 0xff7f7fff, 0xff7f7fff));
    // A mask as a second layer: what the first one has is kept only where the second one paints.
    let b = draw(20, 20, |c| {
        c.save_layer(None, &LayerPaint::default());
        c.draw_color(RED, BlendMode::SrcOver);
        c.save_layer(None, &LayerPaint { blender: Blender::Mode(BlendMode::DstIn), ..LayerPaint::default() });
        c.draw_rect(&Rect::new(5.0, 5.0, 10.0, 10.0), &Paint::fill(Color::BLACK));
        c.restore();
        c.restore();
    });
    assert_eq!((argb(&b, 7, 7), argb(&b, 12, 7), argb(&b, 7, 2)), (0xffff0000, 0xffffffff, 0xffffffff));
}

#[test]
fn a_filtered_layer_sees_pixels_outside_of_the_clip() {
    let shift = ImageFilter::Offset { dx: 30.0, dy: 0.0, input: None };
    let b = draw(20, 20, |c| {
        let p = LayerPaint { image_filter: Some(Arc::new(shift)), ..LayerPaint::default() };
        c.save_layer(None, &p);
        c.draw_rect(&Rect::new(-20.0, 5.0, -15.0, 10.0), &Paint::fill(RED));
        c.restore();
    });
    assert_eq!((argb(&b, 12, 7), argb(&b, 5, 7)), (0xffff0000, 0xffffffff));
}

#[test]
fn strokes_and_fills_join() {
    for dir in [Direction::Clockwise, Direction::CounterClockwise] {
        let mut path = Path::new();
        path.add_circle(pt(20.0, 20.0), 10.0, dir);
        let mut p = Paint::stroke(Color::BLACK, 6.0);
        p.style = Style::FillAndStroke;
        let b = draw(40, 40, |c| c.draw_path(&path, &p));
        for r in 0..12 {
            assert_eq!(argb(&b, 20 + r, 20), 0xff000000, "{dir:?} {r}");
        }
        assert_eq!(argb(&b, 34, 20), 0xffffffff);
    }
    let hair =
        Paint { stroke: Stroke { width: 0.0, ..Stroke::default() }, ..Paint::stroke(Color::BLACK, 0.0) };
    let b = draw(20, 20, |c| {
        c.concat(&Matrix::scale(10.0, 10.0));
        c.draw_line(pt(0.0, 0.55), pt(2.0, 0.55), &hair);
    });
    assert_eq!((argb(&b, 5, 5), argb(&b, 5, 6), argb(&b, 5, 4)), (0xff000000, 0xffffffff, 0xffffffff));
}

/// A picture with many kinds of steps.
fn busy(c: &mut Painter) {
    let g = Gradient::new(
        GradientKind::Radial { center: pt(100.0, 100.0), radius: 90.0 },
        &[RED, BLUE, Color::new(0.0, 1.0, 0.0, 0.3)],
        &[],
        crate::color::ColorSpace::SRGB,
        TileMode::Mirror,
    );
    c.draw_paint(&Paint::with_shader(Shader::Gradient(Arc::new(g.unwrap()), Matrix::IDENTITY)));
    c.save();
    c.clip_rrect(&RRect::new(Rect::new(20.0, 20.0, 180.0, 170.0), 30.0, 30.0), false);
    c.concat(&Matrix::rotate(11.0));
    for i in 0..12 {
        let x = i as f32 * 14.0;
        let mode = BlendMode::ALL[i * 2 + 3];
        let color = Color::new(0.1 * i as f32, 0.5, 0.9 - 0.05 * i as f32, 0.7);
        c.draw_circle(pt(x + 20.0, 60.0 + x * 0.4), 25.0, &Paint::fill(color).with_blend(mode));
        c.draw_line(pt(0.0, x), pt(200.0, 180.0 - x), &Paint::stroke(color, 0.4 * i as f32));
    }
    c.restore();
    let r = RRect::new(Rect::new(40.0, 120.0, 120.0, 160.0), 8.0, 8.0);
    let dark = (Color::BLACK.with_alpha(0.1), Color::BLACK.with_alpha(0.3));
    c.draw_shadow(&Path::from_rrect(&r), Some(&r), 10.0, &Light::default(), dark, false);
    c.save_layer(
        Some(&Rect::new(30.0, 100.0, 190.0, 190.0)),
        &LayerPaint { alpha: 0.8, ..LayerPaint::default() },
    );
    c.draw_rrect(&r, &Paint::fill(Color::WHITE));
    c.draw_rrect(&r.offset(50.3, 10.7), &Paint::fill(RED));
    c.restore();
    // The edge of a list that fades out.
    let count = c.save_behind(&Rect::new(60.0, 150.0, 140.0, 195.0));
    c.draw_rect(&Rect::new(50.0, 160.0, 130.0, 190.0), &Paint::fill(BLUE));
    c.restore_behind(count, &Paint::fill(Color::BLACK.with_alpha(0.4)).with_blend(BlendMode::DstOut));
}

fn picture(format: PixelFormat, pool: &'static Pool, band: i32) -> Vec<u8> {
    let info = ImageInfo::rgba(200, 200).with_format(format);
    let mut p = Painter::new(&info, info.bounds());
    busy(&mut p);
    let mut bytes = vec![0; info.stride() * 200];
    let mut r = Renderer::new(pool);
    r.band = band;
    r.draw(&p, &mut bytes, info.stride(), &[info.bounds()]);
    bytes
}

fn worst(a: &[u8], b: &[u8]) -> u8 {
    a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
}

#[test]
fn bands_and_threads_do_not_change_the_picture() {
    let alone: &'static Pool = Box::leak(Box::new(Pool::new(0)));
    let many: &'static Pool = Box::leak(Box::new(Pool::new(3)));
    let whole = picture(PixelFormat::Rgba8888, alone, 200);
    for band in [1, 7, 32, 64] {
        for pool in [alone, many] {
            let d = worst(&whole, &picture(PixelFormat::Rgba8888, pool, band));
            assert!(d <= 2, "band {band}: {d}");
        }
    }
}

#[test]
fn portable_code_gives_the_same_picture() {
    let pool: &'static Pool = Box::leak(Box::new(Pool::new(0)));
    for format in [PixelFormat::Rgba8888, PixelFormat::RgbaF16, PixelFormat::Rgb565] {
        let fast = picture(format, pool, 32);
        crate::raster::force_portable(true);
        let plain = picture(format, pool, 32);
        crate::raster::force_portable(false);
        assert_eq!(worst(&fast, &plain), 0, "{format:?}");
    }
}

#[test]
fn only_the_damaged_part_changes() {
    let info = ImageInfo::rgba(200, 200);
    let mut p = Painter::new(&info, info.bounds());
    busy(&mut p);
    let r = Renderer::default();
    let mut whole = vec![0; info.stride() * 200];
    r.draw(&p, &mut whole, info.stride(), &[info.bounds()]);
    let mut part = vec![7u8; whole.len()];
    let damage = [IRect::new(30, 40, 90, 75), IRect::new(100, 60, 170, 130)];
    r.draw(&p, &mut part, info.stride(), &damage);
    for y in 0..200 {
        for x in 0..200 {
            let i = (y * 200 + x) as usize * 4;
            // The start differs (7 instead of 0), and the gradient lets some of it through.
            if damage.iter().any(|d| d.contains_point(x, y)) {
                assert!(worst(&part[i..i + 4], &whole[i..i + 4]) <= 8, "{x} {y}");
            } else {
                assert_eq!(part[i..i + 4], [7; 4], "{x} {y}");
            }
        }
    }
}

#[test]
fn formats_agree() {
    let pool: &'static Pool = Box::leak(Box::new(Pool::new(0)));
    let a = picture(PixelFormat::Rgba8888, pool, 32);
    let info = ImageInfo::rgba(200, 200).with_format(PixelFormat::RgbaF16);
    let f = Bitmap::from_bytes(info, &picture(PixelFormat::RgbaF16, pool, 32)).unwrap();
    let f = f.converted(ImageInfo::rgba(200, 200)).unwrap();
    let d = worst(&a, f.read().bytes());
    assert!(d <= 6, "{d}");
}

#[test]
fn a_bitmap_can_be_drawn_on_itself() {
    let b = white(20, 20);
    let mut s = Surface::new(&b);
    s.draw(|c| c.draw_rect(&Rect::new(0.0, 0.0, 5.0, 5.0), &Paint::fill(RED)));
    let copy = b.clone();
    s.draw(|c| c.draw_bitmap(&copy, 10.0, 10.0, &Paint::default()));
    assert_eq!((argb(&b, 12, 12), argb(&b, 16, 16)), (0xffff0000, 0xffffffff));
}

#[test]
fn the_matrix_of_a_pair_of_shaders_works_first() {
    let picture = Bitmap::new(ImageInfo::rgba(12, 12)).unwrap();
    Surface::new(&picture).draw(|c| {
        c.draw_color(Color::from_argb(0xffff_0000), BlendMode::Src);
        c.draw_rect(&Rect::new(4.0, 4.0, 8.0, 8.0), &Paint::fill(Color::from_argb(0xff00_ff00)));
    });
    let image = |bitmap: &Bitmap, local: Matrix| {
        Arc::new(Shader::Image {
            bitmap: bitmap.clone(),
            tile: (TileMode::Clamp, TileMode::Clamp),
            filter: crate::shader::Filter::Nearest,
            local,
        })
    };
    let pair = Shader::Compose {
        dst: image(&white(1, 1), Matrix::IDENTITY),
        src: image(&picture, Matrix::scale(0.5, 0.5)),
        mode: BlendMode::SrcOver,
        local: Matrix::translate(-4.0, -4.0),
    };
    let b = draw(6, 6, |c| c.draw_paint(&Paint::with_shader(pair)));
    let green = |x, y| argb(&b, x, y) == 0xff00_ff00;
    assert!(green(0, 0) && green(1, 1) && !green(2, 1) && !green(1, 2));
}

#[test]
fn colours_beyond_the_target_are_cut_before_they_mix() {
    let p3 = |r, g, b| Xform::new(&ColorSpace::DISPLAY_P3, &ColorSpace::SRGB).color(Color::new(r, g, b, 1.0));
    let b = draw(1, 1, |c| {
        c.draw_color(p3(0.0, 1.0, 0.0), BlendMode::SrcOver);
        c.draw_color(p3(1.0, 0.0, 0.0), BlendMode::Plus);
    });
    assert_eq!(argb(&b, 0, 0), 0xffff_ff00);
}

#[test]
fn a_drawing_keeps_the_pixels_that_it_began_with() {
    let (below, source) = (white(8, 8), white(4, 4));
    source.erase(RED);
    let mut surface = Surface::new(&below);
    // The layer is open, so nothing is drawn yet.
    surface.draw(|c| {
        c.save_layer(None, &LayerPaint::default());
        c.draw_bitmap(&source, 0.0, 0.0, &Paint::default());
    });
    // The same thread changes the picture, and draws into it.
    source.erase(BLUE);
    Surface::new(&source).draw(|c| c.draw_bitmap(&below, 0.0, 0.0, &Paint::default()));
    surface.draw(|c| c.restore());
    assert_eq!((argb(&below, 1, 1), argb(&below, 5, 5)), (0xffff0000, 0xffffffff));
    assert_eq!(argb(&source, 1, 1), 0xffffffff);
}

#[test]
fn threads_draw_bitmaps_into_each_other() {
    let (a, b) = (white(60, 60), white(60, 60));
    let into = |to: &Bitmap, from: &Bitmap| {
        for i in 0..1000 {
            Surface::new(to).draw(|c| c.draw_bitmap(from, (i % 7) as f32, 0.0, &Paint::default()));
        }
    };
    std::thread::scope(|s| {
        s.spawn(|| into(&a, &b));
        s.spawn(|| into(&b, &a));
        s.spawn(|| {
            for _ in 0..1000 {
                let mut surface = Surface::new(&b);
                surface.draw(|c| {
                    c.save_layer(None, &LayerPaint::default());
                    c.draw_bitmap(&a, 0.0, 0.0, &Paint::default());
                });
                a.erase(Color::WHITE);
                surface.draw(|c| c.restore());
            }
        });
    });
    assert_eq!((argb(&a, 30, 30), argb(&b, 30, 30)), (0xffffffff, 0xffffffff));
}
