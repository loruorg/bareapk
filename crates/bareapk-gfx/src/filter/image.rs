//! `RenderEffect`: functions from pictures to pictures.

use std::sync::Arc;

use super::blur::{self, Plane};
use crate::bitmap::{Bitmap, ImageInfo};
use crate::color::{Color, ColorFilter, ColorSpace};
use crate::geom::{IRect, Matrix, Rect, ScaleToFit};
use crate::raster::band::{BAND, Target, render};
use crate::raster::brush::{Brush, Mix};
use crate::raster::format::{self, PixelFormat};
use crate::raster::lanes::{N, Quad};
use crate::raster::scene::{Geom, Item, Scene};
use crate::raster::{BlendMode, Pool};
use crate::shader::runtime::{Child, RuntimeEffect};
use crate::shader::{Filter, Prepared, Shader, TileMode};

/// A step or a chain of steps. An input that is `None` is the picture that the effect is applied to.
#[derive(Clone, Debug)]
pub enum ImageFilter {
    Offset {
        dx: f32,
        dy: f32,
        input: Option<Arc<ImageFilter>>,
    },
    /// Standard deviations, not radii.
    Blur {
        sigma_x: f32,
        sigma_y: f32,
        edge: TileMode,
        input: Option<Arc<ImageFilter>>,
    },
    Color {
        filter: Arc<ColorFilter>,
        input: Option<Arc<ImageFilter>>,
    },
    /// A part of a bitmap, scaled to a rectangle.
    Bitmap {
        bitmap: Bitmap,
        src: Rect,
        dst: Rect,
    },
    Shader(Arc<Shader>),
    /// A program whose named child is the input.
    Runtime {
        effect: Arc<RuntimeEffect>,
        child: String,
        input: Option<Arc<ImageFilter>>,
    },
    Blend {
        mode: BlendMode,
        dst: Option<Arc<ImageFilter>>,
        src: Option<Arc<ImageFilter>>,
    },
    /// `inner` first.
    Chain {
        outer: Arc<ImageFilter>,
        inner: Arc<ImageFilter>,
    },
}

/// A picture with its place.
#[derive(Clone, Debug)]
pub(crate) struct Placed {
    pub bitmap: Bitmap,
    pub x: i32,
    pub y: i32,
}

impl Placed {
    pub fn new(bounds: IRect, like: &ImageInfo) -> Option<Placed> {
        if bounds.is_empty() {
            return None;
        }
        let info = ImageInfo { width: bounds.width() as u32, height: bounds.height() as u32, ..*like };
        Some(Placed { bitmap: Bitmap::new(info)?, x: bounds.left, y: bounds.top })
    }

    pub fn bounds(&self) -> IRect {
        self.bitmap.info().bounds().offset(self.x, self.y)
    }

    /// The picture as a shader that is transparent outside.
    pub fn shader(&self, edge: TileMode) -> Shader {
        Shader::Image {
            bitmap: self.bitmap.clone(),
            tile: (edge, edge),
            filter: Filter::Linear,
            local: Matrix::translate(self.x as f32, self.y as f32),
        }
    }
}

/// Draws a scene on a new picture. Its first step must paint all pixels, because the memory holds old ones.
pub(crate) fn draw(scene: &Scene, info: &ImageInfo, pool: &Pool) -> Option<Placed> {
    let (width, height) = (scene.bounds.width().max(0) as u32, scene.bounds.height().max(0) as u32);
    let bitmap = Bitmap::scratch(ImageInfo { width, height, ..*info })?;
    let out = Placed { bitmap, x: scene.bounds.left, y: scene.bounds.top };
    let stride = out.bitmap.stride();
    let mut pixels = out.bitmap.write();
    let target =
        Target { bytes: pixels.bytes_mut(), stride, bounds: scene.bounds, format: out.bitmap.info().format };
    render(scene, target, &[scene.bounds], pool, BAND);
    drop(pixels);
    Some(out)
}

/// What a filter needs besides its input.
pub(crate) struct Context<'a> {
    /// From the space of the filter to pixels.
    pub matrix: Matrix,
    /// The pixels that will be used.
    pub wanted: IRect,
    pub pool: &'a Pool,
}

