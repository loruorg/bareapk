//! Writes pages, reads them again and compares them with the same calls on a bitmap.

use std::path::Path as File;
use std::sync::Arc;

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_gfx::canvas::{Blender, DisplayList, GlyphRun, LayerPaint, Op, Paint, ShadowLayer, Surface};
use bareapk_gfx::color::{Color, ColorSpace};
use bareapk_gfx::geom::{Matrix, Point, RRect, Rect, pt};
use bareapk_gfx::path::{Path, PathEffect};
use bareapk_gfx::raster::BlendMode;
use bareapk_gfx::shader::gradient::{Gradient, GradientKind};
use bareapk_gfx::shader::{Shader, TileMode};
use bareapk_gfx::text::{Face, FontSource, Glyph, Scaled};
use bareapk_pdf::{Page, PdfError, PdfFile, write};

const SIDE: u32 = 120;

const RED: Color = Color::new(1.0, 0.0, 0.0, 1.0);
const BLUE: Color = Color::new(0.0, 0.0, 1.0, 1.0);

fn page(ops: Vec<Op>) -> Page {
    let side = SIDE as i32;
    let list: DisplayList = ops.into_iter().collect();
    Page { width: side, height: side, content: Rect::new(0.0, 0.0, 120.0, 120.0), list: Arc::new(list) }
}

fn blank(scale: u32) -> Bitmap {
    let b = Bitmap::new(ImageInfo::rgba(SIDE * scale, SIDE * scale)).unwrap();
    b.erase(Color::WHITE);
    b
}

/// The mean difference of a page in a file and the calls that made it, from 0 to 255.
fn difference(name: &str, ops: Vec<Op>) -> f64 {
    const SCALE: u32 = 2;
    let page = page(ops);
    let m = Matrix::scale(SCALE as f32, SCALE as f32);
    let direct = blank(SCALE);
    Surface::new(&direct).draw(|c| {
        c.concat(&m);
        page.list.play(c);
    });
    let bytes = write(&[page]).unwrap();
    let file = PdfFile::open(bytes.clone()).unwrap();
    assert_eq!((file.page_count(), file.page_size(0)), (1, Ok((120.0, 120.0))));
    let shown = blank(SCALE);
    file.draw(0, &shown, &m, shown.info().bounds()).unwrap();
    if let Some(folder) = std::env::var_os("BAREAPK_PICTURES") {
        use bareapk_gfx::picture::{EncodeFormat, encode};
        std::fs::write(File::new(&folder).join(format!("{name}.pdf")), &bytes).unwrap();
        for (kind, b) in [("direct", &direct), ("pdf", &shown)] {
            let mut out = Vec::new();
            encode(b, EncodeFormat::Png, &mut out);
            std::fs::write(File::new(&folder).join(format!("{name}-{kind}.png")), out).unwrap();
        }
    }
    let (a, b) = (direct.read(), shown.read());
    let sum: u64 = a.bytes().iter().zip(b.bytes()).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
    sum as f64 / a.bytes().len() as f64
}

fn check(name: &str, ops: Vec<Op>) {
    let found = difference(name, ops);
    assert!(found < 0.6, "{name}: {found}");
}

fn fill(color: Color) -> Arc<Paint> {
    Arc::new(Paint::fill(color))
}

#[test]
fn shapes_and_clips() {
    let mut star = Path::new();
    star.move_to(pt(60.0, 10.0)).line_to(pt(90.0, 100.0)).line_to(pt(15.0, 45.0));
    star.line_to(pt(105.0, 45.0)).line_to(pt(30.0, 100.0)).close();
    let dash = PathEffect::dash(&[8.0, 4.0], 0.0).map(Arc::new);
    check(
        "shapes",
        vec![
            Op::RRect(RRect::new(Rect::new(10.0, 10.0, 60.0, 50.0), 12.0, 12.0), fill(RED)),
            Op::Save,
            Op::ClipRect(Rect::new(0.0, 0.0, 120.0, 70.0), false),
            Op::ClipRect(Rect::new(50.0, 40.0, 70.0, 60.0), true),
            Op::Path(Arc::new(star), fill(BLUE.with_alpha(0.5))),
            Op::Restore,
            Op::Concat(Matrix::rotate(10.0)),
            Op::Rect(
                Rect::new(40.0, 70.0, 100.0, 90.0),
                Arc::new(Paint { path_effect: dash, ..Paint::stroke(Color::BLACK, 3.0) }),
            ),
        ],
    );
}

