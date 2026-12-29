//! The stretch of a list that is pulled beyond its end.

use std::sync::{Arc, OnceLock};

use crate::geom::Matrix;
use crate::shader::Shader;
use crate::shader::runtime::{Child, Kind, Program, RuntimeEffect, UniformKind};

/// How far content is pulled, as a part of its size. Positive values pull down or to the right.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stretch {
    pub x: f32,
    pub y: f32,
    /// The largest distance in pixels, which other processes need for their part of the effect.
    pub max: (f32, f32),
}

/// Points near the held end move most. The other end moves by the whole distance.
const PROGRAM: &str = "
    uniform shader content;
    uniform float2 size;
    uniform float2 pull;
    float one(float at, float pull, float size) {
        if (pull == 0.0) { return at; }
        float held = size / (1.0 + abs(pull));
        float from = pull > 0.0 ? size - at : at;
        float weight = mix(1.0, from / size, 0.7);
        float moved = held - from / (1.0 + abs(pull) * weight);
        return pull > 0.0 ? moved : size - moved;
    }
    half4 main(float2 p) {
        return content.eval(float2(one(p.x, pull.x, size.x), one(p.y, pull.y, size.y)));
    }";

impl Stretch {
    pub fn is_active(&self) -> bool {
        self.x != 0.0 || self.y != 0.0
    }

    /// The content seen through the effect.
    pub(crate) fn shader(&self, width: f32, height: f32, content: Shader) -> Option<Shader> {
        static COMPILED: OnceLock<Option<Arc<Program>>> = OnceLock::new();
        let program = COMPILED.get_or_init(|| Program::compile(PROGRAM, Kind::Shader).ok().map(Arc::new));
        let mut e = RuntimeEffect::new(program.clone()?);
        e.set("size", UniformKind::Float, &[width, height]).ok()?;
        e.set("pull", UniformKind::Float, &[self.x, self.y]).ok()?;
        e.set_child("content", Child::Shader(content)).ok()?;
        Some(Shader::Runtime(Arc::new(e), Matrix::IDENTITY))
    }
}
