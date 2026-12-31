//! Program objects.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;

use super::buffer::Bound;
use super::pipeline::Pipeline;
use super::{Context, ShaderOrProgram, fail};
use crate::api::{Gl, Stop};
use crate::device::Program;
use crate::gl;
use crate::glsl::link::{Linked, Wishes, link};
use crate::glsl::{Shader, Stage};
use crate::limits;

#[derive(Default)]
pub struct ProgramObject(pub Mutex<Inner>);

#[derive(Default)]
pub struct Inner {
    /// Shaders with their numbers.
    pub shaders: Vec<(u32, Arc<ShaderOrProgram>)>,
    pub wishes: Wishes,
    /// All outputs go to one buffer.
    pub together: bool,
    pub active: Option<Arc<Executable>>,
    pub linked: bool,
    pub valid: bool,
    pub log: String,
    pub deleted: bool,
    /// Contexts and pipelines that use it now.
    pub users: u32,
    pub separable: bool,
    pub retrievable: bool,
}

/// A linked program with the values of its uniforms.
pub struct Executable {
    /// None for a part of a program that only a pipeline can complete.
    pub program: Option<Arc<dyn Program>>,
    pub linked: Arc<Linked>,
    pub values: Mutex<Values>,
    pub together: bool,
}

pub struct Values {
    /// Bytes of the uniforms that are in no block.
    pub bytes: Vec<u8>,
    /// Changes with the bytes. No two programs have the same number.
    pub number: u64,
    /// The unit of each sampler and image.
    pub units: Vec<u32>,
    pub images: Vec<u32>,
    /// The bindings of blocks and storage buffers.
    pub blocks: Vec<u32>,
    pub storage: Vec<u32>,
}

static NUMBERS: AtomicU64 = AtomicU64::new(1);

pub fn next_number() -> u64 {
    NUMBERS.fetch_add(1, Ordering::Relaxed)
}

impl Values {
    pub fn new(linked: &Linked) -> Self {
        let mut own = Self {
            bytes: vec![0; linked.uniform_size as usize],
            number: next_number(),
            units: vec![0; linked.samplers.len()],
            images: vec![0; linked.images.len()],
            blocks: linked.blocks.iter().map(|b| b.binding).collect(),
            storage: linked.storage.iter().map(|b| b.binding).collect(),
        };
        // The text of a shader can choose the unit.
        for shader in &linked.shaders {
            for (id, v) in shader.variables.iter().enumerate() {
                let (Some(first), true) = (v.layout.binding, v.ty.is_opaque()) else { continue };
                let place = linked.place(shader.stage, id as u32);
                let Some(crate::glsl::link::Place::Uniform { first: slot, .. }) = place else { continue };
                let (inner, count) = v.ty.innermost();
                let list = match inner {
                    crate::glsl::types::Type::Sampler(_) => &mut own.units,
                    crate::glsl::types::Type::Image(_) => &mut own.images,
                    _ => continue,
                };
                for i in 0..count {
                    if let Some(unit) = list.get_mut((slot + i) as usize) {
                        *unit = first + i;
                    }
                }
            }
        }
        own
    }
}

#[derive(Default)]
pub struct Programs {
    pub current: Bound<ShaderOrProgram>,
    pub active: Option<Arc<Executable>>,
    pub pipelines: super::Names<Mutex<Pipeline>>,
    pub pipeline: Bound<Mutex<Pipeline>>,
}

impl ShaderOrProgram {
    pub fn program(&self) -> Option<&ProgramObject> {
        if let Self::Program(p) = self { Some(p) } else { None }
    }
}

impl Context {
    /// The object with a number, which must be a program.
    pub(crate) fn program(&self, name: u32) -> Gl<Arc<ShaderOrProgram>> {
        match self.shared.programs.lock().get(name) {
            Some(object) if object.program().is_some() => Ok(object),
            Some(_) => fail(gl::INVALID_OPERATION),
            None => fail(gl::INVALID_VALUE),
        }
    }

    /// Works with the inside of a program.
    pub(crate) fn with_program<R>(&self, name: u32, f: impl FnOnce(&mut Inner) -> Gl<R>) -> Gl<R> {
        let object = self.program(name)?;
        let program = object.program().ok_or(Stop::Error(gl::INVALID_OPERATION))?;
        f(&mut program.0.lock())
    }

