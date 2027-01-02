//! Groups of bindings: which buffers and pictures the shaders of a program get.

use std::collections::HashMap;
use std::num::NonZeroU64;

use super::Gpu;
use super::texture::{View, next_number};
use crate::glsl::Stage;
use crate::glsl::link::{Linked, Stages};
use crate::glsl::lower::{
    COUNTERS, DEFAULT_BLOCK, DRIVER_BLOCK, FIRST_BLOCK, FIRST_IMAGE, format_of, is_large,
};
use crate::glsl::types::Dim;
use crate::pixels::format::Format;

/// What the numbers of a picture are for a shader.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Sample {
    Smooth,
    /// Floats that the card cannot mix.
    Rough,
    Depth,
    Int,
    Uint,
}

/// All that the layout of a program must know about a sampler.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SlotKind {
    pub dimension: wgpu::TextureViewDimension,
    pub sample: Sample,
    pub multi: bool,
    pub sampler: wgpu::SamplerBindingType,
}

/// What a layout depends on besides the program.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Kinds {
    pub slots: Vec<SlotKind>,
    /// As in [`Options`](crate::glsl::lower::Options).
    pub images: Vec<(u32, naga::StorageFormat)>,
}

/// The layouts for a program and the kinds of its samplers and images.
pub struct Layouts {
    pub groups: [Option<wgpu::BindGroupLayout>; 3],
    pub pipeline: wgpu::PipelineLayout,
}

fn visible(stages: Stages) -> wgpu::ShaderStages {
    let mut out = wgpu::ShaderStages::empty();
    for (stage, bit) in [
        (Stage::Vertex, wgpu::ShaderStages::VERTEX),
        (Stage::Fragment, wgpu::ShaderStages::FRAGMENT),
        (Stage::Compute, wgpu::ShaderStages::COMPUTE),
    ] {
        if stages.has(stage) {
            out |= bit;
        }
    }
    out
}

fn uniform(
    binding: u32,
    visibility: wgpu::ShaderStages,
    dynamic: bool,
    size: u64,
) -> wgpu::BindGroupLayoutEntry {
    let ty = wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Uniform,
        has_dynamic_offset: dynamic,
        min_binding_size: NonZeroU64::new(size),
    };
    wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None }
}

fn storage(binding: u32, visibility: wgpu::ShaderStages, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    let ty = wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Storage { read_only },
        has_dynamic_offset: false,
        min_binding_size: None,
    };
    wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None }
}

impl Layouts {
    pub fn new(gpu: &Gpu, linked: &Linked, kinds: &Kinds) -> Self {
        let compute = linked.shader(Stage::Compute).is_some();
        let all = if compute { wgpu::ShaderStages::COMPUTE } else { wgpu::ShaderStages::VERTEX_FRAGMENT };
        let mut uniforms = vec![uniform(DEFAULT_BLOCK, all, true, 0), uniform(DRIVER_BLOCK, all, true, 0)];
        if is_large(linked.uniform_size)
            && let wgpu::BindingType::Buffer { ty, .. } = &mut uniforms[0].ty
        {
            *ty = wgpu::BufferBindingType::Storage { read_only: true };
        }
        for (i, b) in linked.blocks.iter().enumerate() {
            uniforms.push(uniform(FIRST_BLOCK + i as u32, visible(b.stages), false, 0));
        }
        let mut textures = Vec::new();
        for (i, (kind, slot)) in kinds.slots.iter().zip(&linked.samplers).enumerate() {
            let visibility = visible(slot.stages);
            let sample_type = match kind.sample {
                Sample::Smooth => wgpu::TextureSampleType::Float { filterable: true },
                Sample::Rough => wgpu::TextureSampleType::Float { filterable: false },
                Sample::Depth => wgpu::TextureSampleType::Depth,
                Sample::Int => wgpu::TextureSampleType::Sint,
                Sample::Uint => wgpu::TextureSampleType::Uint,
            };
            let picture = wgpu::BindingType::Texture {
                sample_type,
                view_dimension: kind.dimension,
                multisampled: kind.multi,
            };
            let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None };
            textures.push(entry(i as u32 * 2, picture));
            textures.push(entry(i as u32 * 2 + 1, wgpu::BindingType::Sampler(kind.sampler)));
        }
        let mut stores = Vec::new();
        for (i, b) in linked.storage.iter().enumerate() {
            stores.push(storage(i as u32, visible(b.stages), b.readonly));
        }
        if let Some(first) = linked.counters.first() {
            let mut stages = first.stages;
            linked.counters.iter().for_each(|c| stages.0 |= c.stages.0);
            stores.push(storage(COUNTERS + first.binding, visible(stages), false));
        }
        for (i, image) in linked.images.iter().enumerate().filter(|(_, image)| image.block.is_none()) {
            let other = kinds.images.iter().find(|(n, _)| *n == i as u32).map(|(_, format)| *format);
            let Some(format) = other.or_else(|| format_of(image)).and_then(card_format) else { continue };
            let ty = wgpu::BindingType::StorageTexture {
                access: match (image.readonly, image.writeonly) {
                    // Such an image has a size only.
                    (true, _) => wgpu::StorageTextureAccess::ReadOnly,
                    (false, true) => wgpu::StorageTextureAccess::WriteOnly,
                    _ => wgpu::StorageTextureAccess::ReadWrite,
                },
                format,
                view_dimension: match image.ty.dim {
                    Dim::D3 => wgpu::TextureViewDimension::D3,
                    Dim::Cube => wgpu::TextureViewDimension::D2Array,
                    Dim::D2 if image.ty.array => wgpu::TextureViewDimension::D2Array,
                    _ => wgpu::TextureViewDimension::D2,
                },
            };
            let visibility = visible(image.stages);
            stores.push(wgpu::BindGroupLayoutEntry {
                binding: FIRST_IMAGE + i as u32,
                visibility,
                ty,
                count: None,
            });
        }
        let make = |entries: &[wgpu::BindGroupLayoutEntry]| {
            let descriptor = wgpu::BindGroupLayoutDescriptor { label: None, entries };
            (!entries.is_empty()).then(|| gpu.card.device.create_bind_group_layout(&descriptor))
        };
        let groups = [make(&uniforms), make(&textures), make(&stores)];
        let list = [groups[0].as_ref(), groups[1].as_ref(), groups[2].as_ref()];
        let pipeline = gpu.card.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &list,
            immediate_size: 0,
        });
        Self { groups, pipeline }
    }
}