#[test]
fn gradients_and_layers() {
    let gradient = |kind| {
        let made = Gradient::new(kind, &[RED, BLUE], &[], ColorSpace::SRGB, TileMode::Clamp).unwrap();
        Arc::new(Paint::with_shader(Shader::Gradient(Arc::new(made), Matrix::IDENTITY)))
    };
    let layer = LayerPaint { alpha: 0.5, ..LayerPaint::default() };
    let multiply = LayerPaint { blender: Blender::Mode(BlendMode::Multiply), ..LayerPaint::default() };
    check(
        "gradients",
        vec![
            Op::Rect(
                Rect::new(0.0, 0.0, 120.0, 40.0),
                gradient(GradientKind::Linear { from: pt(20.0, 0.0), to: pt(100.0, 0.0) }),
            ),
            Op::Circle(
                pt(60.0, 80.0),
                35.0,
                gradient(GradientKind::Radial { center: pt(60.0, 80.0), radius: 35.0 }),
            ),
            Op::SaveLayer(None, Arc::new(layer)),
            Op::Rect(Rect::new(10.0, 30.0, 50.0, 70.0), fill(Color::BLACK)),
            Op::Rect(Rect::new(30.0, 50.0, 70.0, 90.0), fill(Color::WHITE)),
            Op::Restore,
            Op::SaveLayer(None, Arc::new(multiply)),
            Op::Rect(Rect::new(70.0, 20.0, 110.0, 110.0), fill(Color::new(1.0, 1.0, 0.0, 1.0))),
            Op::RestoreToCount(1),
        ],
    );
}

#[test]
fn pictures_and_blur() {
    let b = Bitmap::new(ImageInfo::rgba(2, 2)).unwrap();
    Surface::new(&b).draw(|c| {
        c.draw_rect(&Rect::new(0.0, 0.0, 1.0, 1.0), &Paint::fill(RED));
        c.draw_rect(&Rect::new(1.0, 1.0, 2.0, 2.0), &Paint::fill(BLUE.with_alpha(0.5)));
    });
    let shadow = ShadowLayer::new(4.0, 3.0, 3.0, Color::BLACK);
    let sharp = Paint { filter_bitmap: false, ..Paint::default() };
    check(
        "pictures",
        vec![
            Op::Bitmap {
                bitmap: b,
                src: Rect::new(0.0, 0.0, 2.0, 2.0),
                dst: Rect::new(10.0, 10.0, 50.0, 50.0),
                paint: Arc::new(sharp),
            },
            Op::Rect(Rect::new(60.0, 60.0, 100.0, 100.0), Arc::new(Paint { shadow, ..Paint::fill(RED) })),
        ],
    );
}

#[test]
fn text_stays_text() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE") else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let font = File::new(&image).join("fonts/Roboto-Regular.ttf");
    let source = FontSource::from_bytes(std::fs::read(font).unwrap());
    let face = Face::new(&source, 0, &[]).unwrap();
    let mut x = 0.0;
    let glyphs = "Hello"
        .chars()
        .map(|c| {
            let id = face.glyph(c.into());
            let glyph = Glyph { font: 0, id, x, y: 0.0 };
            x += face.advance(id) / f32::from(face.units_per_em()) * 30.0;
            glyph
        })
        .collect();
    let font = Scaled { face, size: 30.0, scale_x: 1.0, skew_x: -0.25, bold: false, linear: true };
    let run = GlyphRun { fonts: vec![font], glyphs, subpixel: true, advance: x };
    let at: Point = pt(20.0, 60.0);
    check("text", vec![Op::Text(Arc::new(run), at, fill(Color::BLACK))]);
}

#[test]
fn broken_files_are_errors() {
    assert_eq!(PdfFile::open(b"no pdf".to_vec()).err(), Some(PdfError::Broken));
    let bytes = write(&[page(vec![Op::Rect(Rect::new(0.0, 0.0, 9.0, 9.0), fill(RED))])]).unwrap();
    let file = PdfFile::open(bytes.clone()).unwrap();
    assert_eq!(file.page_size(1), Err(PdfError::NoPage));
    // Whatever is cut or changed, nothing panics.
    for at in (0..bytes.len()).step_by(37) {
        let mut wrong = bytes.clone();
        wrong[at] ^= 0x15;
        for bytes in [wrong, bytes[..at].to_vec()] {
            if let Ok(file) = PdfFile::open(bytes) {
                let b = blank(1);
                let _ = file.draw(0, &b, &Matrix::IDENTITY, b.info().bounds());
            }
        }
    }
    assert_eq!(write(&[Page { width: 0, ..page(Vec::new()) }]), Err(PdfError::CannotWrite));
}
