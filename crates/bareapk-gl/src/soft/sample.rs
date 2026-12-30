//! Reads textures for shaders.

use super::flat::{Colors, Flat, wrap};
use super::shader::code::{
    Call, LAYER, LEVEL, Lanes, Level as Wanted, Look, OFFSET, PLACE, REFERENCE, SLOPE_X, SLOPE_Y, TRUE, VALUE,
};
use super::shader::frame::{Answer, Arguments};
use super::texture::{Level, SoftTexture, linear};
use crate::device::{Channel, Compare, Filter, Kind, SamplerState, Texture, Wrap};
use crate::pixels::convert::{read_texel, write_texel};
use crate::pixels::format::{Class, Format};

/// A texture that shaders read or write. The memory belongs to a lock that somebody holds as long as the view lives.
#[derive(Clone, Copy)]
pub struct View<'a> {
    texture: &'a SoftTexture,
    at: *mut u8,
    /// How the texels are read, which can lack the curve of sRGB.
    format: Format,
}

// SAFETY: texels are read, or written one after the other to places that only this draw uses.
unsafe impl Sync for View<'_> {}
// SAFETY: as above.
unsafe impl Send for View<'_> {}

impl<'a> View<'a> {
    /// # Safety
    /// `at` is the memory of the texture, and a lock on it lives as long as the view.
    pub unsafe fn new(texture: &'a SoftTexture, at: *mut u8) -> Self {
        Self { texture, at, format: texture.description().format }
    }

    /// Gives the texels as they are, without the curve of sRGB.
    pub fn plain(self) -> Self {
        Self { format: self.format.linear(), ..self }
    }

    fn level(&self, level: u32) -> &Level {
        let all = self.texture.levels();
        &all[(level as usize).min(all.len() - 1)]
    }

    fn place(&self, level: &Level, x: u32, y: u32, z: u32, sample: u32) -> *mut u8 {
        debug_assert!(x < level.width && y < level.height && z < level.depth);
        let mut skip = level.start
            + level.layer * z as usize
            + level.row * y as usize
            + self.texture.texel() * x as usize;
        if let Some(planes) = self.texture.planes().filter(|_| sample > 0) {
            // SAFETY: the mark of the pixel lies in the memory of the texture.
            let split = unsafe { self.at.add(planes.mark(x, y, z)).read() } != 0;
            skip += planes.plane * if split { sample as usize } else { 0 };
        }
        // SAFETY: the texel lies in the level, which lies in the memory of the texture.
        unsafe { self.at.add(skip) }
    }

    /// The numbers of a texel that exists.
    fn texel(&self, level: &Level, x: u32, y: u32, z: u32, sample: u32) -> [u32; 4] {
        let at = self.place(level, x, y, z, sample);
        if self.format == Format::Rgba8 {
            // SAFETY: the texel has four bytes.
            let bytes = unsafe { at.cast::<[u8; 4]>().read() };
            return bytes.map(|b| (f32::from(b) * (1.0 / 255.0)).to_bits());
        }
        // SAFETY: the texel has as many bytes as its format says.
        let bytes = unsafe { std::slice::from_raw_parts(at, self.format.bytes()) };
        let v = read_texel(self.format, bytes);
        if !self.format.is_srgb() {
            return v;
        }
        let light = |v: u32| linear(f32::from_bits(v)).to_bits();
        [light(v[0]), light(v[1]), light(v[2]), v[3]]
    }
}

/// A texture with its sampler.
pub struct Sight<'a> {
    pub view: View<'a>,
    pub first_level: u32,
    pub levels: u32,
    pub order: [Channel; 4],
    pub stencil: bool,
    pub state: SamplerState,
}

/// All that a shader can ask.
#[derive(Default)]
pub struct Pictures<'a> {
    pub samplers: Vec<Option<Sight<'a>>>,
    /// Pictures that the shader reads and writes, with the level and the only layer.
    pub images: Vec<Option<(View<'a>, u32, Option<u32>)>>,
}