/// How far around its result a program can read its input. A phone gives it nothing outside of the result.
const AROUND: i32 = 64;

impl ImageFilter {
    /// The pixels that can be other than transparent when the input fills `src`. `None` when that has no limit.
    pub(crate) fn reach(&self, src: IRect, m: &Matrix) -> Option<IRect> {
        let of = |f: &Option<Arc<ImageFilter>>| match f {
            Some(f) => f.reach(src, m),
            None => Some(src),
        };
        match self {
            ImageFilter::Offset { dx, dy, input } => {
                let d = m.map_vector(crate::geom::pt(*dx, *dy));
                let r = of(input)?;
                Some(r.to_rect().offset(d.x, d.y).round_out())
            }
            ImageFilter::Blur { sigma_x, sigma_y, edge, input } => {
                if *edge != TileMode::Decal {
                    return None;
                }
                let (x, y) = sigmas(*sigma_x, *sigma_y, m);
                Some(of(input)?.outset(blur::reach(x) as i32, blur::reach(y) as i32))
            }
            ImageFilter::Color { filter, input } => {
                let clear = filter.color(Color::TRANSPARENT);
                if clear.a > 0.0 { None } else { of(input) }
            }
            ImageFilter::Bitmap { dst, .. } => Some(m.map_rect(dst).round_out()),
            ImageFilter::Shader(_) | ImageFilter::Runtime { .. } => None,
            ImageFilter::Blend { dst, src, .. } => Some(of(dst)?.union(&of(src)?)),
            ImageFilter::Chain { outer, inner } => outer.reach(inner.reach(src, m)?, m),
        }
    }

    /// The pixels of the input that decide what `wanted` shows.
    pub(crate) fn needs(&self, wanted: IRect, m: &Matrix) -> IRect {
        let of = |f: &Option<Arc<ImageFilter>>, r: IRect| f.as_ref().map_or(r, |f| f.needs(r, m));
        match self {
            ImageFilter::Offset { dx, dy, input } => {
                let d = m.map_vector(crate::geom::pt(*dx, *dy));
                of(input, wanted.to_rect().offset(-d.x, -d.y).round_out())
            }
            ImageFilter::Blur { sigma_x, sigma_y, input, .. } => {
                let (x, y) = sigmas(*sigma_x, *sigma_y, m);
                of(input, wanted.outset(blur::reach(x) as i32, blur::reach(y) as i32))
            }
            ImageFilter::Color { input, .. } => of(input, wanted),
            ImageFilter::Bitmap { .. } | ImageFilter::Shader(_) => IRect::EMPTY,
            ImageFilter::Runtime { input, .. } => of(input, wanted.outset(AROUND, AROUND)),
            ImageFilter::Blend { dst, src, .. } => of(dst, wanted).union(&of(src, wanted)),
            ImageFilter::Chain { outer, inner } => inner.needs(outer.needs(wanted, m), m),
        }
    }

    /// If a program takes part, which can move the content anywhere.
    fn has_program(&self) -> bool {
        let of = |f: &Option<Arc<ImageFilter>>| f.as_ref().is_some_and(|f| f.has_program());
        match self {
            ImageFilter::Runtime { .. } => true,
            ImageFilter::Offset { input, .. }
            | ImageFilter::Blur { input, .. }
            | ImageFilter::Color { input, .. } => of(input),
            ImageFilter::Bitmap { .. } | ImageFilter::Shader(_) => false,
            ImageFilter::Blend { dst, src, .. } => of(dst) || of(src),
            ImageFilter::Chain { outer, inner } => outer.has_program() || inner.has_program(),
        }
    }

