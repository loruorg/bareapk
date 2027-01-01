//! `glClear`, `glReadPixels` and `glBlitFramebuffer`.

use std::sync::Arc;

use super::framebuffer::Picture;
use super::images::strides;
use super::{Context, fail, positive};
use crate::api::{Args, Gl, Stop};
use crate::device::{Blit, Clear, Rect, Region, Target};
use crate::gl;
use crate::pixels::convert::{self, Outside};
use crate::pixels::format::{Class, Format};

fn format_of(target: &Target, color: usize) -> Option<Format> {
    target.colors.get(color)?.as_ref().map(|a| a.texture.description().format)
}

fn class_of(target: &Target, color: usize) -> Option<Class> {
    format_of(target, color).map(Format::class)
}

impl Context {
    /// The part of a target where pixels can change.
    pub(crate) fn drawn_area(&self, target: &Target) -> Rect {
        let all = Rect::new(0, 0, target.width as i32, target.height as i32);
        if self.state.scissor_test { all.intersect(&self.state.scissor) } else { all }
    }

    pub(crate) fn clear(&mut self, mask: u32) -> Gl<()> {
        const ALL: u32 = gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT | gl::STENCIL_BUFFER_BIT;
        if mask & !ALL != 0 {
            return fail(gl::INVALID_VALUE);
        }
        let target = self.draw_target()?;
        if self.state.raster.discard {
            return Ok(());
        }
        let s = &self.state;
        let mut clear = Clear { area: self.drawn_area(&target), ..Clear::default() };
        if mask & gl::COLOR_BUFFER_BIT != 0 {
            for i in 0..target.colors.len().min(8) {
                // Whole numbers have functions of their own.
                if class_of(&target, i) == Some(Class::Float) && s.raster.color_mask[i] != 0 {
                    clear.colors[i] = Some((s.clear_color.map(f32::to_bits), s.raster.color_mask[i]));
                }
            }
        }
        if mask & gl::DEPTH_BUFFER_BIT != 0 && s.raster.depth_write && target.depth.is_some() {
            clear.depth = Some(s.clear_depth);
        }
        if mask & gl::STENCIL_BUFFER_BIT != 0 && target.stencil.is_some() {
            clear.stencil = Some((s.clear_stencil as u8, s.stencil[0].write_mask));
        }
        self.run_clear(&target, &clear);
        Ok(())
    }

    fn run_clear(&self, target: &Arc<Target>, clear: &Clear) {
        let nothing =
            clear.colors.iter().all(Option::is_none) && clear.depth.is_none() && clear.stencil.is_none();
        if nothing || clear.area.is_empty() {
            return;
        }
        match target.layers() {
            1 => self.device.clear(target, clear),
            layers => (0..layers).for_each(|layer| self.device.clear(&target.layer(layer), clear)),
        }
    }

    /// `glClearBuffer...` with the bits of the numbers.
    pub(crate) fn clear_buffer(&mut self, buffer: u32, index: i32, value: [u32; 4], class: Class) -> Gl<()> {
        let target = self.draw_target()?;
        let mut clear = Clear { area: self.drawn_area(&target), ..Clear::default() };
        match (buffer, class) {
            (gl::COLOR, Class::Float | Class::Int | Class::Uint) => {
                let i = positive(index)? as usize;
                if i >= crate::limits::DRAW_BUFFERS {
                    return fail(gl::INVALID_VALUE);
                }
                if class_of(&target, i) == Some(class) {
                    clear.colors[i] = Some((value, self.state.raster.color_mask[i]));
                }
            }
            (gl::DEPTH, Class::Float) if index == 0 => {
                if self.state.raster.depth_write && target.depth.is_some() {
                    clear.depth = Some(f32::from_bits(value[0]).clamp(0.0, 1.0));
                }
            }
            (gl::STENCIL, Class::Int) if index == 0 => {
                if target.stencil.is_some() {
                    clear.stencil = Some((value[0] as u8, self.state.stencil[0].write_mask));
                }
            }
            (gl::DEPTH_STENCIL, Class::Depth) if index == 0 => {
                if self.state.raster.depth_write && target.depth.is_some() {
                    clear.depth = Some(f32::from_bits(value[0]).clamp(0.0, 1.0));
                }
                if target.stencil.is_some() {
                    clear.stencil = Some((value[1] as u8, self.state.stencil[0].write_mask));
                }
            }
            (gl::DEPTH, Class::Float) | (gl::STENCIL, Class::Int) | (gl::DEPTH_STENCIL, Class::Depth) => {
                return fail(gl::INVALID_VALUE);
            }
            _ => return fail(gl::INVALID_ENUM),
        }
        if !self.state.raster.discard {
            self.run_clear(&target, &clear);
        }
        Ok(())
    }

