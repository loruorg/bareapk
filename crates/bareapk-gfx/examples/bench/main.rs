//! Measures frames as an app draws them. `BAREAPK_IMAGE` names the platform folder with the fonts:
//! `cargo run --release --example bench [-- <picture.png>]`.

mod programs;

use std::error::Error;
use std::path::Path as FilePath;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_gfx::canvas::{
    Changes, DisplayList, GlyphRun, LayerPaint, Node, Op, Outline, Paint, Painter, Recorder, Renderer,
};
use bareapk_gfx::color::{Color, ColorSpace};
use bareapk_gfx::filter::ImageFilter;
use bareapk_gfx::geom::{Matrix, Rect, pt};
use bareapk_gfx::path::{Path, PathData};
use bareapk_gfx::raster::Pool;
use bareapk_gfx::shader::gradient::{Gradient, GradientKind};
use bareapk_gfx::shader::runtime::{Kind, Program, RuntimeEffect, UniformKind};
use bareapk_gfx::shader::{Shader, TileMode};
use bareapk_gfx::text::{Bidi, EndEdit, FontStyle, Layout, StartEdit, SystemFonts, TextStyle};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const WIDTH: i32 = 1080;
const HEIGHT: i32 = 2400;
const ROW: i32 = 280;

struct Kit {
    fonts: SystemFonts,
}

impl Kit {
    fn text(&self, s: &str, size: f32, weight: u16) -> Arc<GlyphRun> {
        let style = TextStyle {
            style: FontStyle::new(weight, false),
            ..TextStyle::new(self.fonts.default_typeface(), size)
        };
        let t: Vec<u16> = s.encode_utf16().collect();
        let l = Layout::new(&t, 0..t.len(), Bidi::DefaultLtr, &style, StartEdit::None, EndEdit::None);
        Arc::new(GlyphRun::new(&l, &style))
    }
}

fn photo(seed: u32) -> Result<Bitmap> {
    let (w, h) = (480, 360);
    let mut bytes = Vec::with_capacity(w * h * 4);
    for y in 0..h as u32 {
        for x in 0..w as u32 {
            let v = x.wrapping_mul(y).wrapping_mul(seed) >> 6;
            bytes.extend([(x / 2) as u8, (y / 2) as u8 ^ v as u8 & 31, (seed * 40) as u8, 255]);
        }
    }
    Ok(Bitmap::from_bytes(ImageInfo::rgba(w as u32, h as u32), &bytes).ok_or("no memory")?)
}

fn node(name: &str, r: [i32; 4], f: impl FnOnce(&mut Recorder)) -> Arc<Node> {
    let n = Node::new(name);
    n.update(|p| [p.left, p.top, p.right, p.bottom] = r);
    let mut rec = Recorder::new(r[2] - r[0], r[3] - r[1]);
    f(&mut rec);
    n.set_list(Some(rec.finish()));
    n
}

/// A screen with a title and cards that scroll.
struct Screen {
    root: Arc<Node>,
    content: Arc<Node>,
}