    /// The code of a program that was linked.
    pub(crate) fn executable(&self, name: u32) -> Gl<Arc<Executable>> {
        self.with_program(name, |p| {
            p.active.clone().filter(|_| p.linked).ok_or(Stop::Error(gl::INVALID_OPERATION))
        })
    }

    pub(crate) fn create_program(&mut self) -> u32 {
        let object = ShaderOrProgram::Program(ProgramObject::default());
        self.shared.programs.lock().insert(Arc::new(object))
    }

    pub(crate) fn delete_program(&mut self, name: u32) -> Gl<()> {
        if name == 0 {
            return Ok(());
        }
        let used = self.with_program(name, |p| {
            p.deleted = true;
            Ok(p.users > 0)
        })?;
        if !used {
            self.remove_program(name);
        }
        Ok(())
    }

    fn remove_program(&self, name: u32) {
        let gone = self.shared.programs.lock().remove(name);
        let Some(program) = gone.as_ref().and_then(|g| g.program()) else { return };
        let shaders = std::mem::take(&mut program.0.lock().shaders);
        for (name, shader) in shaders {
            self.leave_shader(name, &shader);
        }
    }

    /// A program does not have the shader any more.
    fn leave_shader(&self, name: u32, object: &Arc<ShaderOrProgram>) {
        let ShaderOrProgram::Shader(shader) = &**object else { return };
        let gone = {
            let mut own = shader.inner.lock();
            own.users = own.users.saturating_sub(1);
            own.deleted && own.users == 0
        };
        if gone {
            self.shared.programs.lock().remove(name);
        }
    }

    /// A context or a pipeline stops using a program.
    pub(crate) fn leave_program(&self, bound: &Bound<ShaderOrProgram>) {
        let Some(program) = bound.object.as_ref().and_then(|o| o.program()) else { return };
        let gone = {
            let mut own = program.0.lock();
            own.users = own.users.saturating_sub(1);
            own.deleted && own.users == 0
        };
        if gone {
            self.remove_program(bound.name);
        }
    }

    pub(crate) fn attach_shader(&mut self, program: u32, shader: u32) -> Gl<()> {
        let object = self.program(program)?;
        let shader_object = self.shader(shader)?;
        let (Some(p), ShaderOrProgram::Shader(s)) = (object.program(), &*shader_object) else {
            return fail(gl::INVALID_OPERATION);
        };
        let mut own = p.0.lock();
        let same = |(_, other): &(u32, Arc<ShaderOrProgram>)| matches!(&**other, ShaderOrProgram::Shader(o) if o.stage == s.stage);
        if own.shaders.iter().any(same) {
            return fail(gl::INVALID_OPERATION);
        }
        s.inner.lock().users += 1;
        own.shaders.push((shader, shader_object.clone()));
        Ok(())
    }

    pub(crate) fn detach_shader(&mut self, program: u32, shader: u32) -> Gl<()> {
        let shader_object = self.shader(shader)?;
        self.with_program(program, |p| {
            let at = p.shaders.iter().position(|(_, s)| Arc::ptr_eq(s, &shader_object));
            p.shaders.remove(at.ok_or(Stop::Error(gl::INVALID_OPERATION))?);
            Ok(())
        })?;
        self.leave_shader(shader, &shader_object);
        Ok(())
    }

    pub(crate) fn bind_attribute(&mut self, program: u32, index: u32, name: String) -> Gl<()> {
        if index as usize >= limits::VERTEX_ATTRIBS {
            return fail(gl::INVALID_VALUE);
        }
        if name.starts_with("gl_") {
            return fail(gl::INVALID_OPERATION);
        }
        self.with_program(program, |p| {
            p.wishes.attributes.insert(name, index);
            Ok(())
        })
    }

    pub(crate) fn capture_outputs(&mut self, program: u32, names: Vec<String>, mode: u32) -> Gl<()> {
        let together = match mode {
            gl::INTERLEAVED_ATTRIBS => true,
            gl::SEPARATE_ATTRIBS => false,
            _ => return fail(gl::INVALID_ENUM),
        };
        if !together && names.len() > limits::FEEDBACK_BUFFERS {
            return fail(gl::INVALID_VALUE);
        }
        self.with_program(program, |p| {
            (p.wishes.captured, p.together) = (names, together);
            Ok(())
        })
    }

