//! Program pipelines: stages from several programs.

use std::sync::Arc;

use parking_lot::Mutex;

use super::buffer::Bound;
use super::program::{Executable, next_number};
use super::{Context, ShaderOrProgram, fail};
use crate::api::{Gl, Stop};
use crate::gl;
use crate::glsl::link::Wishes;
use crate::glsl::{Shader, Stage};

/// The code of each stage.
type Parts = Vec<(Stage, Arc<Executable>)>;

#[derive(Default)]
pub struct Pipeline {
    /// By stage.
    pub stages: [Bound<ShaderOrProgram>; 6],
    /// The program that `glUniform...` changes.
    pub active: Bound<ShaderOrProgram>,
    pub log: String,
    pub valid: bool,
    /// The code for the programs of the last draw.
    made: Option<(Parts, Arc<Executable>)>,
}

const STAGES: [(u32, Stage); 6] = [
    (gl::VERTEX_SHADER_BIT, Stage::Vertex),
    (gl::FRAGMENT_SHADER_BIT, Stage::Fragment),
    (gl::GEOMETRY_SHADER_BIT, Stage::Geometry),
    (gl::TESS_CONTROL_SHADER_BIT, Stage::TessControl),
    (gl::TESS_EVALUATION_SHADER_BIT, Stage::TessEvaluation),
    (gl::COMPUTE_SHADER_BIT, Stage::Compute),
];

fn code(bound: &Bound<ShaderOrProgram>) -> Option<Arc<Executable>> {
    bound.object.as_ref()?.program()?.0.lock().active.clone()
}

/// Two programs can have uniforms with the same name and other values. A letter before the name keeps them apart. The
/// locations belong to the programs, which the app talks to.
fn renamed(shader: &Shader, stage: Stage) -> Shader {
    let mut own = shader.clone();
    for v in &mut own.variables {
        use crate::glsl::tree::Storage;
        if v.known.is_none() && matches!(v.storage, Storage::Uniform | Storage::Buffer) {
            if let Some(block) = &mut v.block {
                *block = prefix(stage, block).into();
            } else {
                v.name = prefix(stage, &v.name).into();
                v.layout.location = None;
            }
        }
    }
    own
}

fn prefix(stage: Stage, name: &str) -> String {
    format!("{}:{name}", stage as u8)
}

impl Context {
    fn pipeline_object(&mut self, name: u32) -> Gl<Arc<Mutex<Pipeline>>> {
        if name == 0 || !self.programs.pipelines.is_taken(name) {
            return fail(gl::INVALID_OPERATION);
        }
        Ok(self.programs.pipelines.get_or_make(name, Mutex::default))
    }

    pub(crate) fn bind_pipeline(&mut self, name: u32) -> Gl<()> {
        let object = if name == 0 { None } else { Some(self.pipeline_object(name)?) };
        self.programs.pipeline = Bound { name, object };
        Ok(())
    }

    pub(crate) fn delete_pipelines(&mut self, names: &[u32]) {
        for name in names {
            self.programs.pipelines.remove(*name);
            self.programs.pipeline.drop_name(*name);
        }
    }

    pub(crate) fn use_stages(&mut self, pipeline: u32, stages: u32, program: u32) -> Gl<()> {
        let object = self.pipeline_object(pipeline)?;
        let all: u32 = STAGES.iter().map(|s| s.0).sum();
        if stages != gl::ALL_SHADER_BITS && stages & !all != 0 {
            return fail(gl::INVALID_VALUE);
        }
        let mut bound = Bound::default();
        if program != 0 {
            let separable = self.with_program(program, |p| Ok(p.separable && p.linked))?;
            if !separable {
                return fail(gl::INVALID_OPERATION);
            }
            bound = Bound { name: program, object: Some(self.program(program)?) };
        }
        let has = code(&bound);
        let mut own = object.lock();
        for (bit, stage) in STAGES {
            if stages & bit != 0 {
                let there = has.as_ref().is_some_and(|e| e.linked.shader(stage).is_some());
                own.stages[stage as usize] = if there { bound.clone() } else { Bound::default() };
            }
        }
        own.made = None;
        Ok(())
    }

