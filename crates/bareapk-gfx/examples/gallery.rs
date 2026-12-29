//! Draws samples of everything the canvas can do: `cargo run --example gallery -- <folder>`.

use std::error::Error;
use std::path::Path as FilePath;
use std::sync::Arc;

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_gfx::canvas::{
    GlyphRun, LayerPaint, Paint, Painter, ShadowLayer, Style, Surface, VertexMode, Vertices,
};
use bareapk_gfx::color::{Color, ColorFilter, ColorSpace};
use bareapk_gfx::filter::{BlurStyle, ImageFilter, Light, MaskFilter};
use bareapk_gfx::geom::{Matrix, RRect, Rect, pt};
use bareapk_gfx::path::{Cap, Direction, Join, Path, PathEffect, Stroke};
use bareapk_gfx::raster::BlendMode;
use bareapk_gfx::shader::gradient::{Gradient, GradientKind};
use bareapk_gfx::shader::runtime::{Kind, Program, RuntimeEffect, UniformKind};
use bareapk_gfx::shader::{Filter, Shader, TileMode};
use bareapk_gfx::text::{Bidi, EndEdit, FontStyle, Layout, StartEdit, SystemFonts, TextStyle};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const RED: Color = Color::new(0.9, 0.2, 0.15, 1.0);
const GREEN: Color = Color::new(0.1, 0.65, 0.3, 1.0);
const BLUE: Color = Color::new(0.15, 0.35, 0.9, 1.0);

fn save(b: &Bitmap, file: &FilePath) -> Result<()> {
    let out = std::io::BufWriter::new(std::fs::File::create(file)?);
    let mut e = png::Encoder::new(out, b.width(), b.height());
    e.set_color(png::ColorType::Rgba);
    let straight = b
        .converted(ImageInfo { alpha: bareapk_gfx::bitmap::AlphaType::Unpremultiplied, ..*b.info() })
        .ok_or("no memory")?;
    e.write_header()?.write_image_data(straight.read().bytes())?;
    Ok(())
}

fn page(w: u32, h: u32, draw: impl FnOnce(&mut Painter) -> Result<()>) -> Result<Bitmap> {
    let b = Bitmap::new(ImageInfo::rgba(w, h)).ok_or("no memory")?;
    b.erase(Color::WHITE);
    Surface::new(&b).draw(draw)?;
    Ok(b)
}

fn star(cx: f32, cy: f32, r: f32) -> Path {
    let mut p = Path::new();
    for i in 0..5 {
        let a = (i as f32 * 144.0 - 90.0).to_radians();
        let q = pt(cx + r * a.cos(), cy + r * a.sin());
        if i == 0 {
            p.move_to(q)
        } else {
            p.line_to(q)
        };
    }
    p.close();
    p
}

