//! Shaders and pipelines of a program. Each combination of settings makes one of them, when a draw first needs it.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;

use super::bind::{Layouts, SlotKind};
use super::texture::next_number;
use super::{Gpu, formats};
use crate::device::{BlendEquation, BlendFactor, Program, StencilSide};
use crate::glsl::Stage;
use crate::glsl::link::Linked;
use crate::glsl::lower::{Options, has_middle, lower};
use crate::glsl::tree::Interpolation;
use crate::soft::Captures;

/// How one attribute lies in a buffer.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Input {
    pub location: u32,
    pub format: wgpu::VertexFormat,
    pub offset: u32,
}

/// One buffer with attributes.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct InputBuffer {
    pub stride: u32,
    pub per_instance: bool,
    pub inputs: Vec<Input>,
}

/// A color of the target.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Color {
    pub format: wgpu::TextureFormat,
    pub mask: u8,
    pub blend: Option<crate::device::Blend>,
    /// Alpha is always 1.
    pub no_alpha: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct DepthStencil {
    pub format: wgpu::TextureFormat,
    pub compare: crate::device::Compare,
    pub write: bool,
    pub stencil: Option<[StencilSide; 2]>,
    pub offset: Option<[u32; 2]>,
}

/// Everything that a pipeline depends on.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Key {
    pub vertex: Options,
    pub fragment: Options,
    pub slots: Vec<SlotKind>,
    pub inputs: Vec<InputBuffer>,
    pub topology: wgpu::PrimitiveTopology,
    pub strip: Option<wgpu::IndexFormat>,
    pub clockwise: bool,
    pub cull: Option<wgpu::Face>,
    pub colors: Vec<Option<Color>>,
    pub depth: Option<DepthStencil>,
    pub samples: u32,
    pub sample_mask: u32,
    pub alpha_to_coverage: bool,
}

/// A pipeline with its number. None for one that the card has refused.
type Made<T> = Option<(u64, T)>;

type ComputeKey = (Options, Vec<SlotKind>);

pub struct CardProgram {
    gpu: Arc<Gpu>,
    linked: Arc<Linked>,
    modules: Mutex<HashMap<(Stage, Options), wgpu::ShaderModule>>,
    layouts: Mutex<HashMap<Vec<SlotKind>, Arc<Layouts>>>,
    pipelines: Mutex<HashMap<Key, Made<wgpu::RenderPipeline>>>,
    compute: Mutex<HashMap<ComputeKey, Made<wgpu::ComputePipeline>>>,
    captures: OnceLock<Result<Captures, String>>,
    /// Some numbers go to the fragment shader from one corner of a triangle, and it matters from which.
    pub has_flat: bool,
}

impl Program for CardProgram {
    fn linked(&self) -> &Arc<Linked> {
        &self.linked
    }
}

/// The program of this back end behind the interface.
pub fn own(program: &Arc<dyn Program>) -> Option<&CardProgram> {
    let any: &dyn std::any::Any = &**program;
    any.downcast_ref()
}

impl CardProgram {
    pub fn new(gpu: &Arc<Gpu>, linked: Arc<Linked>) -> Result<Self, String> {
        let has_flat = linked.varyings.iter().any(|v| v.interpolation == Interpolation::Flat);
        let own = Self {
            gpu: gpu.clone(),
            linked,
            modules: Mutex::default(),
            layouts: Mutex::default(),
            pipelines: Mutex::default(),
            compute: Mutex::default(),
            captures: OnceLock::new(),
            has_flat,
        };
        // Errors of the shaders belong to the link, not to the first draw.
        let options = Options { gpu: true, ..Options::default() };
        for shader in &own.linked.shaders {
            // The processor runs the shaders of programs that have more of them than the card knows.
            if shader.stage < Stage::Fragment && has_middle(&own.linked) {
                continue;
            }
            own.module(shader.stage, &options)?;
        }
        if has_middle(&own.linked) {
            own.captures()?;
        }
        Ok(own)
    }

    /// The vertex shader for the processor.
    pub fn captures(&self) -> Result<&Captures, String> {
        self.captures.get_or_init(|| Captures::new(&self.linked)).as_ref().map_err(String::clone)
    }