    pub(crate) fn activate_program(&mut self, pipeline: u32, program: u32) -> Gl<()> {
        let object = self.pipeline_object(pipeline)?;
        let mut bound = Bound::default();
        if program != 0 {
            if !self.with_program(program, |p| Ok(p.linked))? {
                return fail(gl::INVALID_OPERATION);
            }
            bound = Bound { name: program, object: Some(self.program(program)?) };
        }
        object.lock().active = bound;
        Ok(())
    }

    /// `glCreateShaderProgramv`
    pub(crate) fn create_shader_program(&mut self, kind: u32, text: String) -> Gl<u32> {
        let shader = self.create_shader(kind)?;
        self.shader_text(shader, text)?;
        self.compile_shader(shader)?;
        let program = self.create_program();
        let compiled = self.shader_parameter(shader, gl::COMPILE_STATUS)? != 0;
        let log = self.shader_words(shader, true)?;
        self.with_program(program, |p| {
            (p.separable, p.log) = (true, log);
            Ok(())
        })?;
        if compiled {
            self.attach_shader(program, shader)?;
            self.link_program(program)?;
            self.detach_shader(program, shader)?;
        }
        self.delete_shader(shader)?;
        Ok(program)
    }

    pub(crate) fn pipeline_parameter(&mut self, name: u32, what: u32) -> Gl<i32> {
        let object = self.pipeline_object(name)?;
        let own = object.lock();
        let stage = |s: Stage| own.stages[s as usize].name as i32;
        Ok(match what {
            gl::ACTIVE_PROGRAM => own.active.name as i32,
            gl::VERTEX_SHADER => stage(Stage::Vertex),
            gl::FRAGMENT_SHADER => stage(Stage::Fragment),
            gl::COMPUTE_SHADER => stage(Stage::Compute),
            gl::GEOMETRY_SHADER => stage(Stage::Geometry),
            gl::TESS_CONTROL_SHADER => stage(Stage::TessControl),
            gl::TESS_EVALUATION_SHADER => stage(Stage::TessEvaluation),
            gl::VALIDATE_STATUS => own.valid.into(),
            gl::INFO_LOG_LENGTH => {
                if own.log.is_empty() {
                    0
                } else {
                    own.log.len() as i32 + 1
                }
            }
            _ => return fail(gl::INVALID_ENUM),
        })
    }

    pub(crate) fn pipeline_log(&mut self, name: u32) -> Gl<String> {
        Ok(self.pipeline_object(name)?.lock().log.clone())
    }

    pub(crate) fn validate_pipeline(&mut self, name: u32) -> Gl<()> {
        let object = self.pipeline_object(name)?;
        let made = self.pipeline_executable(&object);
        let mut own = object.lock();
        own.valid = made.is_ok();
        if own.valid {
            own.log.clear();
        }
        Ok(())
    }