fn shapes(c: &mut Painter) -> Result<()> {
    c.draw_rect(&Rect::new(10.3, 10.6, 90.2, 60.4), &Paint::fill(RED));
    c.draw_rrect(&RRect::new(Rect::new(110.0, 10.0, 190.0, 60.0), 16.0, 16.0), &Paint::fill(GREEN));
    c.draw_circle(pt(240.0, 35.0), 25.0, &Paint::fill(BLUE));
    c.draw_path(&star(310.0, 38.0, 30.0), &Paint::fill(RED));
    let mut s = star(380.0, 38.0, 30.0);
    s.fill = bareapk_gfx::path::FillType::EvenOdd;
    c.draw_path(&s, &Paint::fill(RED));
    for (i, (cap, join)) in [(Cap::Butt, Join::Miter), (Cap::Round, Join::Round), (Cap::Square, Join::Bevel)]
        .into_iter()
        .enumerate()
    {
        let mut p = Paint::stroke(BLUE, 14.0);
        p.stroke = Stroke { width: 14.0, cap, join, miter: 4.0 };
        let x = 20.0 + i as f32 * 100.0;
        let mut path = Path::new();
        path.move_to(pt(x, 140.0)).line_to(pt(x + 30.0, 90.0)).line_to(pt(x + 60.0, 140.0));
        c.draw_path(&path, &p);
        let thin = Paint { anti_alias: i > 0, ..Paint::stroke(Color::BLACK, 0.0) };
        c.draw_path(&path, &thin);
    }
    let mut curve = Path::new();
    curve.move_to(pt(320.0, 140.0)).cubic_to(pt(340.0, 60.0), pt(420.0, 220.0), pt(430.0, 90.0));
    let mut p = Paint::stroke(GREEN, 6.0);
    p.path_effect = PathEffect::dash(&[14.0, 8.0], 0.0).map(Arc::new);
    c.draw_path(&curve, &p);
    c.draw_arc(&Rect::new(10.0, 160.0, 90.0, 240.0), -30.0, 250.0, true, &Paint::fill(RED));
    c.draw_arc(&Rect::new(110.0, 160.0, 190.0, 240.0), -30.0, 250.0, false, &Paint::stroke(RED, 8.0));
    let mut both = Paint::stroke(Color::new(0.2, 0.2, 0.8, 0.5), 10.0);
    both.style = Style::FillAndStroke;
    c.draw_path(&star(250.0, 200.0, 36.0), &both);
    let mut ring = Path::new();
    ring.add_circle(pt(340.0, 200.0), 36.0, Direction::CounterClockwise);
    c.draw_path(&ring, &both);
    let mut round = Paint::fill(GREEN);
    round.path_effect = Some(Arc::new(PathEffect::Corner { radius: 12.0 }));
    c.draw_rect(&Rect::new(390.0, 165.0, 450.0, 235.0), &round);
    Ok(())
}

fn colors(c: &mut Painter) -> Result<()> {
    let stops = [RED, Color::new(1.0, 0.9, 0.2, 1.0), GREEN, BLUE];
    let kinds = [
        GradientKind::Linear { from: pt(20.0, 20.0), to: pt(70.0, 50.0) },
        GradientKind::Radial { center: pt(45.0, 45.0), radius: 30.0 },
        GradientKind::Sweep { center: pt(45.0, 45.0) },
        GradientKind::Focal {
            start: pt(30.0, 40.0),
            start_radius: 4.0,
            end: pt(50.0, 45.0),
            end_radius: 30.0,
        },
    ];
    for (y, tile) in
        [TileMode::Clamp, TileMode::Repeat, TileMode::Mirror, TileMode::Decal].into_iter().enumerate()
    {
        for (x, kind) in kinds.into_iter().enumerate() {
            c.save();
            c.translate(x as f32 * 95.0, y as f32 * 95.0);
            let g = Gradient::new(kind, &stops, &[], ColorSpace::SRGB, tile).ok_or("gradient")?;
            c.draw_rect(
                &Rect::new(5.0, 5.0, 90.0, 90.0),
                &Paint::with_shader(Shader::Gradient(Arc::new(g), Matrix::IDENTITY)),
            );
            c.restore();
        }
    }
    let text = "uniform float2 size; layout(color) uniform half4 tint;
        half4 main(float2 p) {
            float2 q = (p - size * 0.5) / size.y;
            float v = 0.0;
            for (int i = 0; i < 6; i++) { v += sin(length(q) * 30.0 + float(i)) * 0.1; q = abs(q) * 1.4 - 0.3; }
            return half4(mix(float3(0.1, 0.1, 0.3), tint.rgb, saturate(v + 0.5)), 1);
        }";
    let mut e = RuntimeEffect::new(Arc::new(Program::compile(text, Kind::Shader)?));
    e.set("size", UniformKind::Float, &[90.0, 370.0]).map_err(|e| format!("{e:?}"))?;
    e.set("tint", UniformKind::Color, &[1.0, 0.6, 0.1, 1.0]).map_err(|e| format!("{e:?}"))?;
    c.save();
    c.translate(385.0, 5.0);
    c.draw_rect(
        &Rect::new(0.0, 0.0, 90.0, 370.0),
        &Paint::with_shader(Shader::Runtime(Arc::new(e), Matrix::IDENTITY)),
    );
    c.restore();
    Ok(())
}

