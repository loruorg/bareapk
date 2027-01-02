//! Shader objects.

use std::borrow::Cow;
use std::sync::Arc;

use parking_lot::Mutex;

use super::{Context, ShaderOrProgram, fail, positive};
use crate::api::{Args, Gl, Stop};
use crate::gl;
use crate::glsl::shelf::Shelf;
use crate::glsl::{self, Shader, Stage};

pub struct ShaderObject {
    pub stage: Stage,
    pub inner: Mutex<Inner>,
}

#[derive(Default)]
pub struct Inner {
    pub source: String,
    pub compiled: Option<Arc<Shader>>,
    pub log: String,
    /// The program has deleted it. It goes away with the last program that has it.
    pub deleted: bool,
    pub users: u32,
}

fn stage_of(kind: u32, version: u32) -> Gl<Stage> {
    Ok(match kind {
        gl::VERTEX_SHADER => Stage::Vertex,
        gl::FRAGMENT_SHADER => Stage::Fragment,
        gl::COMPUTE_SHADER if version >= 31 => Stage::Compute,
        gl::GEOMETRY_SHADER if version >= 32 => Stage::Geometry,
        gl::TESS_CONTROL_SHADER if version >= 32 => Stage::TessControl,
        gl::TESS_EVALUATION_SHADER if version >= 32 => Stage::TessEvaluation,
        _ => return fail(gl::INVALID_ENUM),
    })
}

fn kind_of(stage: Stage) -> u32 {
    match stage {
        Stage::Vertex => gl::VERTEX_SHADER,
        Stage::Fragment => gl::FRAGMENT_SHADER,
        Stage::Compute => gl::COMPUTE_SHADER,
        Stage::Geometry => gl::GEOMETRY_SHADER,
        Stage::TessControl => gl::TESS_CONTROL_SHADER,
        Stage::TessEvaluation => gl::TESS_EVALUATION_SHADER,
    }
}

impl ShaderObject {
    /// Reads the text. Errors go to the log.
    fn compile(&self, version: u32, shelf: Option<&Shelf>, names: &crate::names::Names) {
        let mut own = self.inner.lock();
        let newest = match version {
            0..=20 => 100,
            v => v * 10,
        };
        let source = names.with_limits(&own.source);
        let text = match glsl::rewrite::rewrite(&source, self.stage, &names.of_text()) {
            Some(text) => text.map(Cow::Owned),
            None => Ok(source),
        };
        let read = text.and_then(|text| match shelf {
            Some(shelf) => shelf.compile(&text, self.stage, newest),
            None => glsl::compile(&text, self.stage, newest),
        });
        match read {
            Ok(shader) => {
                own.log = shader.warnings.iter().map(|w| format!("WARNING: {w}\n")).collect();
                own.compiled = Some(Arc::new(shader));
            }
            Err(e) => {
                own.log = format!("ERROR: {e}\n");
                own.compiled = None;
            }
        }
    }
}

impl Context {
    /// The object with a number, which must be a shader.
    pub(crate) fn shader(&self, name: u32) -> Gl<Arc<ShaderOrProgram>> {
        match self.shared.programs.lock().get(name) {
            Some(object) if matches!(*object, ShaderOrProgram::Shader(_)) => Ok(object),
            Some(_) => fail(gl::INVALID_OPERATION),
            None => fail(gl::INVALID_VALUE),
        }
    }

    pub(crate) fn create_shader(&mut self, kind: u32) -> Gl<u32> {
        let stage = stage_of(kind, self.version)?;
        let object = ShaderObject { stage, inner: Mutex::default() };
        Ok(self.shared.programs.lock().insert(Arc::new(ShaderOrProgram::Shader(object))))
    }

    pub(crate) fn delete_shader(&mut self, name: u32) -> Gl<()> {
        if name == 0 {
            return Ok(());
        }
        let object = self.shader(name)?;
        let ShaderOrProgram::Shader(shader) = &*object else { return Ok(()) };
        let gone = {
            let mut own = shader.inner.lock();
            own.deleted = true;
            own.users == 0
        };
        if gone {
            self.shared.programs.lock().remove(name);
        }
        Ok(())
    }