fn screen(kit: &Kit) -> Result<Screen> {
    let fill = |c: u32| Arc::new(Paint::fill(Color::from_argb(c)));
    let photos = (1..6).map(photo).collect::<Result<Vec<_>>>()?;
    let heart = Arc::new(
        PathData::parse("M12,21.35l-1.45,-1.32C5.4,15.36 2,12.28 2,8.5 2,5.42 4.42,3 7.5,3c1.74,0 3.41,0.81 4.5,2.09C13.09,3.81 14.76,3 16.5,3 19.58,3 22,5.42 22,8.5c0,3.78 -3.4,6.86 -8.55,11.54L12,21.35z")?
            .to_path(),
    );
    let mut rows = Vec::new();
    for i in 0..40 {
        let title = kit.text(&format!("Message number {i} from a good friend"), 44.0, 700);
        let lines = [
            kit.text("The quick brown fox jumps over the lazy dog and", 36.0, 400),
            kit.text("runs through the forest until it finds a river.", 36.0, 400),
            kit.text("12:45 · 3 answers · 27 likes", 30.0, 400),
        ];
        let picture = photos[i as usize % photos.len()].clone();
        let row = node("row", [24, 24 + i * ROW, WIDTH - 24, 24 + i * ROW + ROW - 24], |rec| {
            let (w, h) = ((WIDTH - 48) as f32, (ROW - 24) as f32);
            rec.push(Op::Rect(Rect::new(0.0, 0.0, w, h), fill(0xffffffff)));
            let paint = Arc::new(Paint { anti_alias: true, ..Paint::default() });
            rec.push(Op::Save);
            let mut clip = Path::new();
            clip.add_circle(pt(84.0, 84.0), 60.0, Default::default());
            rec.push(Op::ClipPath(Arc::new(clip), false));
            let all = picture.info().bounds().to_rect();
            rec.push(Op::Bitmap {
                bitmap: picture.clone(),
                src: Rect::new(60.0, 0.0, 420.0, 360.0),
                dst: Rect::new(24.0, 24.0, 144.0, 144.0),
                paint: paint.clone(),
            });
            rec.push(Op::Restore);
            rec.push(Op::Text(title, pt(172.0, 70.0), fill(0xff202124)));
            rec.push(Op::Text(lines[0].clone(), pt(172.0, 122.0), fill(0xff5f6368)));
            rec.push(Op::Text(lines[1].clone(), pt(172.0, 170.0), fill(0xff5f6368)));
            rec.push(Op::Text(lines[2].clone(), pt(172.0, 222.0), fill(0xff80868b)));
            rec.push(Op::Bitmap {
                bitmap: picture,
                src: all,
                dst: Rect::new(w - 216.0, 130.0, w - 24.0, 240.0),
                paint,
            });
            rec.push(Op::Save);
            rec.push(Op::Concat(Matrix::translate(w - 84.0, 20.0)));
            rec.push(Op::Concat(Matrix::scale(2.5, 2.5)));
            rec.push(Op::Path(heart.clone(), fill(0xffea4335)));
            rec.push(Op::Restore);
        });
        row.update(|p| {
            p.elevation = 5.0;
            p.clip_to_outline = true;
            let rect = p.bounds();
            p.outline = Outline::Round { rect, radius: 28.0, alpha: 1.0 };
        });
        rows.push(row);
    }
    let content = node("list", [0, 220, WIDTH, 220 + 40 * ROW], |rec| {
        rec.push(Op::ZOrder(true));
        rows.iter().for_each(|r| rec.push(Op::Node(r.clone())));
        rec.push(Op::ZOrder(false));
    });
    let bar = node("bar", [0, 0, WIDTH, 220], |rec| {
        rec.push(Op::Rect(Rect::new(0.0, 0.0, WIDTH as f32, 220.0), fill(0xff1a73e8)));
        rec.push(Op::Text(kit.text("Conversations", 56.0, 500), pt(48.0, 180.0), fill(0xffffffff)));
        rec.push(Op::Text(kit.text("12:45", 36.0, 500), pt(48.0, 60.0), fill(0xffffffff)));
    });
    bar.update(|p| {
        p.elevation = 10.0;
        p.outline = Outline::Round { rect: p.bounds(), radius: 0.0, alpha: 1.0 };
    });
    let button = node("button", [WIDTH - 220, HEIGHT - 260, WIDTH - 52, HEIGHT - 92], |rec| {
        rec.push(Op::Circle(pt(84.0, 84.0), 84.0, fill(0xffea4335)));
        rec.push(Op::Rect(Rect::new(54.0, 80.0, 114.0, 88.0), fill(0xffffffff)));
        rec.push(Op::Rect(Rect::new(80.0, 54.0, 88.0, 114.0), fill(0xffffffff)));
    });
    button.update(|p| {
        p.elevation = 16.0;
        p.outline = Outline::Round { rect: p.bounds(), radius: 84.0, alpha: 1.0 };
    });
    let root = node("root", [0, 0, WIDTH, HEIGHT], |rec| {
        rec.push(Op::Rect(Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32), fill(0xfff1f3f4)));
        rec.push(Op::ZOrder(true));
        rec.push(Op::Node(content.clone()));
        rec.push(Op::Node(bar));
        rec.push(Op::Node(button));
        rec.push(Op::ZOrder(false));
    });
    Ok(Screen { root, content })
}

#[derive(Default)]
struct Times {
    sync: Vec<Duration>,
    lower: Vec<Duration>,
    raster: Vec<Duration>,
    total: Vec<Duration>,
}

fn middle(v: &mut [Duration]) -> f64 {
    v.sort();
    v[v.len() / 2].as_secs_f64() * 1e3
}

