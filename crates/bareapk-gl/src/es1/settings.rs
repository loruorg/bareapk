//! `glLight`, `glTexEnv` and the other settings of version 1.1.

use super::{Environment, Fixed, LIGHTS, PLANES, UNITS};
use crate::api::{Gl, Stop};
use crate::context::Context;
use crate::context::convert::compare;
use crate::gl;

const BAD_WORD: Stop = Stop::Error(gl::INVALID_ENUM);
const BAD_VALUE: Stop = Stop::Error(gl::INVALID_VALUE);

fn four(v: &[f32]) -> Gl<[f32; 4]> {
    v.first_chunk().copied().ok_or(BAD_WORD)
}

/// How many numbers a setting has.
pub fn count_of(what: u32) -> usize {
    match what {
        gl::AMBIENT | gl::DIFFUSE | gl::SPECULAR | gl::EMISSION | gl::AMBIENT_AND_DIFFUSE | gl::POSITION => 4,
        gl::LIGHT_MODEL_AMBIENT | gl::FOG_COLOR | gl::TEXTURE_ENV_COLOR => 4,
        gl::SPOT_DIRECTION | gl::POINT_DISTANCE_ATTENUATION => 3,
        _ => 1,
    }
}

impl Fixed {
    pub fn set_light(&mut self, light: u32, what: u32, v: &[f32]) -> Gl<()> {
        let i = light.wrapping_sub(gl::LIGHT0) as usize;
        let model = *self.model.top();
        let own = self.lights.get_mut(i).filter(|_| i < LIGHTS).ok_or(BAD_WORD)?;
        let one = v[0];
        match what {
            gl::AMBIENT => own.ambient = four(v)?,
            gl::DIFFUSE => own.diffuse = four(v)?,
            gl::SPECULAR => own.specular = four(v)?,
            gl::POSITION => own.position = model.apply(four(v)?),
            gl::SPOT_DIRECTION => {
                let v: [f32; 3] = v.first_chunk().copied().ok_or(BAD_WORD)?;
                let turned = model.apply([v[0], v[1], v[2], 0.0]);
                own.direction = [turned[0], turned[1], turned[2]];
            }
            gl::SPOT_EXPONENT if (0.0..=128.0).contains(&one) => own.exponent = one,
            gl::SPOT_CUTOFF if (0.0..=90.0).contains(&one) || one == 180.0 => own.cutoff = one,
            gl::CONSTANT_ATTENUATION if one >= 0.0 => own.attenuation[0] = one,
            gl::LINEAR_ATTENUATION if one >= 0.0 => own.attenuation[1] = one,
            gl::QUADRATIC_ATTENUATION if one >= 0.0 => own.attenuation[2] = one,
            gl::SPOT_EXPONENT | gl::SPOT_CUTOFF => return Err(BAD_VALUE),
            gl::CONSTANT_ATTENUATION | gl::LINEAR_ATTENUATION | gl::QUADRATIC_ATTENUATION => {
                return Err(BAD_VALUE);
            }
            _ => return Err(BAD_WORD),
        }
        Ok(())
    }

    pub fn get_light(&self, light: u32, what: u32) -> Gl<Vec<f32>> {
        let own = self.lights.get(light.wrapping_sub(gl::LIGHT0) as usize).ok_or(BAD_WORD)?;
        Ok(match what {
            gl::AMBIENT => own.ambient.to_vec(),
            gl::DIFFUSE => own.diffuse.to_vec(),
            gl::SPECULAR => own.specular.to_vec(),
            gl::POSITION => own.position.to_vec(),
            gl::SPOT_DIRECTION => own.direction.to_vec(),
            gl::SPOT_EXPONENT => vec![own.exponent],
            gl::SPOT_CUTOFF => vec![own.cutoff],
            gl::CONSTANT_ATTENUATION => vec![own.attenuation[0]],
            gl::LINEAR_ATTENUATION => vec![own.attenuation[1]],
            gl::QUADRATIC_ATTENUATION => vec![own.attenuation[2]],
            _ => return Err(BAD_WORD),
        })
    }

    pub fn set_light_model(&mut self, what: u32, v: &[f32]) -> Gl<()> {
        match what {
            gl::LIGHT_MODEL_AMBIENT => self.scene_ambient = four(v)?,
            gl::LIGHT_MODEL_TWO_SIDE => self.two_sides = v[0] != 0.0,
            _ => return Err(BAD_WORD),
        }
        Ok(())
    }