fn blends(c: &mut Painter) -> Result<()> {
    for (i, mode) in BlendMode::ALL.into_iter().enumerate() {
        let (x, y) = ((i % 8) as f32 * 60.0 + 5.0, (i / 8) as f32 * 60.0 + 5.0);
        c.save();
        c.translate(x, y);
        c.save_layer(Some(&Rect::new(0.0, 0.0, 50.0, 50.0)), &LayerPaint::default());
        c.draw_circle(pt(20.0, 20.0), 18.0, &Paint::fill(Color::new(0.95, 0.7, 0.1, 1.0)));
        let mut p = Paint::fill(Color::new(0.1, 0.4, 0.8, 0.8)).with_blend(mode);
        p.anti_alias = true;
        c.draw_rect(&Rect::new(18.0, 18.0, 48.0, 48.0), &p);
        c.restore();
        c.restore();
    }
    Ok(())
}

fn effects(c: &mut Painter) -> Result<()> {
    for (i, style) in
        [BlurStyle::Normal, BlurStyle::Solid, BlurStyle::Outer, BlurStyle::Inner].into_iter().enumerate()
    {
        let mut p = Paint::fill(BLUE);
        p.mask_filter = MaskFilter::blur(12.0, style);
        c.draw_path(&star(55.0 + i as f32 * 100.0, 55.0, 36.0), &p);
    }
    let mut p = Paint::fill(RED);
    p.mask_filter = MaskFilter::emboss([1.0, 1.0, 1.0], 0.4, 0.4, 6.0);
    c.draw_rrect(&RRect::new(Rect::new(420.0, 20.0, 490.0, 90.0), 14.0, 14.0), &p);
    let mut p = Paint::fill(GREEN);
    p.shadow = ShadowLayer::new(8.0, 4.0, 6.0, Color::new(0.0, 0.0, 0.0, 0.6));
    c.draw_circle(pt(55.0, 160.0), 30.0, &p);
    let light = Light::default();
    let dark = (Color::new(0.0, 0.0, 0.0, 0.039), Color::new(0.0, 0.0, 0.0, 0.19));
    for (i, z) in [4.0f32, 12.0, 40.0].into_iter().enumerate() {
        let r = RRect::new(Rect::from_size(120.0 + i as f32 * 100.0, 130.0, 70.0, 60.0), 10.0, 10.0);
        c.draw_shadow(&Path::from_rrect(&r), Some(&r), z, &light, dark, false);
        c.draw_rrect(&r, &Paint::fill(Color::WHITE));
    }
    let s = star(455.0, 160.0, 34.0);
    c.draw_shadow(&s, None, 16.0, &light, dark, false);
    c.draw_path(&s, &Paint::fill(Color::WHITE));
    let sigma = 5.0;
    let blur = ImageFilter::Blur { sigma_x: sigma, sigma_y: sigma, edge: TileMode::Decal, input: None };
    let layer = LayerPaint { image_filter: Some(Arc::new(blur)), ..LayerPaint::default() };
    c.save_layer(None, &layer);
    c.draw_path(&star(60.0, 260.0, 40.0), &Paint::fill(RED));
    c.restore();
    let gray = ColorFilter::Matrix([
        0.3, 0.6, 0.1, 0.0, 0.0, 0.3, 0.6, 0.1, 0.0, 0.0, 0.3, 0.6, 0.1, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0,
    ]);
    c.save_layer(
        None,
        &LayerPaint { color_filter: Some(Arc::new(gray)), alpha: 0.7, ..LayerPaint::default() },
    );
    c.draw_path(&star(160.0, 260.0, 40.0), &Paint::fill(RED));
    c.draw_circle(pt(180.0, 270.0), 20.0, &Paint::fill(GREEN));
    c.restore();
    c.save();
    c.clip_rrect(&RRect::new(Rect::new(220.0, 220.0, 300.0, 300.0), 24.0, 24.0), false);
    c.clip_path(&star(260.0, 262.0, 20.0), true);
    c.draw_color(BLUE, BlendMode::SrcOver);
    c.restore();
    let v = Vertices {
        mode: VertexMode::Fan,
        points: vec![
            pt(360.0, 260.0),
            pt(320.0, 220.0),
            pt(400.0, 220.0),
            pt(400.0, 300.0),
            pt(320.0, 300.0),
            pt(320.0, 220.0),
        ],
        texture: Vec::new(),
        colors: vec![Color::WHITE, RED, GREEN, BLUE, Color::BLACK, RED],
        indices: Vec::new(),
    };
    c.draw_vertices(&v, BlendMode::Modulate, &Paint::default());
    Ok(())
}