fn main() -> Result<()> {
    let image = std::env::var_os("BAREAPK_IMAGE").ok_or("BAREAPK_IMAGE is not set")?;
    let kit = Kit { fonts: SystemFonts::open(FilePath::new(&image), None)? };
    let s = screen(&kit)?;
    let info = ImageInfo::rgba(WIDTH as u32, HEIGHT as u32);
    let target = Bitmap::new(info).ok_or("no memory")?;
    let all = info.bounds();
    println!("frame {WIDTH}x{HEIGHT}, milliseconds, median of 200 frames");
    println!("{:<26} {:>8} {:>8} {:>8} {:>8}", "scrolling list", "sync", "lower", "raster", "total");
    let cores = bareapk_mem::processors();
    let only = std::env::args().nth(2);
    let frames = if only.is_some() { 20 } else { 220 };
    for threads in [1, 2, 4, 6, 8, 12].into_iter().filter(|t| *t <= cores) {
        let pool: &'static Pool = Box::leak(Box::new(Pool::new(threads - 1)));
        let renderer = Renderer::new(pool);
        let mut t = Times::default();
        for i in 0..frames {
            s.content.update(|p| p.translation[1] = -((i * 7) as f32));
            let a = Instant::now();
            let changes: Changes = s.root.sync(i as i64 * 16_000_000);
            let b = Instant::now();
            let mut p = Painter::new(&info, changes.pixels(all));
            s.root.draw(&mut p);
            let c = Instant::now();
            renderer.draw(&p, target.write().bytes_mut(), info.stride(), &[changes.pixels(all)]);
            let d = Instant::now();
            if i >= frames / 11 {
                t.sync.push(b - a);
                t.lower.push(c - b);
                t.raster.push(d - c);
                t.total.push(d - a);
            }
        }
        println!(
            "{:<26} {:>8.3} {:>8.3} {:>8.3} {:>8.3}",
            format!("{threads} threads"),
            middle(&mut t.sync),
            middle(&mut t.lower),
            middle(&mut t.raster),
            middle(&mut t.total)
        );
    }
    if let Some(file) = std::env::args().nth(1).filter(|name| !name.is_empty()) {
        save(&target, FilePath::new(&file))?;
    }
    println!("\n{:<26} {:>8} {:>8}", "one call, best of 40", "1", "8");
    let one: &'static Pool = Box::leak(Box::new(Pool::new(0)));
    let eight: &'static Pool = Box::leak(Box::new(Pool::new(7)));
    for (name, list) in calls(&kit)? {
        if only.as_ref().is_some_and(|o| !name.contains(o.as_str())) {
            continue;
        }
        let mut out = Vec::new();
        for pool in [one, eight] {
            let r = Renderer::new(pool);
            let mut times: Vec<Duration> = (0..40)
                .map(|_| {
                    let a = Instant::now();
                    let mut p = Painter::new(&info, all);
                    list.play(&mut p);
                    r.draw(&p, target.write().bytes_mut(), info.stride(), &[all]);
                    a.elapsed()
                })
                .collect();
            times.sort();
            out.push(times[2].as_secs_f64() * 1e3);
        }
        println!("{name:<26} {:>8.3} {:>8.3}", out[0], out[1]);
    }
    Ok(())
}