    /// `glShaderSource(shader, count, strings, lengths)`
    pub(crate) fn shader_source(&mut self, a: &Args<'_>) -> Gl<()> {
        let object = self.shader(a.u(0))?;
        let count = positive(a.i(1))? as usize;
        let lengths = if a.is_null(3) { None } else { Some(a.list::<i32>(3, count)?) };
        let mut text = Vec::new();
        for i in 0..count {
            let len = lengths.as_ref().map(|l| l[i]).filter(|l| *l >= 0).map(|l| l as usize);
            text.extend(a.text_of_pointer(2, i, len)?);
        }
        self.set_source(&object, String::from_utf8_lossy(&text).into_owned());
        Ok(())
    }

    /// The text of a shader as one string, as Java has it.
    pub fn shader_text(&mut self, name: u32, text: String) -> Gl<()> {
        let object = self.shader(name)?;
        self.set_source(&object, text);
        Ok(())
    }

    fn set_source(&self, object: &ShaderOrProgram, text: String) {
        if let ShaderOrProgram::Shader(shader) = object {
            // Some apps count the zero at the end.
            shader.inner.lock().source = text.trim_end_matches('\0').to_owned();
        }
    }

    pub(crate) fn compile_shader(&mut self, name: u32) -> Gl<()> {
        let object = self.shader(name)?;
        if let ShaderOrProgram::Shader(shader) = &*object {
            shader.compile(self.version, self.shelf.as_deref(), &self.names);
            let own = shader.inner.lock();
            if own.compiled.is_none() {
                let text = format!("a shader has an error: {}", own.log.trim_end());
                drop(own);
                self.tell(text);
            }
        }
        Ok(())
    }

    pub(crate) fn shader_parameter(&self, name: u32, what: u32) -> Gl<i32> {
        let object = self.shader(name)?;
        let ShaderOrProgram::Shader(shader) = &*object else { return fail(gl::INVALID_OPERATION) };
        let own = shader.inner.lock();
        // Lengths count the zero at the end.
        let length = |text: &str| if text.is_empty() { 0 } else { text.len() as i32 + 1 };
        Ok(match what {
            gl::SHADER_TYPE => kind_of(shader.stage) as i32,
            gl::DELETE_STATUS => own.deleted.into(),
            gl::COMPILE_STATUS => own.compiled.is_some().into(),
            gl::COMPLETION_STATUS_KHR => 1,
            gl::INFO_LOG_LENGTH => length(&own.log),
            gl::SHADER_SOURCE_LENGTH => length(&own.source),
            _ => return fail(gl::INVALID_ENUM),
        })
    }

    /// The text or the log of a shader.
    pub(crate) fn shader_words(&self, name: u32, log: bool) -> Gl<String> {
        let object = self.shader(name)?;
        let ShaderOrProgram::Shader(shader) = &*object else { return fail(gl::INVALID_OPERATION) };
        let own = shader.inner.lock();
        Ok(if log { own.log.clone() } else { own.source.clone() })
    }

    /// `glGetShaderPrecisionFormat`: lowest and highest exponent, and the precision.
    pub(crate) fn precision_format(kind: u32, precision: u32) -> Gl<([i32; 2], i32)> {
        if !matches!(kind, gl::VERTEX_SHADER | gl::FRAGMENT_SHADER) {
            return fail(gl::INVALID_ENUM);
        }
        match precision {
            gl::LOW_FLOAT | gl::MEDIUM_FLOAT | gl::HIGH_FLOAT => Ok(([127, 127], 23)),
            gl::LOW_INT | gl::MEDIUM_INT | gl::HIGH_INT => Ok(([31, 30], 0)),
            _ => Err(Stop::Error(gl::INVALID_ENUM)),
        }
    }
}