    pub fn set_material(&mut self, face: u32, what: u32, v: &[f32]) -> Gl<()> {
        if face != gl::FRONT_AND_BACK {
            return Err(BAD_WORD);
        }
        let own = &mut self.material;
        match what {
            gl::AMBIENT => own.ambient = four(v)?,
            gl::DIFFUSE => own.diffuse = four(v)?,
            gl::AMBIENT_AND_DIFFUSE => (own.ambient, own.diffuse) = (four(v)?, four(v)?),
            gl::SPECULAR => own.specular = four(v)?,
            gl::EMISSION => own.emission = four(v)?,
            gl::SHININESS if (0.0..=128.0).contains(&v[0]) => own.shininess = v[0],
            gl::SHININESS => return Err(BAD_VALUE),
            _ => return Err(BAD_WORD),
        }
        Ok(())
    }

    pub fn get_material(&self, face: u32, what: u32) -> Gl<Vec<f32>> {
        if !matches!(face, gl::FRONT | gl::BACK) {
            return Err(BAD_WORD);
        }
        let own = &self.material;
        Ok(match what {
            gl::AMBIENT => own.ambient.to_vec(),
            gl::DIFFUSE => own.diffuse.to_vec(),
            gl::SPECULAR => own.specular.to_vec(),
            gl::EMISSION => own.emission.to_vec(),
            gl::SHININESS => vec![own.shininess],
            _ => return Err(BAD_WORD),
        })
    }

    pub fn set_fog(&mut self, what: u32, v: &[f32]) -> Gl<()> {
        match what {
            gl::FOG_MODE => {
                let mode = v[0] as u32;
                if !matches!(mode, gl::LINEAR | gl::EXP | gl::EXP2) {
                    return Err(BAD_WORD);
                }
                self.fog.mode = mode;
            }
            gl::FOG_DENSITY if v[0] >= 0.0 => self.fog.density = v[0],
            gl::FOG_DENSITY => return Err(BAD_VALUE),
            gl::FOG_START => self.fog.start = v[0],
            gl::FOG_END => self.fog.end = v[0],
            gl::FOG_COLOR => self.fog.color = four(v)?.map(|c| c.clamp(0.0, 1.0)),
            _ => return Err(BAD_WORD),
        }
        Ok(())
    }

    pub fn set_point(&mut self, what: u32, v: &[f32]) -> Gl<()> {
        if what == gl::POINT_DISTANCE_ATTENUATION {
            self.point.attenuation = v.first_chunk().copied().ok_or(BAD_WORD)?;
            return Ok(());
        }
        if v[0] < 0.0 {
            return Err(BAD_VALUE);
        }
        match what {
            gl::POINT_SIZE_MIN => self.point.least = v[0],
            gl::POINT_SIZE_MAX => self.point.most = v[0],
            gl::POINT_FADE_THRESHOLD_SIZE => self.point.fade = v[0],
            _ => return Err(BAD_WORD),
        }
        Ok(())
    }

    pub fn set_environment(&mut self, unit: usize, target: u32, what: u32, v: &[f32]) -> Gl<()> {
        let unit = unit.min(UNITS - 1);
        let own = &mut self.environments[unit];
        if target == gl::POINT_SPRITE_OES && what == gl::COORD_REPLACE_OES {
            own.replaces = v[0] != 0.0;
            return Ok(());
        }
        if target != gl::TEXTURE_ENV {
            return Err(BAD_WORD);
        }
        let word = v[0] as u32;
        let known = |list: &[u32]| if list.contains(&word) { Ok(word) } else { Err(BAD_WORD) };
        match what {
            gl::TEXTURE_ENV_COLOR => self.environment_colors[unit] = four(v)?.map(|c| c.clamp(0.0, 1.0)),
            gl::TEXTURE_ENV_MODE => {
                own.mode = known(&[gl::MODULATE, gl::DECAL, gl::BLEND, gl::REPLACE, gl::ADD, gl::COMBINE])?;
            }
            gl::COMBINE_RGB => {
                own.combine[0].0 = known(&[
                    gl::REPLACE,
                    gl::MODULATE,
                    gl::ADD,
                    gl::ADD_SIGNED,
                    gl::INTERPOLATE,
                    gl::SUBTRACT,
                    gl::DOT3_RGB,
                    gl::DOT3_RGBA,
                ])?;
            }
            gl::COMBINE_ALPHA => {
                own.combine[1].0 = known(&[
                    gl::REPLACE,
                    gl::MODULATE,
                    gl::ADD,
                    gl::ADD_SIGNED,
                    gl::INTERPOLATE,
                    gl::SUBTRACT,
                ])?;
            }
            gl::RGB_SCALE | gl::ALPHA_SCALE => {
                if ![1.0, 2.0, 4.0].contains(&v[0]) {
                    return Err(BAD_VALUE);
                }
                own.scale[usize::from(what == gl::ALPHA_SCALE)] = v[0] as u8;
            }
            _ => {
                let Some((alpha, operand, i)) = part_of(what) else { return Err(BAD_WORD) };
                let sources = [gl::TEXTURE, gl::CONSTANT, gl::PRIMARY_COLOR, gl::PREVIOUS];
                let word = if !operand {
                    known(&sources)?
                } else if alpha {
                    known(&[gl::SRC_ALPHA, gl::ONE_MINUS_SRC_ALPHA])?
                } else {
                    known(&[gl::SRC_COLOR, gl::ONE_MINUS_SRC_COLOR, gl::SRC_ALPHA, gl::ONE_MINUS_SRC_ALPHA])?
                };
                let place = &mut own.combine[usize::from(alpha)];
                if operand {
                    place.2[i] = word;
                } else {
                    place.1[i] = word;
                }
            }
        }
        Ok(())
    }