fn calls(kit: &Kit) -> Result<Vec<(&'static str, DisplayList)>> {
    let all = Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32);
    let one = |op: Op| {
        let mut r = Recorder::new(WIDTH, HEIGHT);
        r.push(op);
        r.finish()
    };
    let with = |s: Shader| one(Op::Rect(all, Arc::new(Paint::with_shader(s))));
    let colors = [Color::from_argb(0xffea4335), Color::from_argb(0x801a73e8), Color::from_argb(0xff34a853)];
    let gradient = |kind| {
        let g = Gradient::new(kind, &colors, &[], ColorSpace::SRGB, TileMode::Clamp).ok_or("gradient");
        g.map(|g| Shader::Gradient(Arc::new(g), Matrix::IDENTITY))
    };
    // Soft light behind the contents of an app: a few colours that end in nothing.
    let soft = |kind, colors: &[Color], tile| {
        let g = Gradient::new(kind, colors, &[], ColorSpace::SRGB, tile).ok_or("gradient");
        g.map(|g| Shader::Gradient(Arc::new(g), Matrix::IDENTITY))
    };
    let circle = |radius| GradientKind::Radial { center: pt(700.0, 500.0), radius };
    let down = GradientKind::Linear { from: pt(0.0, 0.0), to: pt(0.0, HEIGHT as f32) };
    let fades = [colors[1], Color::TRANSPARENT];
    let text = "uniform float2 size; uniform float time;
        half4 main(float2 p) {
            float2 q = p / size * 6.0;
            float v = sin(q.x + time) + sin(q.y * 1.3) + sin(length(q - 3.0) * 2.0);
            return half4(half3(0.5 + 0.5 * sin(v), 0.5 + 0.5 * cos(v), 0.7), 1);
        }";
    use bareapk_gfx::shader::Filter;
    let mut e = RuntimeEffect::new(Arc::new(Program::compile(text, Kind::Shader)?));
    e.set("size", UniformKind::Float, &[WIDTH as f32, HEIGHT as f32]).map_err(|e| format!("{e:?}"))?;
    let image = |filter, m: Matrix| -> Result<Shader> {
        Ok(Shader::Image { bitmap: photo(3)?, tile: (TileMode::Mirror, TileMode::Mirror), filter, local: m })
    };
    let large = Shader::Image {
        bitmap: photo(3)?,
        tile: (TileMode::Clamp, TileMode::Clamp),
        filter: Filter::Linear,
        local: Matrix::scale(WIDTH as f32 / 480.0, HEIGHT as f32 / 360.0),
    };
    let photos = image(Filter::Nearest, Matrix::IDENTITY)?;
    let through = |f: ImageFilter| {
        let mut out = Recorder::new(WIDTH, HEIGHT);
        let filter = LayerPaint { image_filter: Some(Arc::new(f)), ..LayerPaint::default() };
        out.push(Op::SaveLayer(None, Arc::new(filter)));
        out.push(Op::Rect(all, Arc::new(Paint::with_shader(photos.clone()))));
        out.push(Op::Restore);
        out.finish()
    };
    let blur =
        through(ImageFilter::Blur { sigma_x: 12.0, sigma_y: 12.0, edge: TileMode::Clamp, input: None });
    let wide =
        through(ImageFilter::Blur { sigma_x: 150.0, sigma_y: 150.0, edge: TileMode::Clamp, input: None });
    let mut words = Recorder::new(WIDTH, HEIGHT);
    let line = kit.text("The quick brown fox jumps over the lazy dog and runs away again", 32.0, 400);
    for y in 1..60 {
        words.push(Op::Text(line.clone(), pt(10.0, y as f32 * 40.0), Arc::new(Paint::fill(Color::BLACK))));
    }
    let mut layer = Recorder::new(WIDTH, HEIGHT);
    layer.push(Op::SaveLayer(None, Arc::new(LayerPaint { alpha: 0.5, ..LayerPaint::default() })));
    layer.push(Op::Rect(all, Arc::new(Paint::fill(colors[0]))));
    layer.push(Op::Restore);
    Ok(vec![
        ("opaque colour", one(Op::Rect(all, Arc::new(Paint::fill(colors[0]))))),
        ("half transparent colour", one(Op::Rect(all, Arc::new(Paint::fill(colors[1]))))),
        (
            "colour, multiply",
            one(Op::Rect(
                all,
                Arc::new(Paint::fill(colors[1]).with_blend(bareapk_gfx::raster::BlendMode::Multiply)),
            )),
        ),
        (
            "linear gradient",
            with(gradient(GradientKind::Linear { from: pt(0.0, 0.0), to: pt(1000.0, 2000.0) })?),
        ),
        (
            "radial gradient",
            with(gradient(GradientKind::Radial { center: pt(500.0, 900.0), radius: 1200.0 })?),
        ),
        ("bitmap, large", with(large)),
        ("bitmap tiles", with(image(Filter::Nearest, Matrix::IDENTITY)?)),
        ("bitmap tiles, scaled", with(image(Filter::Linear, Matrix::scale(1.7, 1.7))?)),
        ("bitmap tiles, turned", with(image(Filter::Linear, Matrix::rotate(20.0))?)),
        ("runtime shader", with(Shader::Runtime(Arc::new(e), Matrix::IDENTITY))),
        ("gradient in rows", with(soft(down, &fades, TileMode::Clamp)?)),
        ("glow", with(soft(circle(700.0), &fades, TileMode::Clamp)?)),
        ("disk", with(soft(circle(700.0), &[colors[0]; 2], TileMode::Decal)?)),
        ("layer with alpha", layer.finish()),
        ("blur, sigma 12", blur),
        ("blur, sigma 150", wide),
        ("blur program, radius 20", through(programs::blur(20.0, WIDTH as f32, HEIGHT as f32)?)),
        ("blur program, radius 52", through(programs::blur(52.0, WIDTH as f32, HEIGHT as f32)?)),
        ("tint program", through(programs::tint(photo(2)?)?)),
        ("60 lines of text", words.finish()),
    ])
}

fn save(b: &Bitmap, file: &FilePath) -> Result<()> {
    let out = std::io::BufWriter::new(std::fs::File::create(file)?);
    let mut e = png::Encoder::new(out, b.width(), b.height());
    e.set_color(png::ColorType::Rgba);
    e.write_header()?.write_image_data(b.read().bytes())?;
    Ok(())
}
