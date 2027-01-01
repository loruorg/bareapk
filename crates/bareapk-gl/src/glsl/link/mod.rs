//! Puts the shaders of a program together.

mod resources;
mod uniforms;
mod varyings;

use std::collections::HashMap;
use std::sync::Arc;

pub use resources::{Attribute, Block, Counter, IMAGE_HEAD, Output};
pub use uniforms::{Uniform, same_type};
pub use varyings::{Captured, Slot, Source, for_one_corner, key, own};

use super::Stage;
use super::tree::{Shader, Storage, VariableId};
use super::types::{Image, Sampler};
use crate::limits;

/// Where a variable of a shader gets its value from, or puts it.
#[derive(Clone, PartialEq, Debug)]
pub enum Place {
    /// Bytes in the block of uniforms that belongs to the program. Samplers, images and counters inside of the variable are
    /// numbered from `first`, in the order in which they stand in the type.
    Uniform { offset: u32, first: u32 },
    /// The number of the first block of uniforms, or of the first storage buffer.
    Block(u32),
    /// An attribute or a color.
    Location(u32),
    /// One slot for each column of the type, in the order of its parts.
    Slots(Vec<Slot>),
}

/// A sampler, or one element of an array of them.
#[derive(Clone, Debug)]
pub struct SamplerSlot {
    pub ty: Sampler,
    pub stages: Stages,
    /// The color of the target that it stands for, see [`super::rewrite`].
    pub last: Option<u8>,
}

#[derive(Clone, Debug)]
pub struct ImageSlot {
    pub ty: Image,
    /// The number of its GL format, or 0.
    pub format: u32,
    pub readonly: bool,
    pub writeonly: bool,
    /// The storage buffer that stands for an image in which a shader counts. No shader language of the cards gives the old
    /// value of a texel back.
    pub block: Option<u32>,
    pub stages: Stages,
}

/// A set of stages.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct Stages(pub u8);

impl Stages {
    pub fn of(stage: Stage) -> Self {
        Self(1 << stage as u8)
    }

    pub fn add(&mut self, stage: Stage) {
        self.0 |= 1 << stage as u8;
    }

    pub fn join(&mut self, other: Self) {
        self.0 |= other.0;
    }

    pub fn has(self, stage: Stage) -> bool {
        self.0 >> stage as u8 & 1 != 0
    }
}

/// What the program tells the linker before it links.
#[derive(Clone, Default, Debug)]
pub struct Wishes {
    /// From `glBindAttribLocation`.
    pub attributes: HashMap<String, u32>,
    /// Outputs that go to buffers.
    pub captured: Vec<String>,
    /// Stages that come from another program than the stage before them. Their inputs must be its outputs exactly.
    pub borders: Vec<Stage>,
}

/// A program that is ready to be made into code.
#[derive(Debug, Default)]
pub struct Linked {
    pub shaders: Vec<Arc<Shader>>,
    /// Those of ours are the last ones.
    pub uniforms: Vec<Uniform>,
    /// How many of them are ours.
    hidden: usize,
    /// The uniform and its element for each location.
    pub locations: Vec<Option<(u32, u32)>>,
    /// Bytes of the uniforms that are in no block.
    pub uniform_size: u32,
    pub samplers: Vec<SamplerSlot>,
    pub images: Vec<ImageSlot>,
    pub counters: Vec<Counter>,
    pub blocks: Vec<Block>,
    pub storage: Vec<Block>,
    /// Members of storage buffers.
    pub buffer_variables: Vec<Uniform>,
    pub attributes: Vec<Attribute>,
    pub outputs: Vec<Output>,
    pub captured: Vec<Captured>,
    /// Numbers of four floats that go from the last stage before the fragment shader to it.
    pub varyings: Vec<Slot>,
    places: HashMap<(Stage, VariableId), Place>,
}

impl Linked {
    pub fn shader(&self, stage: Stage) -> Option<&Arc<Shader>> {
        self.shaders.iter().find(|s| s.stage == stage)
    }

