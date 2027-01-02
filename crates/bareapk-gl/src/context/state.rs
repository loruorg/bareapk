//! Settings of the steps after the shaders: tests, blending, masks and the viewport.

use super::convert::{compare, equation, factor, stencil};
use super::{Context, fail};
use crate::api::Gl;
use crate::device::{Blend, Culled, Raster, Rect};
use crate::gl;
use crate::limits;
pub use crate::pixels::outside::Store;

pub struct State {
    pub raster: Raster,
    /// Blending as it is set, also while it is off.
    pub blend: [Blend; limits::DRAW_BUFFERS],
    /// Equations that need a step of their own. They stand in the place of those in `blend`.
    pub advanced: [Option<u8>; limits::DRAW_BUFFERS],
    pub blend_color: [f32; 4],
    pub depth_function: crate::device::Compare,
    pub depth_test: bool,
    pub stencil_test: bool,
    pub stencil: [crate::device::StencilSide; 2],
    pub stencil_reference: [i32; 2],
    pub cull_face: bool,
    pub cull_mode: Culled,
    /// `GL_BLEND_ADVANCED_COHERENT_KHR`. The app can ask for it, and nothing depends on it.
    pub advanced_coherent: bool,
    pub offset_fill: bool,
    /// Colors get the curve of sRGB in pictures that have it.
    pub writes_srgb: bool,
    pub offset: [f32; 3],
    pub scissor_test: bool,
    pub scissor: Rect,
    pub viewport: Rect,
    /// A surface has given its size.
    pub has_viewport: bool,
    pub depth_range: (f32, f32),
    pub clear_color: [f32; 4],
    pub clear_depth: f32,
    pub clear_stencil: i32,
    pub line_width: f32,
    pub sample_coverage: Option<(f32, bool)>,
    pub coverage: (f32, bool),
    pub sample_mask_on: bool,
    pub sample_mask: u32,
    pub sample_shading: bool,
    pub min_sample_shading: f32,
    pub primitive_restart: bool,
    pub dither: bool,
    pub debug: bool,
    pub debug_synchronous: bool,
    pub pack: Store,
    pub unpack: Store,
    pub mipmap_hint: u32,
    pub derivative_hint: u32,
    pub patch_vertices: u32,
    /// What the app says about the place of its shapes. Nothing here needs to know it.
    pub bounding_box: [f32; 8],
}

impl Default for State {
    fn default() -> Self {
        Self {
            raster: Raster::default(),
            blend: [Blend::default(); limits::DRAW_BUFFERS],
            advanced: [None; limits::DRAW_BUFFERS],
            blend_color: [0.0; 4],
            depth_function: crate::device::Compare::Less,
            depth_test: false,
            stencil_test: false,
            stencil: Default::default(),
            stencil_reference: [0; 2],
            cull_face: false,
            cull_mode: Culled::Back,
            advanced_coherent: true,
            offset_fill: false,
            writes_srgb: true,
            offset: [0.0; 3],
            scissor_test: false,
            scissor: Rect::default(),
            viewport: Rect::default(),
            has_viewport: false,
            depth_range: (0.0, 1.0),
            clear_color: [0.0; 4],
            clear_depth: 1.0,
            clear_stencil: 0,
            line_width: 1.0,
            sample_coverage: None,
            coverage: (1.0, false),
            sample_mask_on: false,
            sample_mask: u32::MAX,
            sample_shading: false,
            min_sample_shading: 0.0,
            primitive_restart: false,
            dither: true,
            debug: false,
            debug_synchronous: false,
            pack: Store::default(),
            unpack: Store::default(),
            mipmap_hint: gl::DONT_CARE,
            derivative_hint: gl::DONT_CARE,
            patch_vertices: 3,
            bounding_box: [-1.0, -1.0, -1.0, 1.0, 1.0, 1.0, 1.0, 1.0],
        }
    }
}

impl State {
    /// Brings the settings that depend on switches into the form of the back ends.
    fn refresh(&mut self) {
        self.raster.depth = self.depth_test.then_some(self.depth_function);
        self.raster.stencil = self.stencil_test.then_some(self.stencil);
        self.raster.cull = self.cull_face.then_some(self.cull_mode);
        self.raster.offset = self.offset_fill.then(|| self.offset.map(f32::to_bits));
        for (own, set) in self.raster.blend.iter_mut().zip(&self.blend) {
            if own.is_some() {
                *own = Some(*set);
            }
        }
        let mut mask = u32::MAX;
        if let Some((value, invert)) = self.sample_coverage {
            let count = (value.clamp(0.0, 1.0) * limits::SAMPLES as f32).round() as u32;
            let bits = (1u32 << count) - 1;
            mask = if invert { !bits } else { bits };
        }
        if self.sample_mask_on {
            mask &= self.sample_mask;
        }
        self.raster.sample_mask = mask;
        self.raster.each_sample =
            self.sample_shading && self.min_sample_shading * limits::SAMPLES as f32 > 1.0;
    }
}