    /// The result for the pixels of the context. `None` when all are transparent.
    pub(crate) fn run(&self, src: &Placed, cx: &Context<'_>) -> Option<Placed> {
        let input = |f: &Option<Arc<ImageFilter>>, wanted: IRect| match f {
            Some(f) => f.run(src, &Context { wanted, ..*cx }),
            None => Some(src.clone()),
        };
        let info = *src.bitmap.info();
        let m = &cx.matrix;
        match self {
            ImageFilter::Offset { dx, dy, input: i } => {
                let d = m.map_vector(crate::geom::pt(*dx, *dy));
                let wanted = cx.wanted.to_rect().offset(-d.x, -d.y).round_out();
                let mut p = input(i, wanted)?;
                if d.x.fract() == 0.0 && d.y.fract() == 0.0 {
                    p.x += d.x as i32;
                    p.y += d.y as i32;
                    return Some(p);
                }
                let shader = p.shader(TileMode::Decal).with_local(&Matrix::translate(d.x, d.y));
                let bounds = p.bounds().to_rect().offset(d.x, d.y).round_out().intersect(&cx.wanted);
                paint(&[(&shader, BlendMode::Src)], None, bounds, &info, cx.pool)
            }
            ImageFilter::Blur { sigma_x, sigma_y, edge, input: i } => {
                let (sx, sy) = sigmas(*sigma_x, *sigma_y, m);
                let pad = (blur::reach(sx) as i32, blur::reach(sy) as i32);
                let p = input(i, cx.wanted.outset(pad.0, pad.1))?;
                blurred(&p, sx, sy, *edge, cx)
            }
            ImageFilter::Color { filter, input: i } => {
                let p = input(i, cx.wanted);
                let spreads = filter.color(Color::TRANSPARENT).a > 0.0;
                let bounds = match &p {
                    Some(p) if !spreads => p.bounds().intersect(&cx.wanted),
                    None if !spreads => return None,
                    _ => cx.wanted,
                };
                let shader = match &p {
                    Some(p) => p.shader(TileMode::Decal),
                    None => Shader::Color(Color::TRANSPARENT, ColorSpace::SRGB),
                };
                paint(&[(&shader, BlendMode::Src)], Some(filter), bounds, &info, cx.pool)
            }
            ImageFilter::Bitmap { bitmap, src: from, dst } => {
                let local = m.concat(&Matrix::rect_to_rect(from, dst, ScaleToFit::Fill)?);
                let shader = Shader::Image {
                    bitmap: bitmap.clone(),
                    tile: (TileMode::Clamp, TileMode::Clamp),
                    filter: Filter::Linear,
                    local,
                };
                let bounds = m.map_rect(dst).round_out().intersect(&cx.wanted);
                paint(&[(&shader, BlendMode::Src)], None, bounds, &info, cx.pool)
            }
            ImageFilter::Shader(s) => {
                paint(&[(&s.with_local(m), BlendMode::Src)], None, cx.wanted, &info, cx.pool)
            }
            ImageFilter::Runtime { effect, child, input } => {
                let shader = program(effect, child, input.as_ref(), src, cx)?;
                paint(&[(&shader, BlendMode::Src)], None, cx.wanted, &info, cx.pool)
            }
            ImageFilter::Blend { mode, dst, src: s } => {
                let (d, s) = (input(dst, cx.wanted), input(s, cx.wanted));
                let around = |p: &Option<Placed>| p.as_ref().map_or(IRect::EMPTY, Placed::bounds);
                let bounds = around(&d).union(&around(&s)).intersect(&cx.wanted);
                let clear = Shader::Color(Color::TRANSPARENT, ColorSpace::SRGB);
                let shader =
                    |p: &Option<Placed>| p.as_ref().map_or(clear.clone(), |p| p.shader(TileMode::Decal));
                paint(&[(&shader(&d), BlendMode::Src), (&shader(&s), *mode)], None, bounds, &info, cx.pool)
            }
            ImageFilter::Chain { outer, inner } => {
                if let Some((effect, child, None)) = outer.last_program() {
                    let shader = program(effect, child, Some(inner), src, cx)?;
                    return paint(&[(&shader, BlendMode::Src)], None, cx.wanted, &info, cx.pool);
                }
                let mut wanted = outer.needs(cx.wanted, m);
                if outer.has_program() {
                    wanted = wanted.union(&src.bounds());
                }
                let mid = inner.run(src, &Context { wanted, ..*cx })?;
                outer.run(&mid, cx)
            }
        }
    }

