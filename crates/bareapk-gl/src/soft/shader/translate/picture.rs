//! Questions to textures and images.

use naga::{Expression, ImageDimension, ImageQuery, SampleLevel, ShaderStage, TypeInner};

use super::{E, Made, Translator, Value};
use crate::soft::shader::code::{
    Call, LAYER, LEVEL, LOOK_ARGUMENTS, Level, Look, OFFSET, PLACE, REFERENCE, Reg, SLOPE_X, SLOPE_Y, Step,
    VALUE,
};

type Arguments = [Option<Reg>; LOOK_ARGUMENTS];

fn put(to: &mut Arguments, at: usize, values: &[Reg]) {
    to[at..].iter_mut().zip(values).for_each(|(to, v)| *to = Some(*v));
}

impl Translator<'_> {
    /// Asks a texture. The result has as many numbers as the expression.
    pub(super) fn look(&mut self, expression: &Expression, e: E) -> Made<Vec<Reg>> {
        let mut arguments = Arguments::default();
        let (image, look) = match expression {
            Expression::ImageSample {
                image,
                gather,
                coordinate,
                array_index,
                offset,
                level,
                depth_ref,
                ..
            } => {
                put(&mut arguments, PLACE, &self.numbers(*coordinate)?);
                if let Some(layer) = array_index {
                    put(&mut arguments, LAYER, &self.numbers(*layer)?);
                }
                if let Some(offset) = offset {
                    put(&mut arguments, OFFSET, &self.numbers(*offset)?);
                }
                if let Some(reference) = depth_ref {
                    put(&mut arguments, REFERENCE, &self.numbers(*reference)?);
                }
                let level = match level {
                    // Only pixels have others beside them.
                    SampleLevel::Auto if self.stage != ShaderStage::Fragment => Level::Zero,
                    SampleLevel::Auto => Level::Auto,
                    SampleLevel::Zero => Level::Zero,
                    SampleLevel::Exact(level) => {
                        put(&mut arguments, LEVEL, &self.numbers(*level)?);
                        Level::Exact
                    }
                    SampleLevel::Bias(bias) => {
                        put(&mut arguments, LEVEL, &self.numbers(*bias)?);
                        if self.stage == ShaderStage::Fragment { Level::Bias } else { Level::Exact }
                    }
                    SampleLevel::Gradient { x, y } => {
                        put(&mut arguments, SLOPE_X, &self.numbers(*x)?);
                        put(&mut arguments, SLOPE_Y, &self.numbers(*y)?);
                        Level::Slopes
                    }
                };
                let gather = gather.map(|c| c as u8);
                (*image, Look::Sample { level, compare: depth_ref.is_some(), gather })
            }
            Expression::ImageLoad { image, coordinate, array_index, sample, level } => {
                put(&mut arguments, PLACE, &self.numbers(*coordinate)?);
                if let Some(layer) = array_index {
                    put(&mut arguments, LAYER, &self.numbers(*layer)?);
                }
                if let Some(level) = level.or(*sample) {
                    put(&mut arguments, LEVEL, &self.numbers(level)?);
                }
                let stored = matches!(self.value(*image)?, Value::Stored(_));
                (*image, if stored { Look::StoredFetch } else { Look::Fetch })
            }
            Expression::ImageQuery { image, query } => {
                let stored = matches!(self.value(*image)?, Value::Stored(_));
                let look = match query {
                    ImageQuery::Size { .. } if stored => Look::StoredSize,
                    ImageQuery::Size { level } => {
                        if let Some(level) = level {
                            put(&mut arguments, LEVEL, &self.numbers(*level)?);
                        }
                        Look::Size
                    }
                    ImageQuery::NumLevels => Look::Levels,
                    ImageQuery::NumLayers if stored => Look::StoredLayers,
                    ImageQuery::NumLayers => {
                        if matches!(self.inner(*image), TypeInner::Image { dim: ImageDimension::Cube, .. }) {
                            Look::Cubes
                        } else {
                            Look::Layers
                        }
                    }
                    ImageQuery::NumSamples => Look::Samples,
                };
                (*image, look)
            }
            other => return Err(format!("{other:?} is no question to a texture")),
        };
        let shape = self.inner(e).clone();
        let count = self.size_of(&shape) as usize;
        let slot = self.picture_slot(image)?;
        let result = self.registers(count);
        let mut to = [None; 4];
        to.iter_mut().zip(&result).for_each(|(to, r)| *to = Some(*r));
        // An image can be written by somebody else, so only those that run may read it. A texture answers all.
        self.ask(Call { look, slot, arguments, to, mask: None });
        Ok(result)
    }

    fn ask(&mut self, call: Call) {
        self.code.calls.push(call);
        self.step(Step::Look(self.code.calls.len() as u32 - 1));
    }

    fn picture_slot(&mut self, image: E) -> Made<u32> {
        match self.value(image)? {
            Value::Texture(slot) | Value::Stored(slot) => Ok(slot),
            other => Err(format!("{other:?} is no picture")),
        }
    }

    pub(super) fn store_texel(&mut self, image: E, place: E, layer: Option<E>, value: E) -> Made<()> {
        let mut arguments = Arguments::default();
        put(&mut arguments, PLACE, &self.numbers(place)?);
        if let Some(layer) = layer {
            put(&mut arguments, LAYER, &self.numbers(layer)?);
        }
        put(&mut arguments, VALUE, &self.numbers(value)?);
        let slot = self.picture_slot(image)?;
        let mask = Some(self.live());
        self.ask(Call { look: Look::Store, slot, arguments, to: [None; 4], mask });
        Ok(())
    }
}