fn unit(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

impl Context {
    /// `glEnable` and `glDisable`.
    pub(crate) fn switch(&mut self, what: u32, on: bool) -> Gl<()> {
        if self.version < 20 && self.fixed_switch(what, on)? {
            return Ok(());
        }
        let s = &mut self.state;
        match what {
            gl::BLEND => {
                for (own, set) in s.raster.blend.iter_mut().zip(&s.blend) {
                    *own = on.then_some(*set);
                }
            }
            gl::CULL_FACE => s.cull_face = on,
            gl::DEPTH_TEST => s.depth_test = on,
            gl::DITHER => s.dither = on,
            gl::POLYGON_OFFSET_FILL => s.offset_fill = on,
            gl::FRAMEBUFFER_SRGB_EXT => s.writes_srgb = on,
            gl::SAMPLE_ALPHA_TO_COVERAGE => s.raster.alpha_to_coverage = on,
            gl::SAMPLE_COVERAGE => s.sample_coverage = on.then_some(s.coverage),
            gl::SCISSOR_TEST => s.scissor_test = on,
            gl::STENCIL_TEST => s.stencil_test = on,
            gl::PRIMITIVE_RESTART_FIXED_INDEX if self.version >= 30 => s.primitive_restart = on,
            gl::RASTERIZER_DISCARD if self.version >= 30 => s.raster.discard = on,
            gl::SAMPLE_MASK if self.version >= 31 => s.sample_mask_on = on,
            gl::SAMPLE_SHADING if self.version >= 32 => s.sample_shading = on,
            // Draws that lie over each other are always in their order.
            gl::BLEND_ADVANCED_COHERENT_KHR => s.advanced_coherent = on,
            gl::DEBUG_OUTPUT if self.version >= 30 => s.debug = on,
            gl::DEBUG_OUTPUT_SYNCHRONOUS if self.version >= 30 => s.debug_synchronous = on,
            _ => return fail(gl::INVALID_ENUM),
        }
        s.refresh();
        Ok(())
    }

    pub(crate) fn is_enabled(&self, what: u32) -> Gl<bool> {
        if self.version < 20
            && let Some(on) = self.fixed_is_enabled(what)
        {
            return Ok(on);
        }
        let s = &self.state;
        Ok(match what {
            gl::BLEND => s.raster.blend[0].is_some(),
            gl::CULL_FACE => s.cull_face,
            gl::DEPTH_TEST => s.depth_test,
            gl::DITHER => s.dither,
            gl::POLYGON_OFFSET_FILL => s.offset_fill,
            gl::FRAMEBUFFER_SRGB_EXT => s.writes_srgb,
            gl::SAMPLE_ALPHA_TO_COVERAGE => s.raster.alpha_to_coverage,
            gl::SAMPLE_COVERAGE => s.sample_coverage.is_some(),
            gl::SCISSOR_TEST => s.scissor_test,
            gl::STENCIL_TEST => s.stencil_test,
            gl::PRIMITIVE_RESTART_FIXED_INDEX if self.version >= 30 => s.primitive_restart,
            gl::RASTERIZER_DISCARD if self.version >= 30 => s.raster.discard,
            gl::SAMPLE_MASK if self.version >= 31 => s.sample_mask_on,
            gl::SAMPLE_SHADING if self.version >= 32 => s.sample_shading,
            gl::BLEND_ADVANCED_COHERENT_KHR => s.advanced_coherent,
            gl::DEBUG_OUTPUT if self.version >= 30 => s.debug,
            gl::DEBUG_OUTPUT_SYNCHRONOUS if self.version >= 30 => s.debug_synchronous,
            _ => return fail(gl::INVALID_ENUM),
        })
    }

    /// Colors that a call changes: all of them, or one.
    fn colors(index: Option<u32>) -> Gl<std::ops::Range<usize>> {
        match index.map(|i| i as usize) {
            None => Ok(0..limits::DRAW_BUFFERS),
            Some(i) if i < limits::DRAW_BUFFERS => Ok(i..i + 1),
            Some(_) => fail(gl::INVALID_VALUE),
        }
    }

    pub(crate) fn switch_indexed(&mut self, what: u32, index: u32, on: bool) -> Gl<()> {
        if what != gl::BLEND {
            return fail(gl::INVALID_ENUM);
        }
        let range = Self::colors(Some(index))?;
        self.state.raster.blend[range.start] = on.then_some(self.state.blend[range.start]);
        Ok(())
    }

    pub(crate) fn is_enabled_indexed(&self, what: u32, index: u32) -> Gl<bool> {
        if what != gl::BLEND {
            return fail(gl::INVALID_ENUM);
        }
        Ok(self.state.raster.blend[Self::colors(Some(index))?.start].is_some())
    }

    /// The four factors are for color and alpha of the new pixel, then of the old one.
    pub(crate) fn blend_function(&mut self, index: Option<u32>, factors: [u32; 4]) -> Gl<()> {
        let [source, target, source_alpha, target_alpha] = factors;
        let source = [factor(source)?, factor(source_alpha)?];
        let target = [factor(target)?, factor(target_alpha)?];
        for i in Self::colors(index)? {
            (self.state.blend[i].source, self.state.blend[i].target) = (source, target);
        }
        self.state.refresh();
        Ok(())
    }

    pub(crate) fn blend_equation(&mut self, index: Option<u32>, color: u32, alpha: u32) -> Gl<()> {
        let equation = [equation(color)?, equation(alpha)?];
        for i in Self::colors(index)? {
            self.state.blend[i].equation = equation;
            self.state.advanced[i] = None;
        }
        self.state.refresh();
        Ok(())
    }

    /// `glBlendEquation`: one equation for all of a color.
    pub(crate) fn whole_blend_equation(&mut self, index: Option<u32>, equation: u32) -> Gl<()> {
        match super::convert::advanced(equation).filter(|_| self.version >= 32) {
            Some(own) => self.state.advanced[Self::colors(index)?].fill(Some(own)),
            None => self.blend_equation(index, equation, equation)?,
        }
        Ok(())
    }

    /// What `glGet...` says about the equation of a color.
    pub(crate) fn blend_equation_name(&self, index: usize, part: usize) -> u32 {
        match self.state.advanced[index] {
            Some(own) => super::convert::advanced_name(own),
            None => super::convert::equation_name(self.state.blend[index].equation[part]),
        }
    }

    pub(crate) fn set_sample_shading(&mut self, least: f32) {
        self.state.min_sample_shading = least.clamp(0.0, 1.0);
        self.state.refresh();
    }

    pub(crate) fn color_mask(&mut self, index: Option<u32>, parts: [bool; 4]) -> Gl<()> {
        let mask = parts.iter().enumerate().map(|(i, on)| u8::from(*on) << i).sum();
        self.state.raster.color_mask[Self::colors(index)?].fill(mask);
        Ok(())
    }

    pub(crate) fn depth_function(&mut self, function: u32) -> Gl<()> {
        self.state.depth_function = compare(function)?;
        self.state.refresh();
        Ok(())
    }

    pub(crate) fn depth_mask(&mut self, on: bool) {
        self.state.raster.depth_write = on;
    }

    pub(crate) fn cull_face(&mut self, mode: u32) -> Gl<()> {
        self.state.cull_mode = match mode {
            gl::FRONT => Culled::Front,
            gl::BACK => Culled::Back,
            gl::FRONT_AND_BACK => Culled::Both,
            _ => return fail(gl::INVALID_ENUM),
        };
        self.state.refresh();
        Ok(())
    }

    pub(crate) fn front_face(&mut self, mode: u32) -> Gl<()> {
        self.state.raster.clockwise = match mode {
            gl::CW => true,
            gl::CCW => false,
            _ => return fail(gl::INVALID_ENUM),
        };
        Ok(())
    }

    /// `most` is how far the two may go together, and 0 is no limit.
    pub(crate) fn polygon_offset(&mut self, factor: f32, units: f32, most: f32) {
        self.state.offset = [factor, units, if most.is_nan() { 0.0 } else { most }];
        self.state.refresh();
    }

    fn sides(face: u32) -> Gl<std::ops::Range<usize>> {
        match face {
            gl::FRONT => Ok(0..1),
            gl::BACK => Ok(1..2),
            gl::FRONT_AND_BACK => Ok(0..2),
            _ => fail(gl::INVALID_ENUM),
        }
    }

    pub(crate) fn stencil_function(&mut self, face: u32, function: u32, reference: i32, mask: u32) -> Gl<()> {
        let function = compare(function)?;
        for i in Self::sides(face)? {
            self.state.stencil[i].compare = function;
            self.state.stencil[i].read_mask = mask as u8;
            self.state.stencil_reference[i] = reference.clamp(0, 255);
        }
        self.state.refresh();
        Ok(())
    }

    pub(crate) fn stencil_mask(&mut self, face: u32, mask: u32) -> Gl<()> {
        for i in Self::sides(face)? {
            self.state.stencil[i].write_mask = mask as u8;
        }
        self.state.refresh();
        Ok(())
    }

    pub(crate) fn stencil_operation(&mut self, face: u32, fail_: u32, depth_fail: u32, pass: u32) -> Gl<()> {
        let (fail_, depth_fail, pass) = (stencil(fail_)?, stencil(depth_fail)?, stencil(pass)?);
        for i in Self::sides(face)? {
            let side = &mut self.state.stencil[i];
            (side.fail, side.depth_fail, side.pass) = (fail_, depth_fail, pass);
        }
        self.state.refresh();
        Ok(())
    }

    pub(crate) fn set_scissor(&mut self, r: Rect) -> Gl<()> {
        if r.width < 0 || r.height < 0 {
            return fail(gl::INVALID_VALUE);
        }
        self.state.scissor = r;
        Ok(())
    }

    pub(crate) fn set_viewport(&mut self, r: Rect) -> Gl<()> {
        if r.width < 0 || r.height < 0 {
            return fail(gl::INVALID_VALUE);
        }
        let most = self.most_pixels() as i32;
        self.state.viewport = Rect { width: r.width.min(most), height: r.height.min(most), ..r };
        self.state.has_viewport = true;
        Ok(())
    }

    pub(crate) fn set_depth_range(&mut self, near: f32, far: f32) {
        self.state.depth_range = (unit(near), unit(far));
    }

    pub(crate) fn set_line_width(&mut self, width: f32) -> Gl<()> {
        // A number that is none fails, too.
        if width.is_nan() || width <= 0.0 {
            return fail(gl::INVALID_VALUE);
        }
        self.state.line_width = width;
        Ok(())
    }

    pub(crate) fn set_sample_coverage(&mut self, value: f32, invert: bool) {
        self.state.coverage = (unit(value), invert);
        if self.state.sample_coverage.is_some() {
            self.state.sample_coverage = Some(self.state.coverage);
        }
        self.state.refresh();
    }

    pub(crate) fn set_sample_mask(&mut self, index: u32, mask: u32) -> Gl<()> {
        if index != 0 {
            return fail(gl::INVALID_VALUE);
        }
        self.state.sample_mask = mask;
        self.state.refresh();
        Ok(())
    }

    pub(crate) fn pixel_store(&mut self, what: u32, value: i32) -> Gl<()> {
        let v = super::positive(value)?;
        let s = &mut self.state;
        let v30 = self.version >= 30;
        let place = match what {
            gl::PACK_ALIGNMENT | gl::UNPACK_ALIGNMENT => {
                if !matches!(v, 1 | 2 | 4 | 8) {
                    return fail(gl::INVALID_VALUE);
                }
                let store = if what == gl::PACK_ALIGNMENT { &mut s.pack } else { &mut s.unpack };
                &mut store.alignment
            }
            gl::PACK_ROW_LENGTH if v30 => &mut s.pack.row_length,
            gl::PACK_SKIP_PIXELS if v30 => &mut s.pack.skip_pixels,
            gl::PACK_SKIP_ROWS if v30 => &mut s.pack.skip_rows,
            // Version 2.0 has these from an extension.
            gl::UNPACK_ROW_LENGTH if self.version >= 20 => &mut s.unpack.row_length,
            gl::UNPACK_SKIP_PIXELS if self.version >= 20 => &mut s.unpack.skip_pixels,
            gl::UNPACK_SKIP_ROWS if self.version >= 20 => &mut s.unpack.skip_rows,
            gl::UNPACK_IMAGE_HEIGHT if v30 => &mut s.unpack.image_height,
            gl::UNPACK_SKIP_IMAGES if v30 => &mut s.unpack.skip_images,
            _ => return fail(gl::INVALID_ENUM),
        };
        *place = v;
        Ok(())
    }

    pub(crate) fn hint(&mut self, what: u32, mode: u32) -> Gl<()> {
        if !matches!(mode, gl::FASTEST | gl::NICEST | gl::DONT_CARE) {
            return fail(gl::INVALID_ENUM);
        }
        match what {
            gl::GENERATE_MIPMAP_HINT => self.state.mipmap_hint = mode,
            gl::FRAGMENT_SHADER_DERIVATIVE_HINT if self.version >= 20 => self.state.derivative_hint = mode,
            gl::PERSPECTIVE_CORRECTION_HINT | gl::POINT_SMOOTH_HINT | gl::LINE_SMOOTH_HINT | gl::FOG_HINT
                if self.version < 20 => {}
            _ => return fail(gl::INVALID_ENUM),
        }
        Ok(())
    }
}
