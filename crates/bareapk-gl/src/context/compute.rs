//! Compute shaders and images.

use super::buffer::Bound;
use super::texture::ImageUnit;
use super::{Context, fail, positive};
use crate::api::{Gl, Stop};
use crate::device::{Dispatch, Resources};
use crate::gl;
use crate::glsl::Stage;
use crate::glsl::lower::storage_format;
use crate::limits;

impl Context {
    pub(crate) fn dispatch(&mut self, groups: [u32; 3]) -> Gl<()> {
        let Some(executable) = self.current_executable()? else { return fail(gl::INVALID_OPERATION) };
        let Some(program) = executable.program.clone() else { return fail(gl::INVALID_OPERATION) };
        if program.linked().shader(Stage::Compute).is_none() {
            return fail(gl::INVALID_OPERATION);
        }
        if groups.iter().any(|g| *g as usize > limits::COMPUTE_GROUPS) {
            return fail(gl::INVALID_VALUE);
        }
        if groups.contains(&0) {
            return Ok(());
        }
        let lists = self.lists(&executable);
        let (uniforms, uniforms_number) = {
            let values = executable.values.lock();
            (values.bytes.clone(), values.number)
        };
        let resources = Resources {
            program: &program,
            uniforms: &uniforms,
            uniforms_number,
            blocks: &lists.blocks,
            storage: &lists.storage,
            counters: &lists.counters,
            samplers: &lists.samplers,
            images: &lists.images,
        };
        if let Err(text) = self.device.dispatch(&Dispatch { resources, groups }) {
            self.tell(format!("a compute shader failed: {text}"));
        }
        Ok(())
    }

    pub(crate) fn dispatch_indirect(&mut self, offset: i64) -> Gl<()> {
        if offset < 0 || offset % 4 != 0 {
            return fail(gl::INVALID_VALUE);
        }
        let Some(buffer) = self.buffers.dispatch.object.clone() else { return fail(gl::INVALID_OPERATION) };
        let words = self.command(&buffer, offset as u64, 3)?;
        self.dispatch([words[0], words[1], words[2]])
    }

    #[allow(clippy::too_many_arguments)] // They are those of OpenGL.
    pub(crate) fn bind_image(
        &mut self,
        unit: u32,
        name: u32,
        level: i32,
        layered: bool,
        layer: i32,
        access: u32,
        format: u32,
    ) -> Gl<()> {
        if unit as usize >= limits::IMAGE_UNITS {
            return fail(gl::INVALID_VALUE);
        }
        let (level, layer) = (positive(level)?, positive(layer)?);
        if storage_format(format).is_none() {
            return fail(gl::INVALID_VALUE);
        }
        if !matches!(access, gl::READ_ONLY | gl::WRITE_ONLY | gl::READ_WRITE) {
            return fail(gl::INVALID_ENUM);
        }
        let mut texture = Bound::default();
        if name != 0 {
            let object = self.shared.textures.lock().get(name).ok_or(Stop::Error(gl::INVALID_VALUE))?;
            let own = object.content.lock();
            let external = object.shape().external;
            if own.immutable == 0 && own.buffer.is_none() && !external {
                return fail(gl::INVALID_OPERATION);
            }
            drop(own);
            texture = Bound { name, object: Some(object) };
        }
        self.textures.images[unit as usize] = ImageUnit { texture, level, layered, layer, access, format };
        Ok(())
    }

    pub(crate) fn memory_barrier(&mut self, bits: u32, by_region: bool) -> Gl<()> {
        let region = gl::ATOMIC_COUNTER_BARRIER_BIT
            | gl::FRAMEBUFFER_BARRIER_BIT
            | gl::SHADER_IMAGE_ACCESS_BARRIER_BIT
            | gl::SHADER_STORAGE_BARRIER_BIT
            | gl::TEXTURE_FETCH_BARRIER_BIT
            | gl::UNIFORM_BARRIER_BIT;
        let more = gl::VERTEX_ATTRIB_ARRAY_BARRIER_BIT
            | gl::ELEMENT_ARRAY_BARRIER_BIT
            | gl::COMMAND_BARRIER_BIT
            | gl::PIXEL_BUFFER_BARRIER_BIT
            | gl::TEXTURE_UPDATE_BARRIER_BIT
            | gl::BUFFER_UPDATE_BARRIER_BIT
            | gl::TRANSFORM_FEEDBACK_BARRIER_BIT;
        let known = if by_region { region } else { region | more };
        if bits != gl::ALL_BARRIER_BITS && bits & !known != 0 {
            return fail(gl::INVALID_VALUE);
        }
        // Both back ends keep the order of all work by themselves.
        Ok(())
    }
}