    pub fn get_environment(&self, unit: usize, target: u32, what: u32) -> Gl<Vec<f32>> {
        let unit = unit.min(UNITS - 1);
        let own: &Environment = &self.environments[unit];
        if target == gl::POINT_SPRITE_OES && what == gl::COORD_REPLACE_OES {
            return Ok(vec![f32::from(u8::from(own.replaces))]);
        }
        if target != gl::TEXTURE_ENV {
            return Err(BAD_WORD);
        }
        let word = |v: u32| vec![v as f32];
        Ok(match what {
            gl::TEXTURE_ENV_COLOR => self.environment_colors[unit].to_vec(),
            gl::TEXTURE_ENV_MODE => word(own.mode),
            gl::COMBINE_RGB => word(own.combine[0].0),
            gl::COMBINE_ALPHA => word(own.combine[1].0),
            gl::RGB_SCALE => word(own.scale[0].into()),
            gl::ALPHA_SCALE => word(own.scale[1].into()),
            _ => {
                let (alpha, operand, i) = part_of(what).ok_or(BAD_WORD)?;
                let place = &own.combine[usize::from(alpha)];
                word(if operand { place.2[i] } else { place.1[i] })
            }
        })
    }
}

/// What a word for a source or operand means: of alpha, an operand, and its number.
fn part_of(what: u32) -> Option<(bool, bool, usize)> {
    Some(match what {
        gl::SRC0_RGB..=gl::SRC2_RGB => (false, false, (what - gl::SRC0_RGB) as usize),
        gl::SRC0_ALPHA..=gl::SRC2_ALPHA => (true, false, (what - gl::SRC0_ALPHA) as usize),
        gl::OPERAND0_RGB..=gl::OPERAND2_RGB => (false, true, (what - gl::OPERAND0_RGB) as usize),
        gl::OPERAND0_ALPHA..=gl::OPERAND2_ALPHA => (true, true, (what - gl::OPERAND0_ALPHA) as usize),
        _ => return None,
    })
}

impl Context {
    /// The settings of version 1.1. Other contexts have none, and its functions fail there.
    pub(crate) fn fixed(&mut self) -> Gl<&mut Fixed> {
        self.es1.as_deref_mut().ok_or(Stop::Error(gl::INVALID_OPERATION))
    }