    fn module(&self, stage: Stage, options: &Options) -> Result<wgpu::ShaderModule, String> {
        if let Some(known) = self.modules.lock().get(&(stage, options.clone())) {
            return Ok(known.clone());
        }
        let module = lower(&self.linked, stage, options)?;
        let device = &self.gpu.card.device;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let made = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Naga(Cow::Owned(module)),
        });
        if let Some(e) = super::start::wait_for(scope.pop()) {
            return Err(format!("the card refuses a shader: {e}"));
        }
        self.modules.lock().insert((stage, options.clone()), made.clone());
        Ok(made)
    }

    pub fn layouts(&self, slots: &[SlotKind]) -> Arc<Layouts> {
        let mut all = self.layouts.lock();
        if let Some(known) = all.get(slots) {
            return known.clone();
        }
        let made = Arc::new(Layouts::new(&self.gpu, &self.linked, slots));
        all.insert(slots.to_vec(), made.clone());
        made
    }

    pub fn pipeline(&self, key: &Key) -> Result<(u64, wgpu::RenderPipeline), String> {
        if let Some(known) = self.pipelines.lock().get(key) {
            return known.clone().ok_or_else(|| "the card has refused this combination before".into());
        }
        let made = self.make_pipeline(key);
        let kept = made.as_ref().ok().cloned();
        self.pipelines.lock().insert(key.clone(), kept);
        made
    }

    fn make_pipeline(&self, key: &Key) -> Result<(u64, wgpu::RenderPipeline), String> {
        let layouts = self.layouts(&key.slots);
        let vertex = self.module(Stage::Vertex, &key.vertex)?;
        let fragment = self.module(Stage::Fragment, &key.fragment)?;
        let attributes: Vec<Vec<wgpu::VertexAttribute>> = key
            .inputs
            .iter()
            .map(|b| {
                let one = |i: &Input| wgpu::VertexAttribute {
                    format: i.format,
                    offset: i.offset.into(),
                    shader_location: i.location,
                };
                b.inputs.iter().map(one).collect()
            })
            .collect();
        let buffers: Vec<_> = key
            .inputs
            .iter()
            .zip(&attributes)
            .map(|(b, attributes)| {
                let step_mode = if b.per_instance {
                    wgpu::VertexStepMode::Instance
                } else {
                    wgpu::VertexStepMode::Vertex
                };
                Some(wgpu::VertexBufferLayout { array_stride: b.stride.into(), step_mode, attributes })
            })
            .collect();
        let targets: Vec<_> = key.colors.iter().map(|c| c.as_ref().map(color_state)).collect();
        let compilation_options =
            wgpu::PipelineCompilationOptions { constants: &[], zero_initialize_workgroup_memory: false };
        let descriptor = wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&layouts.pipeline),
            vertex: wgpu::VertexState {
                module: &vertex,
                entry_point: Some("main"),
                compilation_options: compilation_options.clone(),
                buffers: &buffers,
            },
            primitive: wgpu::PrimitiveState {
                topology: key.topology,
                strip_index_format: key.strip,
                // The picture stands on its head, which turns the way around a triangle.
                front_face: if key.clockwise { wgpu::FrontFace::Ccw } else { wgpu::FrontFace::Cw },
                cull_mode: key.cull,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: key.depth.as_ref().map(depth_state),
            multisample: wgpu::MultisampleState {
                count: key.samples,
                mask: key.sample_mask.into(),
                alpha_to_coverage_enabled: key.alpha_to_coverage,
            },
            fragment: Some(wgpu::FragmentState {
                module: &fragment,
                entry_point: Some("main"),
                compilation_options,
                targets: &targets,
            }),
            multiview_mask: None,
            cache: None,
        };
        let device = &self.gpu.card.device;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let made = device.create_render_pipeline(&descriptor);
        match super::start::wait_for(scope.pop()) {
            Some(e) => Err(format!("the card refuses a pipeline: {e}")),
            None => Ok((next_number(), made)),
        }
    }

    pub fn compute(
        &self,
        options: &Options,
        slots: &[SlotKind],
    ) -> Result<(u64, wgpu::ComputePipeline), String> {
        let key = (options.clone(), slots.to_vec());
        if let Some(known) = self.compute.lock().get(&key) {
            return known.clone().ok_or_else(|| "the card has refused this shader before".into());
        }
        let layouts = self.layouts(slots);
        let module = self.module(Stage::Compute, options)?;
        let device = &self.gpu.card.device;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let descriptor = wgpu::ComputePipelineDescriptor {
            label: None,
            layout: Some(&layouts.pipeline),
            module: &module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[],
                zero_initialize_workgroup_memory: false,
            },
            cache: None,
        };
        let made = device.create_compute_pipeline(&descriptor);
        let made = match super::start::wait_for(scope.pop()) {
            Some(e) => Err(format!("the card refuses a compute shader: {e}")),
            None => Ok((next_number(), made)),
        };
        self.compute.lock().insert(key, made.as_ref().ok().cloned());
        made
    }
}

fn color_state(c: &Color) -> wgpu::ColorTargetState {
    let part = |i: usize| {
        let b = c.blend.as_ref()?;
        // The smaller or larger color wins without factors.
        let extreme = matches!(b.equation[i], BlendEquation::Min | BlendEquation::Max);
        let factor = |f: BlendFactor| {
            if extreme { wgpu::BlendFactor::One } else { formats::blend_factor(f, c.no_alpha) }
        };
        Some(wgpu::BlendComponent {
            src_factor: factor(b.source[i]),
            dst_factor: factor(b.target[i]),
            operation: formats::blend_equation(b.equation[i]),
        })
    };
    let blend = part(0).zip(part(1)).map(|(color, alpha)| wgpu::BlendState { color, alpha });
    let mask = if c.no_alpha { c.mask & 7 } else { c.mask };
    wgpu::ColorTargetState {
        format: c.format,
        blend,
        write_mask: wgpu::ColorWrites::from_bits_truncate(mask.into()),
    }
}

fn depth_state(d: &DepthStencil) -> wgpu::DepthStencilState {
    let face = |s: &StencilSide| wgpu::StencilFaceState {
        compare: formats::compare(s.compare),
        fail_op: formats::stencil(s.fail),
        depth_fail_op: formats::stencil(s.depth_fail),
        pass_op: formats::stencil(s.pass),
    };
    let has_depth = d.format.has_depth_aspect();
    let stencil = match &d.stencil {
        Some([front, back]) => wgpu::StencilState {
            front: face(front),
            back: face(back),
            read_mask: front.read_mask.into(),
            write_mask: front.write_mask.into(),
        },
        None => wgpu::StencilState::default(),
    };
    let bias = d.offset.map_or_else(wgpu::DepthBiasState::default, |[factor, units]| wgpu::DepthBiasState {
        constant: f32::from_bits(units) as i32,
        slope_scale: f32::from_bits(factor),
        clamp: 0.0,
    });
    wgpu::DepthStencilState {
        format: d.format,
        depth_write_enabled: Some(d.write && has_depth),
        depth_compare: Some(if has_depth {
            formats::compare(d.compare)
        } else {
            wgpu::CompareFunction::Always
        }),
        stencil,
        bias,
    }
}