    /// The program that makes the colours of the result, the name of its input, and the filter that makes the input.
    fn last_program(&self) -> Option<LastProgram<'_>> {
        match self {
            ImageFilter::Runtime { effect, child, input } => Some((effect, child, input.as_ref())),
            ImageFilter::Chain { outer, inner } => match outer.last_program()? {
                (effect, child, None) => Some((effect, child, Some(inner))),
                _ => None,
            },
            _ => None,
        }
    }

    /// The result as a shader for the pixels of the context, and which of them it can change. A program gives its colours
    /// when somebody asks for them, so it needs no picture.
    pub(crate) fn shader(&self, src: &Placed, cx: &Context<'_>) -> Option<(Shader, IRect)> {
        let Some((effect, child, input)) = self.last_program() else {
            let p = self.run(src, cx)?;
            return Some((p.shader(TileMode::Decal), p.bounds()));
        };
        let shader = program(effect, child, input, src, cx)?;
        let in_range = src.bitmap.info().format != PixelFormat::RgbaF16;
        let width = cx.wanted.width().max(0) as usize;
        Some((if in_range { Shader::Pixels(Arc::new(shader), width) } else { shader }, cx.wanted))
    }
}

type LastProgram<'a> = (&'a Arc<RuntimeEffect>, &'a str, Option<&'a Arc<ImageFilter>>);

/// A program with its input, for the pixels of the context.
fn program(
    effect: &RuntimeEffect,
    child: &str,
    input: Option<&Arc<ImageFilter>>,
    src: &Placed,
    cx: &Context<'_>,
) -> Option<Shader> {
    let m = &cx.matrix;
    let content = match input {
        None => Some(src.shader(TileMode::Decal)),
        // It asks for each pixel once.
        Some(i) if effect.program().reads_in_place(child) => i.shader(src, cx).map(|s| s.0),
        Some(i) => {
            let wanted = cx.wanted.outset(AROUND, AROUND).union(&src.bounds());
            i.run(src, &Context { wanted, ..*cx }).map(|p| p.shader(TileMode::Decal))
        }
    };
    // The program works in its own space, so the picture gets there with the inverse.
    let inverse = m.invert()?;
    let content =
        content.map_or(Shader::Color(Color::TRANSPARENT, ColorSpace::SRGB), |s| s.with_local(&inverse));
    let mut effect = effect.clone();
    effect.set_child(child, Child::Shader(content)).ok()?;
    Some(Shader::Runtime(Arc::new(effect), *m))
}

fn sigmas(x: f32, y: f32, m: &Matrix) -> (f32, f32) {
    // Android computes blurs of at most this size.
    const MOST: f32 = 532.0;
    let of = |v: crate::geom::Point| v.length().min(MOST);
    (of(m.map_vector(crate::geom::pt(x, 0.0))), of(m.map_vector(crate::geom::pt(0.0, y))))
}

/// Paints shaders over each other on a new picture.
fn paint(
    layers: &[(&Shader, BlendMode)],
    filter: Option<&Arc<ColorFilter>>,
    bounds: IRect,
    info: &ImageInfo,
    pool: &Pool,
) -> Option<Placed> {
    if bounds.is_empty() {
        return None;
    }
    let mut scene = Scene::new(bounds, info.format, info.space);
    for (s, mode) in layers {
        // A shader that cannot be drawn is transparent.
        let source =
            s.prepare(&Matrix::IDENTITY, &info.space, Color::BLACK).unwrap_or(Prepared::Color([0.0; 4]));
        let brush = Brush::new(source, false, 1.0, filter.cloned(), Mix::Mode(*mode), info.space);
        scene.items.push(Item::Draw { bounds, clip: 0, geom: Geom::All, brush });
    }
    draw(&scene, info, pool)
}