    /// `limit` is the size of the memory for `glReadnPixels`.
    pub(crate) fn read_pixels(
        &mut self,
        a: &Args<'_>,
        at: usize,
        area: [i32; 4],
        o: Outside,
        limit: Option<i32>,
    ) -> Gl<()> {
        let [x, y, w, h] = area;
        let (width, height) = (positive(w)?, positive(h)?);
        if o.bytes() == 0 || o.format == 0 {
            return fail(gl::INVALID_ENUM);
        }
        let whole = matches!(o.format, gl::RED_INTEGER | gl::RG_INTEGER | gl::RGB_INTEGER | gl::RGBA_INTEGER);
        let known = whole
            || matches!(
                o.format,
                gl::RGBA
                    | gl::RGB
                    | gl::RED
                    | gl::RG
                    | gl::BGRA_EXT
                    | gl::ALPHA
                    | gl::LUMINANCE
                    | gl::LUMINANCE_ALPHA
            );
        if !known {
            return if matches!(o.format, gl::DEPTH_COMPONENT | gl::DEPTH_STENCIL | gl::STENCIL_INDEX) {
                fail(gl::INVALID_OPERATION)
            } else {
                fail(gl::INVALID_ENUM)
            };
        }
        let fits = match o.ty {
            gl::UNSIGNED_SHORT_5_6_5 => o.format == gl::RGB,
            // Colors with a point come as floats or bytes.
            gl::INT | gl::UNSIGNED_INT => whole,
            gl::UNSIGNED_SHORT_4_4_4_4 | gl::UNSIGNED_SHORT_5_5_5_1 => {
                matches!(o.format, gl::RGBA | gl::BGRA_EXT)
            }
            _ => true,
        };
        let source = self.read_picture()?;
        let class = source.internal.format.class();
        let float = matches!(o.ty, gl::FLOAT | gl::HALF_FLOAT) && self.version >= 30;
        if !fits
            || whole != matches!(class, Class::Int | Class::Uint)
            || (float && !source.internal.is_float())
        {
            return fail(gl::INVALID_OPERATION);
        }
        let s = self.state.pack;
        let (row, _) = strides(&s, o, width, height);
        let line = width as usize * o.bytes();
        let start = s.skip_rows as usize * row + s.skip_pixels as usize * o.bytes();
        let needed = if width == 0 || height == 0 { 0 } else { start + (height as usize - 1) * row + line };
        if limit.is_some_and(|l| (l.max(0) as usize) < needed) {
            return fail(gl::INVALID_OPERATION);
        }
        // Pixels outside of the picture leave the memory as it is.
        let part =
            Rect::new(x, y, w, h).intersect(&Rect::new(0, 0, source.width as i32, source.height as i32));
        let pixels = if part.is_empty() { Vec::new() } else { self.pixels_of(&source, part, o) };
        let line = part.width as usize * o.bytes();
        let place =
            |n: usize| start + (part.y - y) as usize * row + n * row + (part.x - x) as usize * o.bytes();
        if let Some(buffer) = self.buffers.pack.object.clone() {
            let offset = a.address(at) as usize;
            let mut own = buffer.data.write();
            let end = offset.checked_add(needed).filter(|end| *end <= own.len());
            if end.is_none() || !offset.is_multiple_of(o.unit()) || buffer.info.lock().mapped.is_some() {
                return fail(gl::INVALID_OPERATION);
            }
            let to = own.change(offset..offset + needed);
            for (n, from) in pixels.chunks_exact(line.max(1)).enumerate() {
                to[offset + place(n)..][..line].copy_from_slice(from);
            }
            return Ok(());
        }
        if row == line && place(0) == 0 {
            return a.put_bytes(at, 0, &pixels);
        }
        pixels.chunks_exact(line.max(1)).enumerate().try_for_each(|(n, from)| a.put_bytes(at, place(n), from))
    }

    fn pixels_of(&self, source: &Picture, part: Rect, o: Outside) -> Vec<u8> {
        let region = Region {
            level: source.attachment.level,
            at: [part.x as u32, part.y as u32, source.attachment.layer],
            size: [part.width as u32, part.height as u32, 1],
        };
        let texels = source.attachment.texture.read(region);
        let from = part.width as usize * source.internal.format.bytes();
        let to = part.width as usize * o.bytes();
        let mut out = vec![0; to * part.height as usize];
        for (from, to) in texels.chunks_exact(from).zip(out.chunks_exact_mut(to)) {
            convert::row_out(o, &source.internal, from, to);
        }
        out
    }