    /// The part of `glEnable` that only version 1.1 has. False when the word means something else.
    pub(crate) fn fixed_switch(&mut self, what: u32, on: bool) -> Gl<bool> {
        let unit = self.textures.active.min(UNITS - 1);
        let f = self.fixed()?;
        let light = what.wrapping_sub(gl::LIGHT0) as usize;
        let plane = what.wrapping_sub(gl::CLIP_PLANE0) as usize;
        match what {
            _ if light < LIGHTS => f.lights[light].on = on,
            _ if plane < PLANES => f.planes_on = f.planes_on & !(1 << plane) | u8::from(on) << plane,
            gl::LIGHTING => f.lighting = on,
            gl::COLOR_MATERIAL => f.color_material = on,
            gl::NORMALIZE => f.normalize = on,
            gl::RESCALE_NORMAL => f.rescale = on,
            gl::FOG => f.fog.on = on,
            gl::ALPHA_TEST => f.alpha_test = on,
            gl::TEXTURE_2D => f.environments[unit].flat = on,
            gl::TEXTURE_CUBE_MAP => f.environments[unit].cube = on,
            gl::TEXTURE_EXTERNAL_OES => f.environments[unit].external = on,
            gl::POINT_SMOOTH => f.point.smooth = on,
            gl::POINT_SPRITE_OES => f.point.sprite = on,
            gl::LINE_SMOOTH => f.line_smooth = on,
            gl::MULTISAMPLE => f.multisample = on,
            gl::COLOR_LOGIC_OP => f.logic_on = on,
            gl::SAMPLE_ALPHA_TO_ONE => {}
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub(crate) fn fixed_is_enabled(&self, what: u32) -> Option<bool> {
        let f = self.es1.as_deref()?;
        let unit = self.textures.active.min(UNITS - 1);
        let light = what.wrapping_sub(gl::LIGHT0) as usize;
        let plane = what.wrapping_sub(gl::CLIP_PLANE0) as usize;
        let array = |i: usize| self.vertices.current_ref().is_some_and(|v| v.attributes[i].enabled);
        Some(match what {
            _ if light < LIGHTS => f.lights[light].on,
            _ if plane < PLANES => f.planes_on >> plane & 1 != 0,
            gl::LIGHTING => f.lighting,
            gl::COLOR_MATERIAL => f.color_material,
            gl::NORMALIZE => f.normalize,
            gl::RESCALE_NORMAL => f.rescale,
            gl::FOG => f.fog.on,
            gl::ALPHA_TEST => f.alpha_test,
            gl::TEXTURE_2D => f.environments[unit].flat,
            gl::TEXTURE_CUBE_MAP => f.environments[unit].cube,
            gl::TEXTURE_EXTERNAL_OES => f.environments[unit].external,
            gl::POINT_SMOOTH => f.point.smooth,
            gl::POINT_SPRITE_OES => f.point.sprite,
            gl::LINE_SMOOTH => f.line_smooth,
            gl::MULTISAMPLE => f.multisample,
            gl::COLOR_LOGIC_OP => f.logic_on,
            gl::SAMPLE_ALPHA_TO_ONE => false,
            gl::VERTEX_ARRAY => array(super::POSITION),
            gl::NORMAL_ARRAY => array(super::NORMAL),
            gl::COLOR_ARRAY => array(super::COLOR),
            gl::POINT_SIZE_ARRAY_OES => array(super::POINT_SIZE),
            gl::TEXTURE_COORD_ARRAY => array(super::TEXTURE + f.client_unit),
            _ => return None,
        })
    }

    /// The location of an array of version 1.1.
    pub(crate) fn fixed_array(&mut self, what: u32) -> Gl<usize> {
        let f = self.fixed()?;
        Ok(match what {
            gl::VERTEX_ARRAY => super::POSITION,
            gl::NORMAL_ARRAY => super::NORMAL,
            gl::COLOR_ARRAY => super::COLOR,
            gl::POINT_SIZE_ARRAY_OES => super::POINT_SIZE,
            gl::TEXTURE_COORD_ARRAY => super::TEXTURE + f.client_unit,
            _ => return Err(BAD_WORD),
        })
    }

    pub(crate) fn set_alpha_test(&mut self, function: u32, reference: f32) -> Gl<()> {
        let function = compare(function)?;
        let f = self.fixed()?;
        (f.alpha_function, f.alpha_reference) = (function, reference.clamp(0.0, 1.0));
        Ok(())
    }

    pub(crate) fn set_plane(&mut self, plane: u32, v: [f32; 4]) -> Gl<()> {
        let f = self.fixed()?;
        let i = plane.wrapping_sub(gl::CLIP_PLANE0) as usize;
        // The plane moves with the inverse of the matrix, so that a point keeps its distance.
        let inverse = invert(&f.model.top().0);
        let own = f.planes.get_mut(i).ok_or(BAD_WORD)?;
        *own = std::array::from_fn(|c| (0..4).map(|r| v[r] * inverse[c * 4 + r]).sum());
        Ok(())
    }
}

/// The inverse of a matrix, or zeros when there is none.
fn invert(m: &[f32; 16]) -> [f32; 16] {
    let mut rows: [[f32; 8]; 4] = std::array::from_fn(|r| {
        std::array::from_fn(|c| if c < 4 { m[c * 4 + r] } else { f32::from(u8::from(c - 4 == r)) })
    });
    for c in 0..4 {
        let best = (c..4).max_by(|a, b| rows[*a][c].abs().total_cmp(&rows[*b][c].abs())).unwrap_or(c);
        rows.swap(c, best);
        let pivot = rows[c][c];
        if pivot == 0.0 {
            return [0.0; 16];
        }
        rows[c].iter_mut().for_each(|v| *v /= pivot);
        for r in (0..4).filter(|r| *r != c) {
            let factor = rows[r][c];
            let own = rows[c];
            rows[r].iter_mut().zip(own).for_each(|(v, o)| *v -= factor * o);
        }
    }
    std::array::from_fn(|n| rows[n % 4][4 + n / 4])
}

#[cfg(test)]
mod tests {
    use super::super::matrix::Matrix;
    use super::*;

    #[test]
    fn an_inverse_goes_back() {
        let m = Matrix::translation(1.0, 2.0, 3.0).times(&Matrix::rotation(30.0, 1.0, 2.0, 0.5));
        let one = m.times(&Matrix(invert(&m.0)));
        assert!(one.0.iter().zip(Matrix::IDENTITY.0).all(|(a, b)| (a - b).abs() < 1e-5));
        assert_eq!(invert(&[0.0; 16]), [0.0; 16]);
    }
}