/// Answers a question of a shader.
#[inline(always)]
fn reply(
    pictures: *const (),
    call: *const Call,
    arguments: *const Arguments,
    to: *mut [Lanes; 4],
    mask: *const Lanes,
) {
    // SAFETY: the frame has the address of these pictures, and the shader gives addresses of its own memory.
    let (pictures, call, a, to, mask) =
        unsafe { (&*pictures.cast::<Pictures<'_>>(), &*call, &*arguments, &mut *to, &*mask) };
    match call.look {
        Look::StoredFetch | Look::StoredSize | Look::Store => stored(pictures, call, a, to, mask),
        look => {
            let Some(Some(s)) = pictures.samplers.get(call.slot as usize) else {
                // A texture that is not complete is black.
                *to = [[0; 4], [0; 4], [0; 4], [1.0f32.to_bits(); 4]];
                return;
            };
            match look {
                Look::Sample { level, compare, gather } => s.sample(level, compare, gather, a, to),
                _ => s.answer(look, a, to),
            }
        }
    }
}

extern "C" fn answer(
    pictures: *const (),
    call: *const Call,
    a: *const Arguments,
    to: *mut [Lanes; 4],
    mask: *const Lanes,
) {
    reply(pictures, call, a, to, mask);
}

#[cfg(target_arch = "x86_64")]
extern "C" fn answer_wide(
    pictures: *const (),
    call: *const Call,
    a: *const Arguments,
    to: *mut [Lanes; 4],
    mask: *const Lanes,
) {
    #[target_feature(enable = "avx2")]
    fn wide(
        pictures: *const (),
        call: *const Call,
        a: *const Arguments,
        to: *mut [Lanes; 4],
        mask: *const Lanes,
    ) {
        reply(pictures, call, a, to, mask);
    }
    // SAFETY: `answerer` gives this function only to processors that have the instructions.
    unsafe { wide(pictures, call, a, to, mask) };
}

/// The function that answers the questions of shaders. `wide` takes the one for processors with [`has_wide`].
pub fn answerer(wide: bool) -> Answer {
    #[cfg(target_arch = "x86_64")]
    if wide && has_wide() {
        return answer_wide;
    }
    let _ = wide;
    answer
}

/// Whether the processor has the instructions of the second copies of functions. Other kinds of processors have all that the
/// compiler can use in their first ones.
pub fn has_wide() -> bool {
    #[cfg(target_arch = "x86_64")]
    return std::arch::is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    false
}

fn stored(pictures: &Pictures<'_>, call: &Call, a: &Arguments, to: &mut [Lanes; 4], mask: &Lanes) {
    let Some(Some((view, level, layer))) = pictures.images.get(call.slot as usize) else {
        *to = [[0; 4]; 4];
        return;
    };
    let l = *view.level(*level);
    if call.look == Look::StoredSize {
        *to = [[l.width; 4], [l.height; 4], [l.depth; 4], [0; 4]];
        return;
    }
    let is_3d = view.texture.description().kind == Kind::D3;
    for i in 0..4 {
        let z = layer.unwrap_or(if is_3d { a[PLACE + 2][i] } else { a[LAYER][i] });
        let (x, y) = (a[PLACE][i], a[PLACE + 1][i]);
        let inside = x < l.width && y < l.height && z < l.depth;
        if call.look == Look::StoredFetch {
            let v = if inside { view.texel(&l, x, y, z, 0) } else { [0; 4] };
            (0..4).for_each(|c| to[c][i] = v[c]);
        } else if inside && mask[i] == TRUE {
            let at = view.place(&l, x, y, z, 0);
            // SAFETY: the texel has as many bytes as its format says. Shaders that write the same texel at the same time
            // leave the result open, and each write is one of whole texels here.
            let bytes = unsafe { std::slice::from_raw_parts_mut(at, view.format.bytes()) };
            write_texel(view.format, [0, 1, 2, 3].map(|c| a[VALUE + c][i]), bytes);
        }
    }
}

/// The side of a cube that a direction meets, and the place on it.
fn side(d: [f32; 3]) -> (u32, [f32; 2]) {
    let [x, y, z] = d;
    let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
    let (side, s, t, most) = if ax >= ay && ax >= az {
        if x >= 0.0 { (0, -z, -y, ax) } else { (1, z, -y, ax) }
    } else if ay >= az {
        if y >= 0.0 { (2, x, z, ay) } else { (3, x, -z, ay) }
    } else if z >= 0.0 {
        (4, x, -y, az)
    } else {
        (5, -x, -y, az)
    };
    (side, place_on(s, t, most))
}

fn place_on(s: f32, t: f32, most: f32) -> [f32; 2] {
    let half = 0.5 / most.max(f32::MIN_POSITIVE);
    [s * half + 0.5, t * half + 0.5]
}

/// The place of a direction on a side that another direction has met.
fn place_on_side(side: u32, [x, y, z]: [f32; 3]) -> [f32; 2] {
    match side {
        0 => place_on(-z, -y, x.abs()),
        1 => place_on(z, -y, x.abs()),
        2 => place_on(x, z, y.abs()),
        3 => place_on(x, -z, y.abs()),
        4 => place_on(x, -y, z.abs()),
        _ => place_on(-x, -y, z.abs()),
    }
}

fn compare(test: Compare, reference: f32, stored: f32) -> bool {
    match test {
        Compare::Never => false,
        Compare::Less => reference < stored,
        Compare::Equal => reference == stored,
        Compare::LessEqual => reference <= stored,
        Compare::Greater => reference > stored,
        Compare::NotEqual => reference != stored,
        Compare::GreaterEqual => reference >= stored,
        Compare::Always => true,
    }
}

/// How one of the four reads a level.
struct Spot {
    place: [f32; 3],
    /// The layer of an array, or the side of a cube.
    layer: u32,
    offset: [i32; 3],
    /// The test and the depth that is compared.
    test: Option<(Compare, f32)>,
}

impl Sight<'_> {
    fn kind(&self) -> Kind {
        self.view.texture.description().kind
    }

    fn answer(&self, look: Look, a: &Arguments, to: &mut [Lanes; 4]) {
        let description = self.view.texture.description();
        match look {
            Look::Fetch => {
                for i in 0..4 {
                    let wanted = a[LEVEL][i];
                    let multi = description.samples > 1;
                    let (level, sample) = if multi {
                        (self.first_level, wanted)
                    } else {
                        (self.first_level.wrapping_add(wanted), 0)
                    };
                    let z = if description.kind == Kind::D3 { a[PLACE + 2][i] } else { a[LAYER][i] };
                    let l = self.view.level(level);
                    let (x, y) = (a[PLACE][i], a[PLACE + 1][i]);
                    let inside = x < l.width
                        && y < l.height
                        && z < l.depth
                        && (if multi { sample < description.samples } else { wanted < self.levels });
                    let v = if inside { self.numbers(l, x, y, z, sample) } else { [0; 4] };
                    (0..4).for_each(|c| to[c][i] = v[c]);
                }
            }
            Look::Size => {
                for i in 0..4 {
                    let l =
                        self.view.level(self.first_level + a[LEVEL][i].min(self.levels.saturating_sub(1)));
                    [to[0][i], to[1][i], to[2][i]] = [l.width, l.height, l.depth];
                }
            }
            Look::Levels => to[0] = [self.levels; 4],
            Look::Layers => {
                let sides = if description.kind == Kind::CubeArray { 6 } else { 1 };
                to[0] = [description.depth / sides; 4];
            }
            _ => to[0] = [description.samples.max(1); 4],
        }
    }

    /// The numbers of a texel in the order that the program wants.
    fn numbers(&self, l: &Level, x: u32, y: u32, z: u32, sample: u32) -> [u32; 4] {
        let mut v = self.view.texel(l, x, y, z, sample);
        if self.stencil {
            v = [v[1], 0, 0, 1];
        }
        if self.order == Channel::PLAIN {
            return v;
        }
        let whole = self.stencil || !matches!(self.view.format.class(), Class::Float | Class::Depth);
        let one = if whole { 1 } else { 1.0f32.to_bits() };
        self.order.map(|c| match c {
            Channel::R => v[0],
            Channel::G => v[1],
            Channel::B => v[2],
            Channel::A => v[3],
            Channel::Zero => 0,
            Channel::One => one,
        })
    }

    /// The level between texels and pixels: 0 when they have the same size, and more when texels are smaller.
    fn slope_level(&self, dx: [f32; 3], dy: [f32; 3]) -> f32 {
        let l = self.view.level(self.first_level);
        let depth = if self.kind() == Kind::D3 { l.depth as f32 } else { 0.0 };
        let size = [l.width as f32, l.height as f32, depth];
        let length = |d: [f32; 3]| (0..3).map(|i| (d[i] * size[i]).powi(2)).sum::<f32>();
        0.5 * length(dx).max(length(dy)).log2()
    }

    #[inline(always)]
    fn sample(
        &self,
        wanted: Wanted,
        is_shadow: bool,
        gather: Option<u8>,
        a: &Arguments,
        to: &mut [Lanes; 4],
    ) {
        let kind = self.kind();
        let is_cube = matches!(kind, Kind::Cube | Kind::CubeArray);
        let float = |at: usize, i: usize| f32::from_bits(a[at][i]);
        let place = |i: usize| [float(PLACE, i), float(PLACE + 1, i), float(PLACE + 2, i)];
        // Slopes for all four come from the first and the pixels beside it.
        let beside = |i: usize| {
            if is_cube {
                let (own, at) = side(place(0));
                let there = place_on_side(own, place(i));
                [there[0] - at[0], there[1] - at[1], 0.0]
            } else {
                let (own, there) = (place(0), place(i));
                [there[0] - own[0], there[1] - own[1], there[2] - own[2]]
            }
        };
        let quad = match wanted {
            Wanted::Auto | Wanted::Bias if !self.is_the_same_everywhere() => {
                self.slope_level(beside(1), beside(2))
            }
            _ => 0.0,
        };
        if gather.is_none()
            && !is_shadow
            && matches!(wanted, Wanted::Auto | Wanted::Zero | Wanted::Bias)
            && kind == Kind::D2
            && Flat::knows(self.view.format)
        {
            let level = if wanted == Wanted::Bias { quad + float(LEVEL, 0) } else { quad };
            let same_offset = (0..2).all(|c| a[OFFSET + c] == [0; 4]);
            let same_bias = wanted != Wanted::Bias || a[LEVEL] == [a[LEVEL][0]; 4];
            if same_offset && same_bias && !self.state.wrap[..2].contains(&Wrap::Border) {
                return self.sample_flat(level, a, to);
            }
        }
        for i in 0..4 {
            let (mut at, mut layer) = (place(i), 0);
            let own_side = is_cube.then(|| side(at));
            if let Some((side, on)) = own_side {
                (at, layer) = ([on[0], on[1], 0.0], side);
            }
            match kind {
                Kind::CubeArray => {
                    let last = self.view.texture.description().depth / 6;
                    layer += (a[LAYER][i] as i32).clamp(0, last as i32 - 1) as u32 * 6;
                }
                Kind::D2Array => {
                    let last = self.view.texture.description().depth as i32 - 1;
                    layer = (a[LAYER][i] as i32).clamp(0, last) as u32;
                }
                _ => {}
            }
            let level = match wanted {
                Wanted::Auto => quad,
                Wanted::Bias => quad + float(LEVEL, i),
                Wanted::Zero => 0.0,
                Wanted::Exact => float(LEVEL, i),
                Wanted::Slopes => {
                    let slope = |at: usize| [float(at, i), float(at + 1, i), float(at + 2, i)];
                    let (mut dx, mut dy) = (slope(SLOPE_X), slope(SLOPE_Y));
                    if let Some((side, on)) = own_side {
                        let d = place(i);
                        let moved = |s: [f32; 3]| {
                            let there = place_on_side(side, [d[0] + s[0], d[1] + s[1], d[2] + s[2]]);
                            [there[0] - on[0], there[1] - on[1], 0.0]
                        };
                        (dx, dy) = (moved(dx), moved(dy));
                    }
                    self.slope_level(dx, dy)
                }
            };
            let test = if is_shadow { self.state.compare.map(|c| (c, float(REFERENCE, i))) } else { None };
            let offset = [0, 1, 2].map(|c| a[OFFSET + c][i] as i32);
            let spot = Spot { place: at, layer, offset, test };
            let v = match gather {
                Some(c) => self.gather(&spot, c),
                None => self.filtered(&spot, level),
            };
            (0..4).for_each(|c| to[c][i] = v[c].to_bits());
        }
    }

    /// Whether [`flat_level`](Self::flat_level) can know the texture.
    pub fn is_flat(&self) -> bool {
        self.kind() == Kind::D2
            && Flat::knows(self.view.format)
            && !self.stencil
            && !self.state.wrap[..2].contains(&Wrap::Border)
    }

    pub fn format(&self) -> Format {
        self.view.format
    }

    /// The only level that is read, when the place changes by these amounts to the right and up. None when two are mixed.
    pub fn flat_level(&self, right: [f32; 3], up: [f32; 3]) -> Option<Flat> {
        let level = if self.is_the_same_everywhere() { 0.0 } else { self.slope_level(right, up) };
        let (level, filter, part) = self.level_of(level);
        let modes = [self.state.wrap[0], self.state.wrap[1]];
        // SAFETY: the memory belongs to the texture and lives as long as this, and the caller has asked `is_flat`.
        let flat =
            || unsafe { Flat::new(self.view.at, self.view.level(level), modes, filter == Filter::Linear) };
        (part == 0.0).then(flat)
    }

    /// Whether a texture looks the same however far away it is.
    fn is_the_same_everywhere(&self) -> bool {
        self.state.levels.is_none() && self.state.magnify == self.state.minify
    }

    /// The level that a place is read from, its filter, and how much of the next level is mixed with it.
    fn level_of(&self, level: f32) -> (u32, Filter, f32) {
        let s = &self.state;
        let [least, most] = s.lod.map(f32::from_bits);
        let level = if level.is_nan() { 0.0 } else { level.max(least).min(most) };
        if level <= self.turn() {
            return (self.first_level, s.magnify, 0.0);
        }
        let last = self.levels.saturating_sub(1) as f32;
        match s.levels {
            None => (self.first_level, s.minify, 0.0),
            Some(Filter::Nearest) => {
                let n = (level + 0.5).ceil() - 1.0;
                (self.first_level + n.clamp(0.0, last) as u32, s.minify, 0.0)
            }
            Some(Filter::Linear) => {
                let level = level.clamp(0.0, last);
                (self.first_level + level as u32, s.minify, level.fract())
            }
        }
    }

    /// Between a smooth large texture and a rough small one lies a half, so that no line shows.
    fn turn(&self) -> f32 {
        let s = &self.state;
        let differs = s.magnify == Filter::Linear && s.minify == Filter::Nearest && s.levels.is_some();
        if differs { 0.5 } else { 0.0 }
    }

    /// The common case: a flat texture with a byte for each number.
    #[inline(always)]
    fn sample_flat(&self, level: f32, a: &Arguments, to: &mut [Lanes; 4]) {
        let (level, filter, part) = self.level_of(level);
        let read = |level: u32| {
            let (l, s) = (self.view.level(level), &self.state);
            let modes = [s.wrap[0], s.wrap[1]];
            // SAFETY: the memory belongs to the texture and lives as long as this, and the caller has looked at the rest.
            let flat = unsafe { Flat::new(self.view.at, l, modes, filter == Filter::Linear) };
            flat.read(self.view.format, [&a[PLACE], &a[PLACE + 1]])
        };
        let mut v = read(level);
        if part > 0.0 {
            let far = read(level + 1);
            for (v, far) in v.iter_mut().zip(&far) {
                v.iter_mut().zip(far).for_each(|(v, far)| *v += (far - *v) * part);
            }
        }
        if self.order != Channel::PLAIN {
            v = self.ordered(v);
        }
        *to = v.map(|c| c.map(f32::to_bits));
    }

    fn ordered(&self, v: Colors) -> Colors {
        self.order.map(|c| match c {
            Channel::R => v[0],
            Channel::G => v[1],
            Channel::B => v[2],
            Channel::A => v[3],
            Channel::Zero => [0.0; 4],
            Channel::One => [1.0; 4],
        })
    }

    /// The color at a place, from one or two levels.
    fn filtered(&self, spot: &Spot, level: f32) -> [f32; 4] {
        let (level, filter, part) = self.level_of(level);
        let near = self.on_level(spot, level, filter);
        if part == 0.0 {
            return near;
        }
        let far = self.on_level(spot, level + 1, filter);
        std::array::from_fn(|c| near[c] + (far[c] - near[c]) * part)
    }

    fn color(&self, l: &Level, spot: &Spot, x: Option<u32>, y: Option<u32>, z: Option<u32>) -> [f32; 4] {
        let v = match (x, y, z) {
            (Some(x), Some(y), Some(z)) => self.numbers(l, x, y, z, 0).map(f32::from_bits),
            _ => self.state.border.map(f32::from_bits),
        };
        match spot.test {
            Some((test, reference)) => [f32::from(u8::from(compare(test, reference, v[0]))); 4],
            None => v,
        }
    }

    fn on_level(&self, spot: &Spot, level: u32, filter: Filter) -> [f32; 4] {
        let l = *self.view.level(level);
        let is_3d = self.kind() == Kind::D3;
        let size = [l.width as i32, l.height as i32, if is_3d { l.depth as i32 } else { 1 }];
        let modes = if spot_is_on_cube(self.kind()) { [Wrap::Clamp; 3] } else { self.state.wrap };
        let scaled = |c: usize| {
            let v = spot.place[c] * size[c] as f32 + spot.offset[c] as f32;
            // Numbers that are no places give the first texel.
            if v.is_finite() { v.clamp(-1e9, 1e9) } else { 0.0 }
        };
        let layer = |i: i32| if is_3d { wrap(modes[2], i, size[2]) } else { Some(spot.layer) };
        if filter == Filter::Nearest {
            let at = |c: usize| wrap(modes[c], scaled(c).floor() as i32, size[c]);
            let z = if is_3d { scaled(2).floor() as i32 } else { 0 };
            return self.color(&l, spot, at(0), at(1), layer(z));
        }
        let (x, y) = (scaled(0) - 0.5, scaled(1) - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let xs = [0, 1].map(|d| wrap(modes[0], x0 as i32 + d, size[0]));
        let ys = [0, 1].map(|d| wrap(modes[1], y0 as i32 + d, size[1]));
        let plane = |z: Option<u32>| -> [f32; 4] {
            let [a, b, c, d] =
                [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(i, j)| self.color(&l, spot, xs[i], ys[j], z));
            std::array::from_fn(|n| {
                let (low, high) = (a[n] + (b[n] - a[n]) * fx, c[n] + (d[n] - c[n]) * fx);
                low + (high - low) * fy
            })
        };
        if !is_3d {
            return plane(layer(0));
        }
        let z = scaled(2) - 0.5;
        let fz = z - z.floor();
        let (near, far) = (plane(layer(z.floor() as i32)), plane(layer(z.floor() as i32 + 1)));
        std::array::from_fn(|n| near[n] + (far[n] - near[n]) * fz)
    }

    /// One component of the four texels that a smooth filter would mix.
    fn gather(&self, spot: &Spot, component: u8) -> [f32; 4] {
        let l = *self.view.level(self.first_level);
        let modes = if spot_is_on_cube(self.kind()) { [Wrap::Clamp; 3] } else { self.state.wrap };
        let first = |c: usize, size: u32| {
            let v = spot.place[c] * size as f32 + spot.offset[c] as f32 - 0.5;
            if v.is_finite() { v.clamp(-1e9, 1e9).floor() as i32 } else { 0 }
        };
        let (x, y) = (first(0, l.width), first(1, l.height));
        [(0, 1), (1, 1), (1, 0), (0, 0)].map(|(i, j)| {
            let (x, y) = (wrap(modes[0], x + i, l.width as i32), wrap(modes[1], y + j, l.height as i32));
            self.color(&l, spot, x, y, Some(spot.layer))[usize::from(component & 3)]
        })
    }
}

fn spot_is_on_cube(kind: Kind) -> bool {
    matches!(kind, Kind::Cube | Kind::CubeArray)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directions_meet_sides() {
        assert_eq!(side([2.0, 0.0, 0.0]), (0, [0.5, 0.5]));
        assert_eq!(side([0.0, -1.0, 0.5]), (3, [0.5, 0.25]));
        assert_eq!(side([0.5, 0.0, -1.0]), (5, [0.25, 0.5]));
        assert_eq!(place_on_side(5, [0.5, 0.0, -1.0]), [0.25, 0.5]);
    }
}
