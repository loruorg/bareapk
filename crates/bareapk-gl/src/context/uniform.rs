//! `glUniform...` and `glGetUniform...`.

use std::sync::Arc;

use super::program::{Executable, next_number};
use super::{Context, fail, positive};
use crate::api::{Gl, Stop};
use crate::gl;
use crate::glsl::types::{Scalar, Shape, Type};
use crate::limits;

/// Numbers that a program gives to a uniform.
#[derive(Clone, Copy)]
pub struct Given<'a> {
    pub shape: Shape,
    pub transpose: bool,
    /// The bits of all numbers.
    pub words: &'a [u32],
}

impl Context {
    /// The program that `glUniform...` changes.
    fn uniform_target(&self) -> Gl<Arc<Executable>> {
        if let Some(active) = &self.programs.active {
            return Ok(active.clone());
        }
        let pipeline = self.programs.pipeline.object.as_ref();
        let program = pipeline.and_then(|p| p.lock().active.object.clone());
        let active = program.as_ref().and_then(|p| p.program()).and_then(|p| p.0.lock().active.clone());
        active.ok_or(Stop::Error(gl::INVALID_OPERATION))
    }

    /// `program` is None for the one that is in use.
    pub(crate) fn uniform(
        &mut self,
        program: Option<u32>,
        location: i32,
        count: i32,
        g: Given<'_>,
    ) -> Gl<()> {
        let executable = match program {
            None => self.uniform_target()?,
            Some(name) => self.executable(name)?,
        };
        let count = positive(count)?;
        if g.transpose && self.version < 30 {
            return fail(gl::INVALID_VALUE);
        }
        if location == -1 {
            return Ok(());
        }
        let linked = &executable.linked;
        let place = usize::try_from(location).ok().and_then(|l| linked.locations.get(l).copied().flatten());
        let Some((uniform, element)) = place else { return fail(gl::INVALID_OPERATION) };
        let u = &linked.uniforms[uniform as usize];
        if count > 1 && !u.is_array {
            return fail(gl::INVALID_OPERATION);
        }
        let count = count.min(u.count - element) as usize;
        let mut values = executable.values.lock();
        match &u.ty {
            Type::Sampler(_) => {
                if g.shape != Shape::vector(Scalar::Int, 1) {
                    return fail(gl::INVALID_OPERATION);
                }
                let units = &g.words[..count];
                if units.iter().any(|v| *v as usize >= limits::COMBINED_TEXTURE_UNITS) {
                    return fail(gl::INVALID_VALUE);
                }
                values.units[(u.slot + element) as usize..][..count].copy_from_slice(units);
            }
            Type::Value(shape) => {
                let truth = shape.scalar == Scalar::Bool
                    && g.shape.scalar != Scalar::Bool
                    && (shape.columns, shape.rows) == (g.shape.columns, g.shape.rows);
                if g.shape != *shape && !truth {
                    return fail(gl::INVALID_OPERATION);
                }
                let mut changed = false;
                let size = shape.components();
                let stride = u.array_stride as usize;
                let column = if shape.is_matrix() { u.matrix_stride as usize } else { 0 };
                for (i, words) in g.words.chunks_exact(size).take(count).enumerate() {
                    let start = u.offset as usize + (element as usize + i) * stride;
                    for (n, word) in words.iter().enumerate() {
                        let (columns, rows) = (shape.columns as usize, shape.rows as usize);
                        let (c, r) =
                            if g.transpose { (n % columns, n / columns) } else { (n / rows, n % rows) };
                        let word = match truth {
                            true if g.shape.scalar == Scalar::Float => (f32::from_bits(*word) != 0.0).into(),
                            true => (*word != 0).into(),
                            false => *word,
                        };
                        let to = &mut values.bytes[start + c * column + r * 4..][..4];
                        let word = word.to_le_bytes();
                        if *to != word {
                            to.copy_from_slice(&word);
                            changed = true;
                        }
                    }
                }
                if changed {
                    values.number = next_number();
                }
            }
            // The text of the shader chooses the unit of an image.
            _ => return fail(gl::INVALID_OPERATION),
        }
        Ok(())
    }

    /// The bits of the numbers of a uniform, and their type.
    pub(crate) fn get_uniform(&mut self, program: u32, location: i32) -> Gl<(Scalar, Vec<u32>)> {
        let executable = self.executable(program)?;
        let linked = &executable.linked;
        let place = usize::try_from(location).ok().and_then(|l| linked.locations.get(l).copied().flatten());
        let Some((uniform, element)) = place else { return fail(gl::INVALID_OPERATION) };
        let u = &linked.uniforms[uniform as usize];
        let values = executable.values.lock();
        let slot = (u.slot + element) as usize;
        Ok(match &u.ty {
            Type::Sampler(_) => (Scalar::Int, vec![values.units[slot]]),
            Type::Image(_) => (Scalar::Int, vec![values.images[slot]]),
            Type::Value(shape) => {
                let start = (u.offset + element * u.array_stride) as usize;
                let words = (0..shape.components()).map(|n| {
                    let (c, r) = (n / shape.rows as usize, n % shape.rows as usize);
                    let at = start + c * u.matrix_stride as usize + r * 4;
                    values.bytes[at..at + 4].try_into().map_or(0, u32::from_le_bytes)
                });
                (shape.scalar, words.collect())
            }
            _ => return fail(gl::INVALID_OPERATION),
        })
    }
}