fn blurred(p: &Placed, sx: f32, sy: f32, edge: TileMode, cx: &Context<'_>) -> Option<Placed> {
    let (px, py) = (blur::reach(sx) as i32, blur::reach(sy) as i32);
    let from = p.bounds();
    let mut out = cx.wanted;
    if edge == TileMode::Decal {
        out = out.intersect(&from.outset(px, py));
    }
    if out.is_empty() {
        return None;
    }
    if sx <= 0.0 && sy <= 0.0 && edge == TileMode::Decal {
        return Some(p.clone());
    }
    let (fx, fy) = (blur::shrink_factor(sx), blur::shrink_factor(sy));
    // The picture with its surroundings, already in small blocks.
    let around = out.outset(px, py);
    let (w, h) = (around.width() as usize, around.height() as usize);
    let info = *p.bitmap.info();
    let mut small: Plane<4> = Plane::new(w.div_ceil(fx), h.div_ceil(fy));
    let index = |i: i32, start: i32, size: i32| -> Option<i32> {
        let i = i - start;
        if (0..size).contains(&i) {
            return Some(i);
        }
        match edge {
            TileMode::Decal => None,
            TileMode::Clamp => Some(i.clamp(0, size - 1)),
            TileMode::Repeat => Some(i.rem_euclid(size)),
            TileMode::Mirror => {
                let k = i.rem_euclid(2 * size);
                Some(if k < size { k } else { 2 * size - 1 - k })
            }
        }
    };
    let columns: Vec<Option<i32>> =
        (0..w as i32).map(|x| index(around.left + x, from.left, from.width())).collect();
    let plain = blur::plain_blocks(&columns, fx);
    let pixels = p.bitmap.read();
    let (stride, size) = (p.bitmap.stride(), info.format.bytes());
    let k = 1.0 / (fx * fy) as f32;
    let width = small.width;
    blur::each_part_of(cx.pool, &mut small.data, width, w * h, |i, row| {
        let across = from.width() as usize;
        let mut line = Vec::new();
        for y in i * fy..((i + 1) * fy).min(h) {
            let Some(sy) = index(around.top + y as i32, from.top, from.height()) else { continue };
            let bytes = &pixels.bytes()[sy as usize * stride..][..across * size];
            if info.format == PixelFormat::Rgba8888 {
                let from = bytes.as_chunks::<4>().0;
                blur::add_blocks(row, from, (&columns, plain.clone()), fx, k * (1.0 / 255.0));
                continue;
            }
            line.resize(across, [0.0f32; 4]);
            for (to, part) in line.chunks_mut(N).zip(bytes.chunks(N * size)) {
                let mut q = Quad::default();
                format::load(info.format, part, to.len(), &mut q);
                to.iter_mut().enumerate().for_each(|(i, t)| *t = q.get(i));
            }
            for (o, block) in row.iter_mut().zip(columns.chunks(fx)) {
                for x in block.iter().flatten() {
                    let v = line[*x as usize];
                    (0..4).for_each(|c| o[c] += v[c] * k);
                }
            }
        }
    });
    drop(pixels);
    blur::blur(&mut small, sx / fx as f32, sy / fy as f32, cx.pool);
    let like = ImageInfo { width: out.width() as u32, height: out.height() as u32, ..info };
    let result = Placed { bitmap: Bitmap::scratch(like)?, x: out.left, y: out.top };
    let stride = result.bitmap.stride();
    let mut write = result.bitmap.write();
    let grow = blur::Enlarged::new(&small, (px as f32, fx as f32), out.width() as usize);
    blur::each_part(cx.pool, write.bytes_mut(), stride, |y, row| {
        let y = (py as f32 + y as f32 + 0.5) / fy as f32;
        if info.format == PixelFormat::Rgba8888 {
            grow.pixels(y, row.as_chunks_mut::<4>().0);
            return;
        }
        let mut line = vec![[0.0f32; 4]; out.width() as usize];
        grow.row(y, &mut line);
        let mut q = Quad::default();
        for (part, colors) in row.chunks_mut(N * size).zip(line.chunks(N)) {
            colors.iter().enumerate().for_each(|(i, c)| q.set(i, *c));
            format::store(info.format, part, colors.len(), &q);
        }
    });
    drop(write);
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> Placed {
        let p = Placed::new(IRect::new(10, 10, 30, 30), &ImageInfo::rgba(0, 0)).unwrap();
        p.bitmap.erase(Color::new(1.0, 0.0, 0.0, 1.0));
        p
    }

    fn run(f: &ImageFilter, wanted: IRect) -> Placed {
        let pool = Pool::new(0);
        f.run(&source(), &Context { matrix: Matrix::IDENTITY, wanted, pool: &pool }).unwrap()
    }

    fn at(p: &Placed, x: i32, y: i32) -> Color {
        p.bitmap.pixel((x - p.x) as u32, (y - p.y) as u32).unwrap_or(Color::TRANSPARENT)
    }

    const ALL: IRect = IRect::new(0, 0, 40, 40);

    #[test]
    fn blur_with_edges() {
        let mk = |edge| ImageFilter::Blur { sigma_x: 2.0, sigma_y: 2.0, edge, input: None };
        let d = run(&mk(TileMode::Decal), ALL);
        assert_eq!(d.bounds(), IRect::new(4, 4, 36, 36));
        assert!((at(&d, 20, 20).a - 1.0).abs() < 0.01);
        assert!((at(&d, 10, 20).a + at(&d, 9, 20).a - 1.0).abs() < 0.02);
        let c = run(&mk(TileMode::Clamp), ALL);
        assert!((at(&c, 1, 1).a - 1.0).abs() < 0.01);
        assert_eq!(
            mk(TileMode::Decal).reach(IRect::new(10, 10, 30, 30), &Matrix::IDENTITY),
            Some(d.bounds())
        );
        assert_eq!(mk(TileMode::Clamp).reach(ALL, &Matrix::IDENTITY), None);
    }

    #[test]
    fn chains_and_blends() {
        let move_it = Arc::new(ImageFilter::Offset { dx: 5.0, dy: 0.0, input: None });
        let blue = Arc::new(ColorFilter::Blend(Color::new(0.0, 0.0, 1.0, 1.0), BlendMode::SrcIn));
        let tint = Arc::new(ImageFilter::Color { filter: blue, input: None });
        let chain = ImageFilter::Chain { outer: tint, inner: move_it.clone() };
        let c = run(&chain, ALL);
        assert_eq!((at(&c, 34, 20).b, at(&c, 14, 20).a), (1.0, 0.0));
        let both = ImageFilter::Blend { mode: BlendMode::SrcIn, dst: None, src: Some(move_it) };
        let b = run(&both, ALL);
        assert_eq!((at(&b, 12, 20).a, at(&b, 20, 20).a, at(&b, 32, 20).a), (0.0, 1.0, 0.0));
    }

    #[test]
    fn programs_read_their_input() {
        use crate::shader::runtime::{Kind, Program};
        let text =
            "uniform shader content; half4 main(float2 p) { return content.eval(p + float2(10, 0)).grba; }";
        let effect = Arc::new(RuntimeEffect::new(Arc::new(Program::compile(text, Kind::Shader).unwrap())));
        let f = ImageFilter::Runtime { effect, child: "content".into(), input: None };
        let p = run(&f, ALL);
        assert_eq!((at(&p, 5, 20).g, at(&p, 25, 20).a), (1.0, 0.0));
        // Its input has no limit here.
        let endless = |input| ImageFilter::Blur { sigma_x: 2.0, sigma_y: 2.0, edge: TileMode::Clamp, input };
        let ImageFilter::Runtime { effect, child, .. } = f else { unreachable!() };
        let program = |input| ImageFilter::Runtime { effect: effect.clone(), child: child.clone(), input };
        let inside = program(Some(Arc::new(endless(None))));
        let chain = ImageFilter::Chain { outer: Arc::new(program(None)), inner: Arc::new(endless(None)) };
        for filter in [inside, chain] {
            assert_eq!(run(&filter, ALL).bounds(), ALL);
        }
    }

    #[test]
    fn joined_programs_are_like_single_ones() {
        use crate::shader::runtime::{Kind, Program};
        let step = |body: &str| {
            let text = format!("uniform shader content; half4 main(float2 p) {{ {body} }}");
            let effect = RuntimeEffect::new(Arc::new(Program::compile(&text, Kind::Shader).unwrap()));
            Arc::new(ImageFilter::Runtime { effect: Arc::new(effect), child: "content".into(), input: None })
        };
        let smear = step("return 0.5 * content.eval(p) + 0.5 * content.eval(p + float2(3.5, 0));");
        // Pixels hold no number above one, so the last step sees at most one.
        let bright = step("half4 c = content.eval(p); return half4(c.rgb * 3.0 + p.x / 90.0, c.a * 2.0);");
        let half = step("return content.eval(p) * 0.5;");
        let chain = |outer: &Arc<ImageFilter>, inner: &Arc<ImageFilter>| {
            Arc::new(ImageFilter::Chain { outer: outer.clone(), inner: inner.clone() })
        };
        let pool = Pool::new(0);
        let cx = |matrix| Context { matrix, wanted: ALL, pool: &pool };
        for m in [Matrix::IDENTITY, Matrix::translate(4.0, -3.0), Matrix::scale(1.5, 1.5)] {
            let wide = Context { wanted: ALL.outset(20, 20), ..cx(m) };
            let one = smear.run(&source(), &wide).unwrap();
            let two = bright.run(&one, &wide).unwrap();
            let single = half.run(&two, &cx(m)).unwrap();
            for all in [chain(&half, &chain(&bright, &smear)), chain(&chain(&half, &bright), &smear)] {
                let joined = all.run(&source(), &cx(m)).unwrap();
                assert_eq!(joined.bounds(), ALL);
                for (x, y) in [(0, 0), (8, 15), (12, 12), (20, 20), (29, 29), (39, 5)] {
                    let (a, b) = (at(&joined, x, y), at(&single, x, y));
                    let near = [a.r - b.r, a.g - b.g, a.b - b.b, a.a - b.a].iter().all(|d| d.abs() < 0.02);
                    assert!(near, "{x},{y}: {a:?} {b:?}");
                }
            }
        }
    }

    #[test]
    fn bytes_blur_like_floats() {
        let area = IRect::new(3, 5, 73, 55);
        let bytes = Placed::new(area, &ImageInfo::rgba(0, 0)).unwrap();
        let mut state = 7u32;
        for p in bytes.bitmap.write().bytes_mut().as_chunks_mut::<4>().0 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let a = (state >> 24) as u8;
            *p = [a, a / 2, a / 7, a];
        }
        let pool = Pool::new(0);
        let info = ImageInfo::rgba(0, 0).with_format(PixelFormat::RgbaF16);
        let copy = bytes.shader(TileMode::Decal);
        let floats = paint(&[(&copy, BlendMode::Src)], None, area, &info, &pool).unwrap();
        for edge in [TileMode::Decal, TileMode::Clamp, TileMode::Repeat, TileMode::Mirror] {
            for sigma in [1.2, 6.0, 21.0] {
                let blur = ImageFilter::Blur { sigma_x: sigma, sigma_y: sigma, edge, input: None };
                let cx =
                    Context { matrix: Matrix::IDENTITY, wanted: IRect::new(-20, 0, 90, 70), pool: &pool };
                let (a, b) = (blur.run(&bytes, &cx).unwrap(), blur.run(&floats, &cx).unwrap());
                assert_eq!(a.bounds(), b.bounds());
                for y in (a.y..a.bounds().bottom).step_by(3) {
                    for x in (a.x..a.bounds().right).step_by(5) {
                        let (p, q) = (at(&a, x, y), at(&b, x, y));
                        // Nobody sees the colour of a transparent pixel.
                        let seen = |c: Color| [c.r * c.a, c.g * c.a, c.b * c.a, c.a];
                        let near = seen(p).iter().zip(seen(q)).all(|(a, b)| (a - b).abs() < 0.006);
                        assert!(near, "{edge:?} {sigma} {x},{y}: {p:?} {q:?}");
                    }
                }
            }
        }
    }
}