fn images(c: &mut Painter) -> Result<()> {
    let mut bytes = Vec::new();
    for y in 0..32u32 {
        for x in 0..32u32 {
            let on = (x / 4 + y / 4) % 2 == 0;
            bytes.extend([(x * 8) as u8, (y * 8) as u8, if on { 255 } else { 60 }, 255]);
        }
    }
    let b = Bitmap::from_bytes(ImageInfo::rgba(32, 32), &bytes).ok_or("bitmap")?;
    let p = Paint { anti_alias: true, ..Paint::default() };
    c.draw_bitmap(&b, 10.0, 10.0, &p);
    c.draw_bitmap_rect(&b, &Rect::new(0.0, 0.0, 32.0, 32.0), &Rect::new(60.0, 10.0, 140.0, 90.0), &p);
    let near = Paint { filter_bitmap: false, ..p.clone() };
    c.draw_bitmap_rect(&b, &Rect::new(8.0, 8.0, 24.0, 24.0), &Rect::new(160.0, 10.0, 240.0, 90.0), &near);
    c.save();
    c.concat(&Matrix::rotate(20.0).around(300.0, 50.0));
    c.draw_bitmap_rect(&b, &Rect::new(0.0, 0.0, 32.0, 32.0), &Rect::new(265.0, 15.0, 335.0, 85.0), &p);
    c.restore();
    c.save();
    c.concat(
        &Matrix::poly_to_poly(
            &[pt(0.0, 0.0), pt(32.0, 0.0), pt(32.0, 32.0), pt(0.0, 32.0)],
            &[pt(370.0, 20.0), pt(440.0, 10.0), pt(460.0, 90.0), pt(350.0, 80.0)],
        )
        .ok_or("matrix")?,
    );
    c.draw_bitmap(&b, 0.0, 0.0, &p);
    c.restore();
    for (i, t) in
        [TileMode::Repeat, TileMode::Mirror, TileMode::Clamp, TileMode::Decal].into_iter().enumerate()
    {
        let x = 10.0 + i as f32 * 115.0;
        let s = Shader::Image {
            bitmap: b.clone(),
            tile: (t, t),
            filter: Filter::Linear,
            local: Matrix::scale(0.9, 0.9).post_translate(x + 30.0, 140.0),
        };
        c.draw_circle(pt(x + 50.0, 160.0), 50.0, &Paint::with_shader(s));
    }
    let mesh: Vec<_> = (0..25)
        .map(|i| {
            let (x, y) = ((i % 5) as f32 * 25.0, (i / 5) as f32 * 20.0);
            pt(20.0 + x + (y * 0.1).sin() * 10.0, 230.0 + y + (x * 0.08).sin() * 10.0)
        })
        .collect();
    c.draw_bitmap_mesh(&b, 4, 4, &mesh, &[], &p);
    let xs = [(0.0, 160.0), (8.0, 168.0), (24.0, 292.0), (32.0, 300.0)];
    let ys = [(0.0, 230.0), (8.0, 238.0), (24.0, 302.0), (32.0, 310.0)];
    c.draw_bitmap_grid(&b, &xs, &ys, &p);
    Ok(())
}