    /// Puts the stages together, and brings the uniforms of all programs into the common code.
    pub(super) fn pipeline_executable(&self, object: &Arc<Mutex<Pipeline>>) -> Gl<Arc<Executable>> {
        let mut own = object.lock();
        let parts: Parts = Stage::ALL
            .into_iter()
            .filter(|s| *s != Stage::Compute)
            .filter_map(|s| code(&own.stages[s as usize]).map(|c| (s, c)))
            .collect();
        let parts = if parts.is_empty() {
            code(&own.stages[Stage::Compute as usize]).map(|c| vec![(Stage::Compute, c)]).unwrap_or_default()
        } else {
            parts
        };
        if parts.is_empty() {
            return fail(gl::INVALID_OPERATION);
        }
        // One program for all stages needs no other code.
        if parts.iter().all(|p| Arc::ptr_eq(&p.1, &parts[0].1)) && parts[0].1.program.is_some() {
            return Ok(parts[0].1.clone());
        }
        let same = |known: &[(Stage, Arc<Executable>)]| {
            known.len() == parts.len()
                && known.iter().zip(&parts).all(|(a, b)| a.0 == b.0 && Arc::ptr_eq(&a.1, &b.1))
        };
        let made = match &own.made {
            Some((known, made)) if same(known) => made.clone(),
            _ => {
                let shaders = parts
                    .iter()
                    .filter_map(|(stage, e)| e.linked.shader(*stage).map(|s| Arc::new(renamed(s, *stage))));
                let other = |two: &&[(Stage, Arc<Executable>)]| !Arc::ptr_eq(&two[0].1, &two[1].1);
                let borders = parts.windows(2).filter(other).map(|two| two[1].0).collect();
                let mut wishes = Wishes { borders, ..Wishes::default() };
                let mut together = false;
                for (stage, e) in &parts {
                    if *stage == Stage::Vertex {
                        let places = e.linked.attributes.iter();
                        wishes.attributes =
                            places.filter_map(|a| a.location.map(|l| (a.name.clone(), l))).collect();
                    }
                    if !e.linked.captured.is_empty() {
                        wishes.captured = e.linked.captured.iter().map(|c| c.name.clone()).collect();
                        together = e.together;
                    }
                }
                match self.make_executable(shaders.collect(), &wishes, together, false) {
                    Ok(made) => {
                        let made = Arc::new(made);
                        own.made = Some((parts.clone(), made.clone()));
                        made
                    }
                    Err(text) => {
                        own.log = format!("ERROR: {text}\n");
                        return Err(Stop::Error(gl::INVALID_OPERATION));
                    }
                }
            }
        };
        for (stage, part) in &parts {
            bring_values(*stage, part, &made);
        }
        Ok(made)
    }
}

/// Copies the values of the uniforms of one program.
fn bring_values(stage: Stage, from: &Executable, to: &Executable) {
    let (a, mut own_values) = (from.values.lock(), to.values.lock());
    let b = &mut *own_values;
    let mut changed = false;
    for u in &from.linked.uniforms {
        let name = prefix(stage, &u.name);
        let Some(own) = to.linked.uniforms.iter().find(|o| o.name == name) else { continue };
        if u.block.is_some() {
            continue;
        }
        let slots =
            |list: &[u32]| list.get(u.slot as usize..(u.slot + u.count) as usize).map(<[u32]>::to_vec);
        match u.ty {
            crate::glsl::types::Type::Sampler(_) => {
                if let Some(list) = slots(&a.units) {
                    b.units[own.slot as usize..][..list.len()].copy_from_slice(&list);
                }
            }
            crate::glsl::types::Type::Image(_) => {
                if let Some(list) = slots(&a.images) {
                    b.images[own.slot as usize..][..list.len()].copy_from_slice(&list);
                }
            }
            _ => {
                let len = if u.is_array {
                    u.array_stride * u.count
                } else {
                    crate::glsl::layout::Rules::Std140.extent(&u.ty, false).size
                } as usize;
                let from = &a.bytes[u.offset as usize..][..len];
                let to = &mut b.bytes[own.offset as usize..][..len];
                if from != to {
                    to.copy_from_slice(from);
                    changed = true;
                }
            }
        }
    }
    for (list, own_list, bindings, own_bindings) in [
        (&from.linked.blocks, &to.linked.blocks, &a.blocks, &mut b.blocks),
        (&from.linked.storage, &to.linked.storage, &a.storage, &mut b.storage),
    ] {
        for (block, binding) in list.iter().zip(bindings) {
            let name = prefix(stage, &block.name);
            if let Some(i) = own_list.iter().position(|o| o.name == name) {
                own_bindings[i] = *binding;
            }
        }
    }
    if changed {
        b.number = next_number();
    }
}