    pub(crate) fn blit_framebuffer(
        &mut self,
        source: [i32; 4],
        place: [i32; 4],
        mask: u32,
        filter: u32,
    ) -> Gl<()> {
        const ALL: u32 = gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT | gl::STENCIL_BUFFER_BIT;
        if mask & !ALL != 0 {
            return fail(gl::INVALID_VALUE);
        }
        let smooth = match filter {
            gl::NEAREST => false,
            gl::LINEAR => true,
            _ => return fail(gl::INVALID_ENUM),
        };
        if smooth && mask & (gl::DEPTH_BUFFER_BIT | gl::STENCIL_BUFFER_BIT) != 0 {
            return fail(gl::INVALID_OPERATION);
        }
        let (from, color) = self.read_target()?;
        let to = self.draw_target()?;
        if to.samples > 1 {
            return fail(gl::INVALID_OPERATION);
        }
        if from.samples > 1 && source != place {
            // Several samples cannot be scaled.
            return fail(gl::INVALID_OPERATION);
        }
        let mut colors = 0;
        if let (true, Some(color)) = (mask & gl::COLOR_BUFFER_BIT != 0, color) {
            let own = class_of(&from, color);
            for i in 0..to.colors.len() {
                let Some(class) = class_of(&to, i) else { continue };
                let Some(own) = own else { continue };
                if own != class || (smooth && own != Class::Float) {
                    return fail(gl::INVALID_OPERATION);
                }
                // The mean of several samples goes only into the same format.
                if from.samples > 1 && format_of(&from, color) != format_of(&to, i) {
                    return fail(gl::INVALID_OPERATION);
                }
                colors |= 1 << i;
            }
        }
        let same = |a: &Option<crate::device::Attachment>, b: &Option<crate::device::Attachment>| {
            let format = |a: &crate::device::Attachment| a.texture.description().format;
            match (a, b) {
                (Some(a), Some(b)) if format(a) == format(b) => Ok(true),
                (Some(_), Some(_)) => fail(gl::INVALID_OPERATION),
                _ => Ok(false),
            }
        };
        let depth = mask & gl::DEPTH_BUFFER_BIT != 0 && same(&from.depth, &to.depth)?;
        let stencil = mask & gl::STENCIL_BUFFER_BIT != 0 && same(&from.stencil, &to.stencil)?;
        let one = |a: &crate::device::Attachment, b: &crate::device::Attachment| {
            Arc::ptr_eq(&a.texture, &b.texture) && (a.level, a.layer) == (b.level, b.layer)
        };
        let shared = |a: &Option<_>, b: &Option<_>| matches!((a, b), (Some(a), Some(b)) if one(a, b));
        let mut pairs = from.colors.iter().flatten().zip(to.colors.iter().flatten());
        if (colors != 0 && pairs.any(|(a, b)| one(a, b)))
            || (depth && shared(&from.depth, &to.depth))
            || (stencil && shared(&from.stencil, &to.stencil))
        {
            return fail(gl::INVALID_OPERATION);
        }
        if colors == 0 && !depth && !stencil {
            return Ok(());
        }
        let scissor = self.drawn_area(&to);
        let color = color.unwrap_or(0);
        let (from, to) = (&*from, &*to);
        self.device.blit(&Blit { from, color, to, source, place, scissor, colors, depth, stencil, smooth });
        Ok(())
    }

    /// The format and the type that `glReadPixels` has without a conversion.
    pub(crate) fn natural_pixels(&mut self) -> Gl<(u32, u32)> {
        let (target, color) = self.read_target()?;
        let format =
            color.and_then(|c| target.colors.get(c)?.as_ref().map(|a| a.texture.description().format));
        let format = format.ok_or(Stop::Error(gl::INVALID_OPERATION))?;
        Ok(match format.class() {
            Class::Int => (gl::RGBA_INTEGER, gl::INT),
            Class::Uint => (gl::RGBA_INTEGER, gl::UNSIGNED_INT),
            _ if format.bytes() > format.components() && format != Format::Rgb10a2 => (gl::RGBA, gl::FLOAT),
            _ => (gl::RGBA, gl::UNSIGNED_BYTE),
        })
    }
}
