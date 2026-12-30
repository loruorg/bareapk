//! `glGet...` for the settings of version 1.1.

use super::UNITS;
use crate::context::Context;
use crate::context::convert::compare_name;
use crate::context::get::Values;
use crate::gl;
use crate::limits;

impl Context {
    pub(crate) fn fixed_get(&mut self, what: u32) -> Option<Values> {
        let active = self.textures.active.min(UNITS - 1);
        let array = |c: &mut Self, i: usize| {
            let v = c.vertices.current();
            let a = v.attributes[i].clone();
            (a.element.count, a.ty, a.stride, v.bindings[i].buffer.name)
        };
        let f = self.es1.as_deref()?;
        let client = super::TEXTURE + f.client_unit;
        let int = |v: i64| Some(Values::Int(vec![v]));
        let float = |v: &[f32]| Some(Values::Float(v.to_vec()));
        let unit = |v: &[f32]| Some(Values::Unit(v.to_vec()));
        let constant = |i: usize| self.vertices.constants[i].bits.map(f32::from_bits);
        match what {
            gl::MATRIX_MODE => int(f.matrix_mode.into()),
            gl::MODELVIEW_MATRIX => float(&f.model.top().0),
            gl::PROJECTION_MATRIX => float(&f.projection.top().0),
            gl::TEXTURE_MATRIX => float(&f.textures[active].top().0),
            gl::MODELVIEW_STACK_DEPTH => int(f.model.depth() as i64),
            gl::PROJECTION_STACK_DEPTH => int(f.projection.depth() as i64),
            gl::TEXTURE_STACK_DEPTH => int(f.textures[active].depth() as i64),
            gl::MAX_MODELVIEW_STACK_DEPTH => int(32),
            gl::MAX_PROJECTION_STACK_DEPTH | gl::MAX_TEXTURE_STACK_DEPTH => int(4),
            gl::MAX_LIGHTS => int(super::LIGHTS as i64),
            gl::MAX_CLIP_PLANES => int(super::PLANES as i64),
            gl::MAX_TEXTURE_UNITS => int(UNITS as i64),
            gl::CLIENT_ACTIVE_TEXTURE => int(i64::from(gl::TEXTURE0) + f.client_unit as i64),
            gl::CURRENT_COLOR => unit(&constant(super::COLOR)),
            gl::CURRENT_NORMAL => unit(&constant(super::NORMAL)[..3]),
            gl::CURRENT_TEXTURE_COORDS => float(&constant(super::TEXTURE + active)),
            gl::SHADE_MODEL => int(if f.flat { gl::FLAT } else { gl::SMOOTH }.into()),
            gl::ALPHA_TEST_FUNC => int(compare_name(f.alpha_function).into()),
            gl::ALPHA_TEST_REF => unit(&[f.alpha_reference]),
            gl::FOG_MODE => int(f.fog.mode.into()),
            gl::FOG_DENSITY => float(&[f.fog.density]),
            gl::FOG_START => float(&[f.fog.start]),
            gl::FOG_END => float(&[f.fog.end]),
            gl::FOG_COLOR => unit(&f.fog.color),
            gl::LIGHT_MODEL_AMBIENT => unit(&f.scene_ambient),
            gl::LIGHT_MODEL_TWO_SIDE => Some(Values::Bool(vec![f.two_sides])),
            gl::LOGIC_OP_MODE => int(f.logic.into()),
            gl::POINT_SIZE => float(&[f.point.size]),
            gl::POINT_SIZE_MIN => float(&[f.point.least]),
            gl::POINT_SIZE_MAX => float(&[f.point.most]),
            gl::POINT_FADE_THRESHOLD_SIZE => float(&[f.point.fade]),
            gl::POINT_DISTANCE_ATTENUATION => float(&f.point.attenuation),
            gl::SMOOTH_LINE_WIDTH_RANGE => float(&[1.0, limits::LINE_WIDTH]),
            gl::SMOOTH_POINT_SIZE_RANGE => float(&[1.0, crate::device::driver::MOST_POINT]),
            gl::PERSPECTIVE_CORRECTION_HINT | gl::POINT_SMOOTH_HINT | gl::LINE_SMOOTH_HINT | gl::FOG_HINT => {
                int(gl::DONT_CARE.into())
            }
            gl::VERTEX_ARRAY_SIZE => int(array(self, super::POSITION).0.into()),
            gl::VERTEX_ARRAY_TYPE => int(array(self, super::POSITION).1.into()),
            gl::VERTEX_ARRAY_STRIDE => int(array(self, super::POSITION).2.into()),
            gl::VERTEX_ARRAY_BUFFER_BINDING => int(array(self, super::POSITION).3.into()),
            gl::COLOR_ARRAY_SIZE => int(array(self, super::COLOR).0.into()),
            gl::COLOR_ARRAY_TYPE => int(array(self, super::COLOR).1.into()),
            gl::COLOR_ARRAY_STRIDE => int(array(self, super::COLOR).2.into()),
            gl::COLOR_ARRAY_BUFFER_BINDING => int(array(self, super::COLOR).3.into()),
            gl::NORMAL_ARRAY_TYPE => int(array(self, super::NORMAL).1.into()),
            gl::NORMAL_ARRAY_STRIDE => int(array(self, super::NORMAL).2.into()),
            gl::NORMAL_ARRAY_BUFFER_BINDING => int(array(self, super::NORMAL).3.into()),
            gl::TEXTURE_COORD_ARRAY_SIZE => int(array(self, client).0.into()),
            gl::TEXTURE_COORD_ARRAY_TYPE => int(array(self, client).1.into()),
            gl::TEXTURE_COORD_ARRAY_STRIDE => int(array(self, client).2.into()),
            gl::TEXTURE_COORD_ARRAY_BUFFER_BINDING => int(array(self, client).3.into()),
            _ => None,
        }
    }
}