    /// Makes code from shaders. The error is the text for the log.
    pub(crate) fn make_executable(
        &self,
        shaders: Vec<Arc<Shader>>,
        wishes: &Wishes,
        together: bool,
        separable: bool,
    ) -> Result<Executable, String> {
        let alone = separable
            && !shaders.iter().any(|s| s.stage == Stage::Compute)
            && !(shaders.iter().any(|s| s.stage == Stage::Vertex)
                && shaders.iter().any(|s| s.stage == Stage::Fragment));
        let linked = Arc::new(if alone {
            crate::glsl::link::link_part(shaders, wishes)?
        } else {
            link(shaders, wishes)?
        });
        let most = if together { limits::FEEDBACK_COMPONENTS } else { limits::FEEDBACK_SEPARATE_COMPONENTS };
        let sizes: Vec<_> = linked.captured.iter().map(|c| c.components()).collect();
        let size = if together { sizes.iter().sum() } else { sizes.iter().copied().max().unwrap_or(0) };
        if size > most {
            return Err("too many outputs go to buffers".into());
        }
        let program = if alone { None } else { Some(self.device.program(linked.clone())?) };
        let values = Mutex::new(Values::new(&linked));
        Ok(Executable { program, linked, values, together })
    }

    pub(crate) fn link_program(&mut self, name: u32) -> Gl<()> {
        if self.feedback.uses(name) {
            return fail(gl::INVALID_OPERATION);
        }
        let object = self.program(name)?;
        let Some(program) = object.program() else { return fail(gl::INVALID_OPERATION) };
        let mut own = program.0.lock();
        let compiled = |(_, s): &(u32, Arc<ShaderOrProgram>)| match &**s {
            ShaderOrProgram::Shader(s) => s.inner.lock().compiled.clone(),
            ShaderOrProgram::Program(_) => None,
        };
        let shaders: Option<Vec<_>> = own.shaders.iter().map(compiled).collect();
        let made = match shaders {
            Some(shaders) => self.make_executable(shaders, &own.wishes, own.together, own.separable),
            None => Err("a shader is not compiled".into()),
        };
        match made {
            Ok(made) => {
                let made = Arc::new(made);
                self.shared.note_linked(&made.linked);
                (own.active, own.linked, own.log) = (Some(made.clone()), true, String::new());
                if self.programs.current.name == name {
                    self.programs.active = Some(made);
                }
            }
            Err(text) => {
                // A program that is in use goes on with its old code.
                (own.linked, own.log) = (false, format!("ERROR: {text}\n"));
                drop(own);
                self.tell(format!("a program cannot be linked: {text}"));
            }
        }
        Ok(())
    }

    pub(crate) fn use_program(&mut self, name: u32) -> Gl<()> {
        if self.feedback.is_running() {
            return fail(gl::INVALID_OPERATION);
        }
        let mut next = Bound::default();
        let mut active = None;
        if name != 0 {
            active = Some(self.executable(name)?);
            next = Bound { name, object: Some(self.program(name)?) };
            if let Some(p) = next.object.as_ref().and_then(|o| o.program()) {
                p.0.lock().users += 1;
            }
        }
        let before = std::mem::replace(&mut self.programs.current, next);
        self.programs.active = active;
        self.leave_program(&before);
        Ok(())
    }

    pub(crate) fn validate_program(&mut self, name: u32) -> Gl<()> {
        self.with_program(name, |p| {
            p.valid = p.linked;
            p.log = if p.linked { String::new() } else { "ERROR: the program is not linked\n".into() };
            Ok(())
        })
    }

    /// The code that the next draw runs: that of the program, or that of the pipeline.
    pub(crate) fn current_executable(&mut self) -> Gl<Option<Arc<Executable>>> {
        if let Some(active) = &self.programs.active {
            return Ok(Some(active.clone()));
        }
        let Some(pipeline) = self.programs.pipeline.object.clone() else { return Ok(None) };
        self.pipeline_executable(&pipeline).map(Some)
    }
}