/// The format that a shader needs for the images of a texture. None when the card has no images of it.
pub fn image_format(f: Format) -> Option<naga::StorageFormat> {
    use naga::StorageFormat as N;
    Some(match f {
        Format::Rgba32Float => N::Rgba32Float,
        Format::Rgba16Float => N::Rgba16Float,
        Format::R32Float => N::R32Float,
        Format::Rgba8 => N::Rgba8Unorm,
        Format::Rgba8Snorm => N::Rgba8Snorm,
        Format::Rgba32Sint => N::Rgba32Sint,
        Format::Rgba16Sint => N::Rgba16Sint,
        Format::Rgba8Sint => N::Rgba8Sint,
        Format::R32Sint => N::R32Sint,
        Format::Rgba32Uint => N::Rgba32Uint,
        Format::Rgba16Uint => N::Rgba16Uint,
        Format::Rgba8Uint => N::Rgba8Uint,
        Format::R32Uint => N::R32Uint,
        Format::Rg32Float => N::Rg32Float,
        Format::Rg16Float => N::Rg16Float,
        Format::R16Float => N::R16Float,
        Format::R8 => N::R8Unorm,
        _ => return None,
    })
}

/// The format of `wgpu` for one of a shader.
fn card_format(f: naga::StorageFormat) -> Option<wgpu::TextureFormat> {
    use naga::StorageFormat as N;
    use wgpu::TextureFormat as W;
    Some(match f {
        N::Rgba32Float => W::Rgba32Float,
        N::Rgba16Float => W::Rgba16Float,
        N::R32Float => W::R32Float,
        N::Rgba8Unorm => W::Rgba8Unorm,
        N::Rgba8Snorm => W::Rgba8Snorm,
        N::Rgba32Sint => W::Rgba32Sint,
        N::Rgba16Sint => W::Rgba16Sint,
        N::Rgba8Sint => W::Rgba8Sint,
        N::R32Sint => W::R32Sint,
        N::Rgba32Uint => W::Rgba32Uint,
        N::Rgba16Uint => W::Rgba16Uint,
        N::Rgba8Uint => W::Rgba8Uint,
        N::R32Uint => W::R32Uint,
        N::Rg32Float => W::Rg32Float,
        N::Rg16Float => W::Rg16Float,
        N::R16Float => W::R16Float,
        N::R8Unorm => W::R8Unorm,
        _ => return None,
    })
}

/// Groups that were made, by the numbers of what they have.
#[derive(Default)]
pub struct Groups {
    all: HashMap<Vec<u64>, Made>,
}

struct Made {
    number: u64,
    group: wgpu::BindGroup,
    /// The last batch that used it.
    used: u64,
}

/// Groups that stay when nobody used them for a while.
const KEPT: usize = 128;

impl Groups {
    /// The group for these numbers. `make` runs only for a new one.
    pub fn get(
        &mut self,
        key: Vec<u64>,
        batch: u64,
        make: impl FnOnce() -> wgpu::BindGroup,
    ) -> (u64, wgpu::BindGroup) {
        let own =
            self.all.entry(key).or_insert_with(|| Made { number: next_number(), group: make(), used: 0 });
        own.used = batch;
        (own.number, own.group.clone())
    }

    /// Drops what no batch has used lately, because a group keeps its pictures in memory.
    pub fn sweep(&mut self, batch: u64) {
        let limit = if self.all.len() > KEPT { 2 } else { 30 };
        self.all.retain(|_, m| m.used + limit >= batch);
    }
}

/// A picture and a sampler for one slot.
pub struct BoundSlot {
    pub kind: SlotKind,
    pub view: View,
    pub sampler: (u64, wgpu::Sampler),
}
