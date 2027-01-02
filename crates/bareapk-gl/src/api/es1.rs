//! Functions that only version 1.1 has. Those with `x` at the end take numbers with 16 bits behind the point.

use super::{Args, Function, Gl, Stop, function};
use crate::context::Context;
use crate::context::sampler::Setting;
use crate::device::{Element, Number};
use crate::es1::settings::count_of;
use crate::es1::{self, Matrix};
use crate::gl;

fn done(r: Gl<()>) -> Gl<u64> {
    r.map(|()| 0)
}

/// How the arguments of a function have numbers.
#[derive(Clone, Copy)]
enum Form {
    Float,
    Fixed,
}

use Form::{Fixed as X, Float as F};

fn number(v: u32, form: Form) -> f32 {
    match form {
        F => f32::from_bits(v),
        X => (f64::from(v as i32) / 65536.0) as f32,
    }
}

fn take<const N: usize>(a: &Args<'_>, first: usize, form: Form) -> [f32; N] {
    std::array::from_fn(|i| number(a.u(first + i), form))
}

fn listed(a: &Args<'_>, at: usize, count: usize, form: Form) -> Gl<Vec<f32>> {
    Ok(a.list::<u32>(at, count)?.iter().map(|v| number(*v, form)).collect())
}

/// Words such as `GL_LINEAR` are whole numbers also for the functions with `x`.
fn settings(a: &Args<'_>, what: u32, at: usize, form: Form) -> Gl<Vec<f32>> {
    let words = a.list::<u32>(at, count_of(what))?;
    Ok(words.iter().map(|v| setting(what, *v, form)).collect())
}

fn setting(what: u32, v: u32, form: Form) -> f32 {
    let word = matches!(
        what,
        gl::FOG_MODE | gl::LIGHT_MODEL_TWO_SIDE | gl::TEXTURE_ENV_MODE | gl::COMBINE_RGB | gl::COMBINE_ALPHA
            | gl::COORD_REPLACE_OES | gl::SRC0_RGB..=gl::SRC2_RGB | gl::SRC0_ALPHA..=gl::SRC2_ALPHA
            | gl::OPERAND0_RGB..=gl::OPERAND2_RGB | gl::OPERAND0_ALPHA..=gl::OPERAND2_ALPHA
    );
    match form {
        X if word => v as f32,
        form => number(v, form),
    }
}

fn put(a: &Args<'_>, at: usize, list: &[f32], form: Form) -> Gl<u64> {
    match form {
        F => a.put(at, list)?,
        X => a.put(at, &list.iter().map(|v| (f64::from(*v) * 65536.0) as i32).collect::<Vec<_>>())?,
    }
    Ok(0)
}

fn multiply(c: &mut Context, m: Option<Matrix>) -> Gl<u64> {
    let unit = c.textures.active;
    let m = m.ok_or(Stop::Error(gl::INVALID_VALUE))?;
    c.fixed()?.multiply(unit, &m);
    Ok(0)
}

fn load(c: &mut Context, a: &Args<'_>, form: Form, replace: bool) -> Gl<u64> {
    let list = listed(a, 0, 16, form)?;
    let m = Matrix(std::array::from_fn(|i| list[i]));
    let unit = c.textures.active;
    let f = c.fixed()?;
    if replace {
        f.stack(unit).set(m);
    } else {
        f.multiply(unit, &m);
    }
    Ok(0)
}

