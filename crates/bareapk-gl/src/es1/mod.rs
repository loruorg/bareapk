//! OpenGL ES 1.1: lights, fog and textures that are set with numbers, not with shaders.
//!
//! The settings become a program of version 3.00. There is one for each combination of settings that an app uses. The arrays
//! of the app are attributes with fixed locations.

mod get;
mod matrix;
mod program;
pub(crate) mod settings;
mod text;

use std::collections::HashMap;
use std::sync::Arc;

pub use self::matrix::Matrix;
use self::matrix::Stack;
use self::text::Key;
use crate::context::program::Executable;
use crate::gl;

/// Texture units, lights and planes that cut.
pub const UNITS: usize = 4;
pub const LIGHTS: usize = 8;
pub const PLANES: usize = 6;

/// Locations of the arrays.
pub const POSITION: usize = 0;
pub const COLOR: usize = 1;
pub const NORMAL: usize = 2;
pub const POINT_SIZE: usize = 3;
pub const TEXTURE: usize = 4;

#[derive(Clone, Copy, Debug)]
pub struct Light {
    pub on: bool,
    pub ambient: [f32; 4],
    pub diffuse: [f32; 4],
    pub specular: [f32; 4],
    /// As the eye sees it.
    pub position: [f32; 4],
    pub direction: [f32; 3],
    pub exponent: f32,
    pub cutoff: f32,
    pub attenuation: [f32; 3],
}

/// How a texture joins the color, for one unit.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Environment {
    pub mode: u32,
    /// For color, then for alpha: the function, three sources and three operands.
    pub combine: [(u32, [u32; 3], [u32; 3]); 2],
    pub scale: [u8; 2],
    /// The place in a point is the coordinate.
    pub replaces: bool,
    pub flat: bool,
    pub cube: bool,
    pub external: bool,
}

impl Default for Environment {
    fn default() -> Self {
        let sources = [gl::TEXTURE, gl::PREVIOUS, gl::CONSTANT];
        let colors = [gl::SRC_COLOR, gl::SRC_COLOR, gl::SRC_ALPHA];
        Self {
            mode: gl::MODULATE,
            combine: [(gl::MODULATE, sources, colors), (gl::MODULATE, sources, [gl::SRC_ALPHA; 3])],
            scale: [1; 2],
            replaces: false,
            flat: false,
            cube: false,
            external: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Material {
    pub ambient: [f32; 4],
    pub diffuse: [f32; 4],
    pub specular: [f32; 4],
    pub emission: [f32; 4],
    pub shininess: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Fog {
    pub on: bool,
    pub mode: u32,
    pub density: f32,
    pub start: f32,
    pub end: f32,
    pub color: [f32; 4],
}

#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub size: f32,
    pub least: f32,
    pub most: f32,
    pub fade: f32,
    pub attenuation: [f32; 3],
    pub sprite: bool,
    pub smooth: bool,
}

/// All settings that version 2.0 does not have.
pub struct Fixed {
    pub matrix_mode: u32,
    pub model: Stack,
    pub projection: Stack,
    pub textures: [Stack; UNITS],
    pub client_unit: usize,
    pub lighting: bool,
    pub lights: [Light; LIGHTS],
    pub scene_ambient: [f32; 4],
    pub two_sides: bool,
    pub material: Material,
    pub color_material: bool,
    pub normalize: bool,
    pub rescale: bool,
    pub flat: bool,
    pub fog: Fog,
    pub alpha_test: bool,
    pub alpha_function: crate::device::Compare,
    pub alpha_reference: f32,
    pub environments: [Environment; UNITS],
    pub environment_colors: [[f32; 4]; UNITS],
    pub point: Point,
    pub planes: [[f32; 4]; PLANES],
    pub planes_on: u8,
    pub logic: u32,
    pub logic_on: bool,
    pub line_smooth: bool,
    pub multisample: bool,
    programs: HashMap<Key, Arc<Executable>>,
}

impl Default for Fixed {
    fn default() -> Self {
        let black = [0.0, 0.0, 0.0, 1.0];
        let light = Light {
            on: false,
            ambient: black,
            diffuse: black,
            specular: black,
            position: [0.0, 0.0, 1.0, 0.0],
            direction: [0.0, 0.0, -1.0],
            exponent: 0.0,
            cutoff: 180.0,
            attenuation: [1.0, 0.0, 0.0],
        };
        let mut lights = [light; LIGHTS];
        (lights[0].diffuse, lights[0].specular) = ([1.0; 4], [1.0; 4]);
        Self {
            matrix_mode: gl::MODELVIEW,
            model: Stack::new(32),
            projection: Stack::new(4),
            textures: std::array::from_fn(|_| Stack::new(4)),
            client_unit: 0,
            lighting: false,
            lights,
            scene_ambient: [0.2, 0.2, 0.2, 1.0],
            two_sides: false,
            material: Material {
                ambient: [0.2, 0.2, 0.2, 1.0],
                diffuse: [0.8, 0.8, 0.8, 1.0],
                specular: black,
                emission: black,
                shininess: 0.0,
            },
            color_material: false,
            normalize: false,
            rescale: false,
            flat: false,
            fog: Fog { on: false, mode: gl::EXP, density: 1.0, start: 0.0, end: 1.0, color: [0.0; 4] },
            alpha_test: false,
            alpha_function: crate::device::Compare::Always,
            alpha_reference: 0.0,
            environments: [Environment::default(); UNITS],
            environment_colors: [[0.0; 4]; UNITS],
            point: Point {
                size: 1.0,
                least: 0.0,
                most: crate::device::driver::MOST_POINT,
                fade: 1.0,
                attenuation: [1.0, 0.0, 0.0],
                sprite: false,
                smooth: false,
            },
            planes: [[0.0; 4]; PLANES],
            planes_on: 0,
            logic: gl::COPY,
            logic_on: false,
            line_smooth: false,
            multisample: true,
            programs: HashMap::new(),
        }
    }
}

impl Fixed {
    /// The matrices that `glMatrixMode` has chosen. `unit` is the active texture unit.
    pub fn stack(&mut self, unit: usize) -> &mut Stack {
        match self.matrix_mode {
            gl::PROJECTION => &mut self.projection,
            gl::TEXTURE => &mut self.textures[unit.min(UNITS - 1)],
            _ => &mut self.model,
        }
    }

    pub fn multiply(&mut self, unit: usize, m: &Matrix) {
        let stack = self.stack(unit);
        let product = stack.top().times(m);
        stack.set(product);
    }
}
