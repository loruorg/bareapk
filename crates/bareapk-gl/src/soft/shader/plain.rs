//! Finds fragment shaders that do no more than color a texture. Most shaders of flat games and of user interfaces are such
//! ones, and whole rows of their pixels can be made without running them.

use super::code::{Code, LEVEL, LOOK_ARGUMENTS, Level, Look, NAMED, PLACE, Reg, Step, Two};

/// A number that is the same in all pixels, or that comes from the corners.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Factor {
    Known(f32),
    Input(u32),
    Uniform { buffer: u32, at: u32 },
}

/// One number of a color: all factors and maybe a component of the texel, multiplied.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Product {
    pub factors: Vec<Factor>,
    pub texel: Option<u8>,
}

/// A shader with one color as its only result.
#[derive(Clone, PartialEq, Debug)]
pub struct Plain {
    /// The number of the sampler, and the inputs with the place in the texture.
    pub texture: Option<(u32, [u32; 2])>,
    /// What the shader adds to the number of the level.
    pub bias: Option<Product>,
    pub color: [Product; 4],
}

impl Product {
    fn of(factor: Factor) -> Self {
        // A product with 1 is the other factor.
        let factors = if factor == Factor::Known(1.0) { Vec::new() } else { vec![factor] };
        Self { factors, texel: None }
    }

    fn times(&self, other: &Self) -> Option<Self> {
        let texel = match (self.texel, other.texel) {
            (Some(_), Some(_)) => return None,
            (a, b) => a.or(b),
        };
        Some(Self { factors: [&self.factors[..], &other.factors].concat(), texel })
    }

    /// The input that it is, if it is nothing else.
    fn input(&self) -> Option<u32> {
        match (&self.factors[..], self.texel) {
            ([Factor::Input(at)], None) => Some(*at),
            _ => None,
        }
    }
}

/// None for every shader that does more.
pub fn find(code: &Code) -> Option<Plain> {
    if code.discards || code.memory > 0 || code.barriers > 0 {
        return None;
    }
    let mut registers: Vec<Option<Product>> = vec![None; code.registers as usize];
    let (mut texture, mut bias) = (None, None);
    let mut color: [Option<Product>; 4] = Default::default();
    let set = |all: &mut Vec<Option<Product>>, to: Reg, v: Option<Product>| all[to as usize] = v;
    for step in &code.steps {
        let get = |r: Reg| registers[r as usize].as_ref();
        match step {
            Step::Constant { to, bits } => {
                let v = Product::of(Factor::Known(f32::from_bits(*bits)));
                set(&mut registers, *to, Some(v));
            }
            Step::Copy { to, from } => {
                let v = get(*from).cloned();
                set(&mut registers, *to, v);
            }
            Step::Input { to, at } => {
                let v = (*at < NAMED).then(|| Product::of(Factor::Input(*at)));
                set(&mut registers, *to, v);
            }
            Step::Uniform { to, buffer, at } => {
                let v = Product::of(Factor::Uniform { buffer: *buffer, at: *at });
                set(&mut registers, *to, Some(v));
            }
            Step::Two { step, to, a, b } => {
                let v = match step {
                    Two::Mul => get(*a).zip(get(*b)).and_then(|(a, b)| a.times(b)),
                    _ => None,
                };
                set(&mut registers, *to, v);
            }
            // Their results are nothing that is known here, but maybe nobody wants them.
            Step::One { to, .. } | Step::Shift { to, .. } | Step::Select { to, .. } => {
                set(&mut registers, *to, None);
            }
            Step::Look(n) => {
                let call = &code.calls[*n as usize];
                let Look::Sample { level: level @ (Level::Auto | Level::Bias), compare: false, gather: None } =
                    call.look
                else {
                    return None;
                };
                let given = |i: usize| call.arguments[i].and_then(get).and_then(Product::input);
                let has_bias = level == Level::Bias;
                if has_bias {
                    bias = Some(call.arguments[LEVEL].and_then(get).filter(|p| p.texel.is_none())?.clone());
                }
                let is_known = |i: usize| i < PLACE + 2 || (i == LEVEL && has_bias);
                let only = (0..LOOK_ARGUMENTS).all(|i| is_known(i) || call.arguments[i].is_none());
                if texture.is_some() || !only {
                    return None;
                }
                texture = Some((call.slot, [given(PLACE)?, given(PLACE + 1)?]));
                for (c, to) in call.to.iter().enumerate() {
                    if let Some(to) = to {
                        let v = Product { factors: Vec::new(), texel: Some(c as u8) };
                        set(&mut registers, *to, Some(v));
                    }
                }
            }
            Step::Output { at, from } => *color.get_mut(*at as usize)? = Some(get(*from)?.clone()),
            _ => return None,
        }
    }
    let [Some(r), Some(g), Some(b), Some(a)] = color else { return None };
    Some(Plain { texture, bias, color: [r, g, b, a] })
}