/// `glVertexPointer` and the like. The address is the last argument.
fn pointer(c: &mut Context, a: &Args<'_>, array: u32, size: i32, first: usize) -> Gl<u64> {
    let (ty, stride) = (a.u(first), a.i(first + 1));
    let stride = u32::try_from(stride).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
    let number = match (ty, array) {
        (gl::FLOAT, _) => Number::F32,
        (gl::FIXED, _) => Number::Fixed,
        (gl::HALF_FLOAT_OES, _) => Number::F16,
        (gl::BYTE, gl::VERTEX_ARRAY | gl::NORMAL_ARRAY | gl::TEXTURE_COORD_ARRAY) => Number::I8,
        (gl::SHORT, gl::VERTEX_ARRAY | gl::NORMAL_ARRAY | gl::TEXTURE_COORD_ARRAY) => Number::I16,
        (gl::UNSIGNED_BYTE, gl::COLOR_ARRAY) => Number::U8,
        _ => return Err(gl::INVALID_ENUM.into()),
    };
    let sizes = match array {
        gl::COLOR_ARRAY => 4..=4,
        gl::NORMAL_ARRAY => 3..=3,
        gl::POINT_SIZE_ARRAY_OES => 1..=1,
        _ => 2..=4,
    };
    if !sizes.contains(&size) {
        return Err(gl::INVALID_VALUE.into());
    }
    let normalized =
        matches!(array, gl::COLOR_ARRAY | gl::NORMAL_ARRAY) && !matches!(number, Number::F32 | Number::Fixed);
    let element = Element { number, count: size as u8, normalized, integer: false };
    let location = c.fixed_array(array)?;
    let buffer = c.buffers.array.clone();
    c.set_pointer(location, element, ty, stride, buffer, a.address(first + 2), a.room(first + 2));
    Ok(0)
}

fn client_state(c: &mut Context, what: u32, on: bool) -> Gl<u64> {
    let location = c.fixed_array(what)?;
    done(c.enable_attribute(location as u32, on))
}

fn texture_unit(unit: u32) -> Gl<usize> {
    let i = unit.wrapping_sub(gl::TEXTURE0) as usize;
    if i < es1::UNITS { Ok(i) } else { Err(gl::INVALID_ENUM.into()) }
}

fn coordinates(c: &mut Context, a: &Args<'_>, form: Form) -> Gl<u64> {
    let unit = texture_unit(a.u(0))?;
    c.fixed()?;
    c.fixed_value(es1::TEXTURE + unit, take(a, 1, form));
    Ok(0)
}

fn normal(c: &mut Context, [x, y, z]: [f32; 3]) -> Gl<u64> {
    c.fixed()?;
    c.fixed_value(es1::NORMAL, [x, y, z, 1.0]);
    Ok(0)
}

fn color(c: &mut Context, v: [f32; 4]) -> Gl<u64> {
    c.fixed()?;
    c.fixed_value(es1::COLOR, v);
    Ok(0)
}

fn point_size(c: &mut Context, size: f32) -> Gl<u64> {
    // A number that is none fails, too.
    if size.is_nan() || size <= 0.0 {
        return Err(gl::INVALID_VALUE.into());
    }
    c.fixed()?.point.size = size;
    Ok(0)
}

fn plane(c: &mut Context, a: &Args<'_>, form: Form) -> Gl<u64> {
    let v = listed(a, 1, 4, form)?;
    done(c.set_plane(a.u(0), [v[0], v[1], v[2], v[3]]))
}

fn get_plane(c: &mut Context, a: &Args<'_>, form: Form) -> Gl<u64> {
    let i = a.u(0).wrapping_sub(gl::CLIP_PLANE0) as usize;
    let v = *c.fixed()?.planes.get(i).ok_or(Stop::Error(gl::INVALID_ENUM))?;
    put(a, 1, &v, form)
}

fn environment(c: &mut Context, a: &Args<'_>, list: &[f32]) -> Gl<u64> {
    let unit = c.textures.active;
    done(c.fixed()?.set_environment(unit, a.u(0), a.u(1), list))
}

fn get_environment(c: &mut Context, a: &Args<'_>) -> Gl<Vec<f32>> {
    let unit = c.textures.active;
    c.fixed()?.get_environment(unit, a.u(0), a.u(1))
}

fn six(a: &Args<'_>, form: Form) -> [f32; 6] {
    take(a, 0, form)
}