fn text(c: &mut Painter, fonts: &SystemFonts) -> Result<()> {
    let run = |s: &str, style: &TextStyle| {
        let t: Vec<u16> = s.encode_utf16().collect();
        let l = Layout::new(&t, 0..t.len(), Bidi::DefaultLtr, style, StartEdit::None, EndEdit::None);
        GlyphRun::new(&l, style)
    };
    let plain = TextStyle::new(fonts.default_typeface(), 28.0);
    let ink = Paint::fill(Color::BLACK);
    let mut y = 36.0;
    for s in [
        "The quick brown fox jumps over",
        "Привет, κόσμε! שלום سلام नमस्ते",
        "你好 こんにちは 안녕하세요 สวัสดี",
        "😀👩\u{200d}💻🇩🇪👍🏽❤️🏳️\u{200d}🌈 1️⃣ ☺︎ ☺️",
    ] {
        c.draw_glyphs(&run(s, &plain), 12.0, y, &ink);
        y += 42.0;
    }
    for (i, size) in [9.0, 12.0, 14.0, 18.0].into_iter().enumerate() {
        let style = TextStyle { size, ..plain.clone() };
        c.draw_glyphs(&run("Small text stays sharp: 0123456789", &style), 12.0, y, &ink);
        let light = Paint::fill(Color::WHITE);
        c.draw_rect(&Rect::new(300.0, y - size, 580.0, y + size * 0.4), &ink);
        c.draw_glyphs(&run("White on black 0123", &style), 304.0, y, &light);
        y += 16.0 + 4.0 * i as f32;
    }
    y += 14.0;
    let mut x = 12.0;
    for (weight, italic) in [(100, false), (400, true), (700, false), (900, true)] {
        let style = TextStyle { style: FontStyle::new(weight, italic), ..plain.clone() };
        let r = run("Weight ", &style);
        c.draw_glyphs(&r, x, y, &ink);
        x += r.advance;
    }
    y += 60.0;
    let big = TextStyle { size: 64.0, ..plain.clone() };
    let mut outline = Paint::stroke(BLUE, 2.0);
    outline.stroke.join = Join::Round;
    c.draw_glyphs(&run("Aß", &big), 12.0, y, &outline);
    let g = Gradient::new(
        GradientKind::Linear { from: pt(110.0, 0.0), to: pt(250.0, 0.0) },
        &[RED, BLUE],
        &[],
        ColorSpace::SRGB,
        TileMode::Clamp,
    );
    let shaded = Paint::with_shader(Shader::Gradient(Arc::new(g.ok_or("gradient")?), Matrix::IDENTITY));
    c.draw_glyphs(&run("Grad", &big), 110.0, y, &shaded);
    let mut p = Paint::fill(GREEN);
    p.shadow = ShadowLayer::new(6.0, 3.0, 3.0, Color::new(0.0, 0.0, 0.0, 0.7));
    c.draw_glyphs(&run("Sh😀", &big), 270.0, y, &p);
    c.save();
    c.concat(&Matrix::rotate(-15.0).around(420.0, y));
    c.draw_glyphs(&run("Turned", &plain), 430.0, y, &ink);
    c.restore();
    let mut circle = Path::new();
    circle.add_arc(Rect::new(20.0, y + 30.0, 220.0, y + 230.0), 180.0, 180.0);
    c.draw_glyphs_on_path(&run("Text on a curved path", &plain), &circle, 10.0, 0.0, &ink);
    let huge = TextStyle { size: 150.0, ..plain };
    c.draw_glyphs(&run("🎉g", &huge), 250.0, y + 150.0, &Paint::fill(RED));
    Ok(())
}

fn main() -> Result<()> {
    let folder = std::env::args().nth(1).ok_or("the folder for the pictures is missing")?;
    let folder = FilePath::new(&folder);
    std::fs::create_dir_all(folder)?;
    save(&page(470, 250, shapes)?, &folder.join("shapes.png"))?;
    save(&page(480, 380, colors)?, &folder.join("colors.png"))?;
    save(&page(485, 245, blends)?, &folder.join("blends.png"))?;
    save(&page(510, 320, effects)?, &folder.join("effects.png"))?;
    save(&page(480, 330, images)?, &folder.join("images.png"))?;
    match std::env::var_os("BAREAPK_IMAGE") {
        Some(image) => {
            let fonts = SystemFonts::open(FilePath::new(&image), None)?;
            save(&page(600, 560, |c| text(c, &fonts))?, &folder.join("text.png"))?;
        }
        None => eprintln!("no text, because BAREAPK_IMAGE is not set"),
    }
    Ok(())
}