    /// The uniforms that the app knows.
    pub fn active(&self) -> &[Uniform] {
        &self.uniforms[..self.uniforms.len() - self.hidden]
    }

    pub fn place(&self, stage: Stage, id: VariableId) -> Option<&Place> {
        self.places.get(&(stage, id))
    }

    /// Blocks, counters and images in which it counts, of a stage.
    pub fn buffers(&self, stage: Stage) -> usize {
        let blocks = self.blocks.iter().chain(&self.storage).filter(|b| b.stages.has(stage)).count();
        blocks + usize::from(self.counters.iter().any(|c| c.stages.has(stage)))
    }

    /// The same as [`forget_code`](Self::forget_code) for a program that somebody will maybe use soon.
    pub fn drop_code(&self) {
        self.shaders.iter().for_each(|s| s.code.drop_code());
    }

    /// Frees what only the making of a program needs. It comes back by itself.
    pub fn forget_code(&self) {
        self.shaders.iter().for_each(|s| s.code.forget());
    }

    /// The last stage that makes vertices.
    pub fn last_vertex_stage(&self) -> Option<Stage> {
        self.shaders.iter().map(|s| s.stage).filter(|s| *s < Stage::Fragment).max()
    }
}

/// Links stages that need others from another program before they can run.
pub fn link_part(mut shaders: Vec<Arc<Shader>>, wishes: &Wishes) -> Result<Linked, String> {
    shaders.sort_by_key(|s| s.stage);
    let mut linked = Linked { shaders, ..Linked::default() };
    uniforms::link(&mut linked)?;
    resources::link_blocks(&mut linked)?;
    resources::link_attributes(&mut linked, wishes)?;
    resources::link_outputs(&mut linked)?;
    varyings::link_part(&mut linked, wishes)?;
    Ok(linked)
}

/// Links shaders of different stages. The error is the text for the log of the program.
pub fn link(mut shaders: Vec<Arc<Shader>>, wishes: &Wishes) -> Result<Linked, String> {
    shaders.sort_by_key(|s| s.stage);
    check_stages(&shaders)?;
    let mut linked = Linked { shaders, ..Linked::default() };
    uniforms::link(&mut linked)?;
    resources::link_blocks(&mut linked)?;
    resources::link_attributes(&mut linked, wishes)?;
    resources::link_outputs(&mut linked)?;
    varyings::link(&mut linked, wishes)?;
    Ok(linked)
}

fn check_stages(shaders: &[Arc<Shader>]) -> Result<(), String> {
    let has = |stage| shaders.iter().any(|s| s.stage == stage);
    if shaders.is_empty() {
        return Err("the program has no shaders".into());
    }
    if has(Stage::Compute) {
        let [alone] = shaders else { return Err("a compute shader must be alone".into()) };
        if alone.local_size.contains(&0) {
            return Err("the compute shader has no layout with local_size_x".into());
        }
        let shared = alone.variables.iter().filter(|v| v.storage == Storage::Shared);
        let bytes = shared.fold(0usize, |n, v| n.saturating_add(v.ty.components().saturating_mul(4)));
        if bytes > limits::COMPUTE_SHARED_BYTES {
            return Err("the compute shader shares too much memory".into());
        }
        return Ok(());
    }
    if !has(Stage::Vertex) || !has(Stage::Fragment) {
        return Err("the program needs a vertex shader and a fragment shader".into());
    }
    if has(Stage::TessControl) != has(Stage::TessEvaluation) {
        return Err("tessellation needs a control shader and an evaluation shader".into());
    }
    // Versions 1.00 and 3.00 have different rules for the way between the stages.
    let old = |s: &Arc<Shader>| s.version == 100;
    if shaders.iter().any(old) && !shaders.iter().all(old) {
        return Err("the shaders have versions that do not fit together".into());
    }
    if let Some(s) = shaders.iter().find(|s| s.stage == Stage::TessEvaluation)
        && s.tessellation.primitive.is_none()
    {
        return Err("the evaluation shader has no layout with a primitive".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