pub const FUNCTIONS: &[Function] = &[
    function("glAlphaFunc", "if", 'v', |c, a| done(c.set_alpha_test(a.u(0), a.f(1)))),
    function("glAlphaFuncx", "ii", 'v', |c, a| done(c.set_alpha_test(a.u(0), number(a.u(1), X)))),
    function("glClipPlanef", "ip", 'v', |c, a| plane(c, a, F)),
    function("glClipPlanex", "ip", 'v', |c, a| plane(c, a, X)),
    function("glGetClipPlanef", "ip", 'v', |c, a| get_plane(c, a, F)),
    function("glGetClipPlanex", "ip", 'v', |c, a| get_plane(c, a, X)),
    function("glColor4f", "ffff", 'v', |c, a| color(c, take(a, 0, F))),
    function("glColor4x", "iiii", 'v', |c, a| color(c, take(a, 0, X))),
    function("glColor4ub", "iiii", 'v', |c, a| {
        color(c, [0, 1, 2, 3].map(|i| f32::from(a.u(i) as u8) / 255.0))
    }),
    function("glNormal3f", "fff", 'v', |c, a| normal(c, take(a, 0, F))),
    function("glNormal3x", "iii", 'v', |c, a| normal(c, take(a, 0, X))),
    function("glMultiTexCoord4f", "iffff", 'v', |c, a| coordinates(c, a, F)),
    function("glMultiTexCoord4x", "iiiii", 'v', |c, a| coordinates(c, a, X)),
    function("glFogf", "if", 'v', |c, a| done(c.fixed()?.set_fog(a.u(0), &[a.f(1)]))),
    function("glFogx", "ii", 'v', |c, a| done(c.fixed()?.set_fog(a.u(0), &[setting(a.u(0), a.u(1), X)]))),
    function("glFogfv", "ip", 'v', |c, a| {
        let list = settings(a, a.u(0), 1, F)?;
        done(c.fixed()?.set_fog(a.u(0), &list))
    }),
    function("glFogxv", "ip", 'v', |c, a| {
        let list = settings(a, a.u(0), 1, X)?;
        done(c.fixed()?.set_fog(a.u(0), &list))
    }),
    function("glFrustumf", "ffffff", 'v', |c, a| multiply(c, Matrix::frustum(six(a, F)))),
    function("glFrustumx", "iiiiii", 'v', |c, a| multiply(c, Matrix::frustum(six(a, X)))),
    function("glOrthof", "ffffff", 'v', |c, a| multiply(c, Matrix::orthographic(six(a, F)))),
    function("glOrthox", "iiiiii", 'v', |c, a| multiply(c, Matrix::orthographic(six(a, X)))),
    function("glRotatef", "ffff", 'v', |c, a| {
        multiply(c, Some(Matrix::rotation(a.f(0), a.f(1), a.f(2), a.f(3))))
    }),
    function("glRotatex", "iiii", 'v', |c, a| {
        let [angle, x, y, z] = take(a, 0, X);
        multiply(c, Some(Matrix::rotation(angle, x, y, z)))
    }),
    function("glScalef", "fff", 'v', |c, a| multiply(c, Some(Matrix::scale(a.f(0), a.f(1), a.f(2))))),
    function("glScalex", "iii", 'v', |c, a| {
        let [x, y, z] = take(a, 0, X);
        multiply(c, Some(Matrix::scale(x, y, z)))
    }),
    function("glTranslatef", "fff", 'v', |c, a| {
        multiply(c, Some(Matrix::translation(a.f(0), a.f(1), a.f(2))))
    }),
    function("glTranslatex", "iii", 'v', |c, a| {
        let [x, y, z] = take(a, 0, X);
        multiply(c, Some(Matrix::translation(x, y, z)))
    }),
    function("glLoadIdentity", "", 'v', |c, _| {
        let unit = c.textures.active;
        c.fixed()?.stack(unit).set(Matrix::IDENTITY);
        Ok(0)
    }),
    function("glLoadMatrixf", "p", 'v', |c, a| load(c, a, F, true)),
    function("glLoadMatrixx", "p", 'v', |c, a| load(c, a, X, true)),
    function("glMultMatrixf", "p", 'v', |c, a| load(c, a, F, false)),
    function("glMultMatrixx", "p", 'v', |c, a| load(c, a, X, false)),
    function("glMatrixMode", "i", 'v', |c, a| {
        if !matches!(a.u(0), gl::MODELVIEW | gl::PROJECTION | gl::TEXTURE) {
            return Err(gl::INVALID_ENUM.into());
        }
        c.fixed()?.matrix_mode = a.u(0);
        Ok(0)
    }),
    function("glPushMatrix", "", 'v', |c, _| {
        let unit = c.textures.active;
        if c.fixed()?.stack(unit).push() { Ok(0) } else { Err(gl::STACK_OVERFLOW.into()) }
    }),
    function("glPopMatrix", "", 'v', |c, _| {
        let unit = c.textures.active;
        if c.fixed()?.stack(unit).pop() { Ok(0) } else { Err(gl::STACK_UNDERFLOW.into()) }
    }),
    function("glLightf", "iif", 'v', |c, a| done(c.fixed()?.set_light(a.u(0), a.u(1), &[a.f(2)]))),
    function("glLightx", "iii", 'v', |c, a| done(c.fixed()?.set_light(a.u(0), a.u(1), &[number(a.u(2), X)]))),
    function("glLightfv", "iip", 'v', |c, a| {
        let list = settings(a, a.u(1), 2, F)?;
        done(c.fixed()?.set_light(a.u(0), a.u(1), &list))
    }),
    function("glLightxv", "iip", 'v', |c, a| {
        let list = settings(a, a.u(1), 2, X)?;
        done(c.fixed()?.set_light(a.u(0), a.u(1), &list))
    }),
    function("glGetLightfv", "iip", 'v', |c, a| {
        let list = c.fixed()?.get_light(a.u(0), a.u(1))?;
        put(a, 2, &list, F)
    }),
    function("glGetLightxv", "iip", 'v', |c, a| {
        let list = c.fixed()?.get_light(a.u(0), a.u(1))?;
        put(a, 2, &list, X)
    }),
    function("glLightModelf", "if", 'v', |c, a| done(c.fixed()?.set_light_model(a.u(0), &[a.f(1)]))),
    function("glLightModelx", "ii", 'v', |c, a| {
        done(c.fixed()?.set_light_model(a.u(0), &[setting(a.u(0), a.u(1), X)]))
    }),
    function("glLightModelfv", "ip", 'v', |c, a| {
        let list = settings(a, a.u(0), 1, F)?;
        done(c.fixed()?.set_light_model(a.u(0), &list))
    }),
    function("glLightModelxv", "ip", 'v', |c, a| {
        let list = settings(a, a.u(0), 1, X)?;
        done(c.fixed()?.set_light_model(a.u(0), &list))
    }),
    function("glMaterialf", "iif", 'v', |c, a| done(c.fixed()?.set_material(a.u(0), a.u(1), &[a.f(2)]))),
    function("glMaterialx", "iii", 'v', |c, a| {
        done(c.fixed()?.set_material(a.u(0), a.u(1), &[number(a.u(2), X)]))
    }),
    function("glMaterialfv", "iip", 'v', |c, a| {
        let list = settings(a, a.u(1), 2, F)?;
        done(c.fixed()?.set_material(a.u(0), a.u(1), &list))
    }),
    function("glMaterialxv", "iip", 'v', |c, a| {
        let list = settings(a, a.u(1), 2, X)?;
        done(c.fixed()?.set_material(a.u(0), a.u(1), &list))
    }),
    function("glGetMaterialfv", "iip", 'v', |c, a| {
        let list = c.fixed()?.get_material(a.u(0), a.u(1))?;
        put(a, 2, &list, F)
    }),
    function("glGetMaterialxv", "iip", 'v', |c, a| {
        let list = c.fixed()?.get_material(a.u(0), a.u(1))?;
        put(a, 2, &list, X)
    }),
    function("glPointSize", "f", 'v', |c, a| point_size(c, a.f(0))),
    function("glPointSizex", "i", 'v', |c, a| point_size(c, number(a.u(0), X))),
    function("glPointParameterf", "if", 'v', |c, a| done(c.fixed()?.set_point(a.u(0), &[a.f(1)]))),
    function("glPointParameterx", "ii", 'v', |c, a| done(c.fixed()?.set_point(a.u(0), &[number(a.u(1), X)]))),
    function("glPointParameterfv", "ip", 'v', |c, a| {
        let list = settings(a, a.u(0), 1, F)?;
        done(c.fixed()?.set_point(a.u(0), &list))
    }),
    function("glPointParameterxv", "ip", 'v', |c, a| {
        let list = settings(a, a.u(0), 1, X)?;
        done(c.fixed()?.set_point(a.u(0), &list))
    }),
    function("glShadeModel", "i", 'v', |c, a| {
        if !matches!(a.u(0), gl::FLAT | gl::SMOOTH) {
            return Err(gl::INVALID_ENUM.into());
        }
        c.fixed()?.flat = a.u(0) == gl::FLAT;
        Ok(0)
    }),
    function("glLogicOp", "i", 'v', |c, a| {
        if !(gl::CLEAR..=gl::SET).contains(&a.u(0)) {
            return Err(gl::INVALID_ENUM.into());
        }
        c.fixed()?.logic = a.u(0);
        Ok(0)
    }),
    function("glTexEnvf", "iif", 'v', |c, a| environment(c, a, &[a.f(2)])),
    function("glTexEnvi", "iii", 'v', |c, a| environment(c, a, &[a.i(2) as f32])),
    function("glTexEnvx", "iii", 'v', |c, a| environment(c, a, &[setting(a.u(1), a.u(2), X)])),
    function("glTexEnvfv", "iip", 'v', |c, a| {
        let list = settings(a, a.u(1), 2, F)?;
        environment(c, a, &list)
    }),
    function("glTexEnviv", "iip", 'v', |c, a| {
        let list = a.list::<i32>(2, count_of(a.u(1)))?;
        // Whole numbers for a color reach from the lowest to the highest one.
        let scale = if a.u(1) == gl::TEXTURE_ENV_COLOR { 1.0 / f64::from(i32::MAX) } else { 1.0 };
        let list: Vec<f32> = list.iter().map(|v| (f64::from(*v) * scale) as f32).collect();
        environment(c, a, &list)
    }),
    function("glTexEnvxv", "iip", 'v', |c, a| {
        let list = settings(a, a.u(1), 2, X)?;
        environment(c, a, &list)
    }),
    function("glGetTexEnvfv", "iip", 'v', |c, a| put(a, 2, &get_environment(c, a)?, F)),
    function("glGetTexEnviv", "iip", 'v', |c, a| {
        let list: Vec<i32> = get_environment(c, a)?.iter().map(|v| *v as i32).collect();
        a.put(2, &list)?;
        Ok(0)
    }),
    function("glGetTexEnvxv", "iip", 'v', |c, a| {
        let list = get_environment(c, a)?;
        let word = |v: &f32| if setting(a.u(1), 1, X) == 1.0 { *v as i32 } else { (v * 65536.0) as i32 };
        a.put(2, &list.iter().map(word).collect::<Vec<_>>())?;
        Ok(0)
    }),
    function("glClientActiveTexture", "i", 'v', |c, a| {
        let unit = texture_unit(a.u(0))?;
        c.fixed()?.client_unit = unit;
        Ok(0)
    }),
    function("glEnableClientState", "i", 'v', |c, a| client_state(c, a.u(0), true)),
    function("glDisableClientState", "i", 'v', |c, a| client_state(c, a.u(0), false)),
    function("glVertexPointer", "iiip", 'v', |c, a| pointer(c, a, gl::VERTEX_ARRAY, a.i(0), 1)),
    function("glColorPointer", "iiip", 'v', |c, a| pointer(c, a, gl::COLOR_ARRAY, a.i(0), 1)),
    function("glTexCoordPointer", "iiip", 'v', |c, a| pointer(c, a, gl::TEXTURE_COORD_ARRAY, a.i(0), 1)),
    function("glNormalPointer", "iip", 'v', |c, a| pointer(c, a, gl::NORMAL_ARRAY, 3, 0)),
    function("glPointSizePointer", "iip", 'v', |c, a| pointer(c, a, gl::POINT_SIZE_ARRAY_OES, 1, 0)),
    function("glGetPointerv", "ip", 'v', |c, a| {
        let array = match a.u(0) {
            gl::VERTEX_ARRAY_POINTER => gl::VERTEX_ARRAY,
            gl::NORMAL_ARRAY_POINTER => gl::NORMAL_ARRAY,
            gl::COLOR_ARRAY_POINTER => gl::COLOR_ARRAY,
            gl::TEXTURE_COORD_ARRAY_POINTER => gl::TEXTURE_COORD_ARRAY,
            gl::POINT_SIZE_ARRAY_POINTER_OES => gl::POINT_SIZE_ARRAY_OES,
            gl::DEBUG_CALLBACK_FUNCTION if c.version >= 30 => {
                a.put_address(1, c.messages.callback.0)?;
                return Ok(0);
            }
            gl::DEBUG_CALLBACK_USER_PARAM if c.version >= 30 => {
                a.put_address(1, c.messages.callback.1)?;
                return Ok(0);
            }
            _ => return Err(gl::INVALID_ENUM.into()),
        };
        let location = c.fixed_array(array)?;
        let address = c.vertices.current().attributes[location].pointer;
        a.put_address(1, address)?;
        Ok(0)
    }),
    // The same as functions of version 2.0, with other numbers.
    function("glClearColorx", "iiii", 'v', |c, a| {
        c.state.clear_color = take(a, 0, X);
        Ok(0)
    }),
    function("glClearDepthx", "i", 'v', |c, a| {
        c.state.clear_depth = number(a.u(0), X).clamp(0.0, 1.0);
        Ok(0)
    }),
    function("glDepthRangex", "ii", 'v', |c, a| {
        c.set_depth_range(number(a.u(0), X), number(a.u(1), X));
        Ok(0)
    }),
    function("glLineWidthx", "i", 'v', |c, a| done(c.set_line_width(number(a.u(0), X)))),
    function("glPolygonOffsetx", "ii", 'v', |c, a| {
        c.polygon_offset(number(a.u(0), X), number(a.u(1), X), 0.0);
        Ok(0)
    }),
    function("glSampleCoveragex", "ii", 'v', |c, a| {
        c.set_sample_coverage(number(a.u(0), X), a.b(1));
        Ok(0)
    }),
    function("glGetFixedv", "ip", 'v', |c, a| put(a, 1, &c.get(a.u(0))?.floats(), X)),
    function("glTexParameterx", "iii", 'v', |c, a| {
        done(c.texture_parameter(a.u(0), a.u(1), &[Setting::Int(a.i(2))]))
    }),
    function("glTexParameterxv", "iip", 'v', |c, a| {
        let count = if a.u(1) == gl::TEXTURE_CROP_RECT_OES { 4 } else { 1 };
        let list: Vec<_> = a.list::<i32>(2, count)?.iter().map(|v| Setting::Int(*v)).collect();
        done(c.texture_parameter(a.u(0), a.u(1), &list))
    }),
    function("glGetTexParameterxv", "iip", 'v', |c, a| {
        let list: Vec<i32> = c.get_texture_parameter(a.u(0), a.u(1))?.iter().map(|v| v.int()).collect();
        a.put(2, &list)?;
        Ok(0)
    }),
    // `glDrawTex...OES`
    function("glDrawTexf", "fffff", 'v', |c, a| done(c.draw_texture(take(a, 0, F)))),
    function("glDrawTexx", "iiiii", 'v', |c, a| done(c.draw_texture(take(a, 0, X)))),
    function("glDrawTexi", "iiiii", 'v', |c, a| done(c.draw_texture(std::array::from_fn(|i| a.i(i) as f32)))),
    function("glDrawTexs", "iiiii", 'v', |c, a| {
        done(c.draw_texture(std::array::from_fn(|i| f32::from(a.i(i) as i16))))
    }),
    function("glDrawTexfv", "p", 'v', |c, a| {
        let v = listed(a, 0, 5, F)?;
        done(c.draw_texture(std::array::from_fn(|i| v[i])))
    }),
    function("glDrawTexxv", "p", 'v', |c, a| {
        let v = listed(a, 0, 5, X)?;
        done(c.draw_texture(std::array::from_fn(|i| v[i])))
    }),
    function("glDrawTexiv", "p", 'v', |c, a| {
        let v = a.list::<i32>(0, 5)?;
        done(c.draw_texture(std::array::from_fn(|i| v[i] as f32)))
    }),
    function("glDrawTexsv", "p", 'v', |c, a| {
        let v = a.list::<i16>(0, 5)?;
        done(c.draw_texture(std::array::from_fn(|i| f32::from(v[i]))))
    }),
];
