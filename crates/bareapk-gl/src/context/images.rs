//! `glTexImage2D` and all other ways to fill a texture.

use std::sync::Arc;

use super::storage::{converted, stored_format};
use super::texture::{Content, Level, Texture};
use super::{Context, fail, positive};
use crate::api::{Args, Gl, Stop};
use crate::device::{Kind, Region};
use crate::gl;
use crate::limits;
use crate::pixels::convert::{self, Outside};
use crate::pixels::format::{self, Base, Class, Compressed, Format, Internal};
use crate::pixels::unpack;

/// Bytes from one row to the next, and from one picture to the next.
pub fn strides(store: &super::state::Store, o: Outside, width: u32, height: u32) -> (usize, usize) {
    let length = if store.row_length > 0 { store.row_length } else { width } as usize;
    let row = (length * o.bytes()).next_multiple_of(store.alignment as usize);
    let rows = if store.image_height > 0 { store.image_height } else { height } as usize;
    (row, row * rows)
}

/// Checks the words for the pixels of the app.
fn check_words(format: u32, ty: u32, version: u32) -> Gl<()> {
    let format_known = match format {
        gl::RGBA | gl::RGB | gl::LUMINANCE | gl::ALPHA | gl::LUMINANCE_ALPHA | gl::BGRA_EXT => true,
        gl::DEPTH_COMPONENT | gl::DEPTH_STENCIL | gl::SRGB_EXT | gl::SRGB_ALPHA_EXT => true,
        gl::RED | gl::RG => version >= 20,
        gl::RED_INTEGER | gl::RG_INTEGER | gl::RGB_INTEGER | gl::RGBA_INTEGER => version >= 30,
        gl::STENCIL_INDEX => version >= 31,
        _ => false,
    };
    let bytes = Outside { format, ty }.bytes();
    if !format_known || bytes == 0 {
        return fail(gl::INVALID_ENUM);
    }
    Ok(())
}

/// Whether the pixels of the app can become texels of a format.
fn fits(i: &Internal, o: Outside) -> bool {
    use Format as F;
    let whole = matches!(i.format.class(), Class::Int | Class::Uint);
    let format = match i.base {
        Base::Red if whole => gl::RED_INTEGER,
        Base::Red => gl::RED,
        Base::Rg if whole => gl::RG_INTEGER,
        Base::Rg => gl::RG,
        Base::Rgb if whole => gl::RGB_INTEGER,
        Base::Rgb if i.srgb && o.format == gl::SRGB_EXT => gl::SRGB_EXT,
        Base::Rgb => gl::RGB,
        Base::Rgba if whole => gl::RGBA_INTEGER,
        Base::Rgba if i.name == gl::BGRA8_EXT || o.format == gl::BGRA_EXT => gl::BGRA_EXT,
        Base::Rgba if i.srgb && o.format == gl::SRGB_ALPHA_EXT => gl::SRGB_ALPHA_EXT,
        Base::Rgba => gl::RGBA,
        Base::Luminance => gl::LUMINANCE,
        Base::Alpha => gl::ALPHA,
        Base::LuminanceAlpha => gl::LUMINANCE_ALPHA,
        Base::Depth => gl::DEPTH_COMPONENT,
        Base::DepthStencil => gl::DEPTH_STENCIL,
        Base::Stencil => gl::STENCIL_INDEX,
    };
    if o.format != format {
        return false;
    }
    let half = matches!(o.ty, gl::HALF_FLOAT | gl::HALF_FLOAT_OES);
    let ten = o.ty == gl::UNSIGNED_INT_2_10_10_10_REV;
    match i.name {
        gl::RGB565 => matches!(o.ty, gl::UNSIGNED_BYTE | gl::UNSIGNED_SHORT_5_6_5),
        gl::RGBA4 => matches!(o.ty, gl::UNSIGNED_BYTE | gl::UNSIGNED_SHORT_4_4_4_4),
        gl::RGB5_A1 => matches!(o.ty, gl::UNSIGNED_BYTE | gl::UNSIGNED_SHORT_5_5_5_1) || ten,
        gl::DEPTH_COMPONENT16 => matches!(o.ty, gl::UNSIGNED_SHORT | gl::UNSIGNED_INT),
        gl::DEPTH_COMPONENT24 | gl::DEPTH_COMPONENT32_OES => o.ty == gl::UNSIGNED_INT,
        gl::DEPTH_COMPONENT32F => o.ty == gl::FLOAT,
        gl::DEPTH24_STENCIL8 => o.ty == gl::UNSIGNED_INT_24_8,
        gl::DEPTH32F_STENCIL8 => o.ty == gl::FLOAT_32_UNSIGNED_INT_24_8_REV,
        _ => match i.format {
            F::R8 | F::Rg8 | F::Rgba8 | F::Srgba8 | F::Stencil8 => o.ty == gl::UNSIGNED_BYTE,
            F::R8Snorm | F::Rg8Snorm | F::Rgba8Snorm => o.ty == gl::BYTE,
            F::R8Uint | F::Rg8Uint | F::Rgba8Uint => o.ty == gl::UNSIGNED_BYTE,
            F::R8Sint | F::Rg8Sint | F::Rgba8Sint => o.ty == gl::BYTE,
            F::R16Uint | F::Rg16Uint | F::Rgba16Uint => o.ty == gl::UNSIGNED_SHORT,
            F::R16Sint | F::Rg16Sint | F::Rgba16Sint => o.ty == gl::SHORT,
            F::R32Uint | F::Rg32Uint | F::Rgba32Uint => o.ty == gl::UNSIGNED_INT,
            F::R32Sint | F::Rg32Sint | F::Rgba32Sint => o.ty == gl::INT,
            F::R16Float | F::Rg16Float | F::Rgba16Float => half || o.ty == gl::FLOAT,
            F::R32Float | F::Rg32Float | F::Rgba32Float => o.ty == gl::FLOAT,
            F::Rgb10a2 | F::Rgb10a2Uint => ten,
            F::Rg11b10Float => half || matches!(o.ty, gl::FLOAT | gl::UNSIGNED_INT_10F_11F_11F_REV),
            F::Rgb9e5 => half || matches!(o.ty, gl::FLOAT | gl::UNSIGNED_INT_5_9_9_9_REV),
            _ => false,
        },
    }
}

impl Context {
    /// The texture for a target, which can be a side of a cube, and the number of the side.
    pub(crate) fn texture_and_face(&self, target: u32) -> Gl<(Arc<Texture>, usize)> {
        let side = target.wrapping_sub(gl::TEXTURE_CUBE_MAP_POSITIVE_X);
        if side < 6 {
            return Ok((self.texture_at(gl::TEXTURE_CUBE_MAP)?, side as usize));
        }
        if target == gl::TEXTURE_CUBE_MAP {
            return fail(gl::INVALID_ENUM);
        }
        Ok((self.texture_at(target)?, 0))
    }

    /// The format for the words of `glTexImage...`.
    fn wanted_format(&self, internal: u32, o: Outside) -> Gl<Internal> {
        check_words(o.format, o.ty, self.version)?;
        if internal == o.format {
            return format::unsized_format(o.format, o.ty).ok_or(Stop::Error(gl::INVALID_OPERATION));
        }
        // Version 2.0 knows a pair of formats that differ in name only.
        if internal == gl::RGBA && o.format == gl::BGRA_EXT {
            return format::unsized_format(o.format, o.ty).ok_or(Stop::Error(gl::INVALID_OPERATION));
        }
        let old = matches!(
            internal,
            gl::RGBA
                | gl::RGB
                | gl::LUMINANCE
                | gl::ALPHA
                | gl::LUMINANCE_ALPHA
                | gl::DEPTH_COMPONENT
                | gl::DEPTH_STENCIL
        );
        if old {
            return fail(gl::INVALID_OPERATION);
        }
        let found = format::find(internal).filter(|i| !matches!(i.format, Format::Compressed(_)));
        let i = found.ok_or(Stop::Error(gl::INVALID_VALUE))?;
        if fits(&i, o) { Ok(i) } else { fail(gl::INVALID_OPERATION) }
    }

    /// Checks the size of a level.
    pub(super) fn check_size(&self, target: u32, kind: Kind, level: u32, size: [i32; 3]) -> Gl<[u32; 3]> {
        let [w, h, d] = [positive(size[0])?, positive(size[1])?, positive(size[2])?];
        let most = if kind == Kind::D3 { limits::TEXTURE_3D_SIZE } else { limits::TEXTURE_SIZE } as u32;
        let deepest = match kind {
            Kind::D3 => most >> level.min(31),
            Kind::D2Array | Kind::CubeArray => limits::TEXTURE_LAYERS as u32,
            _ => 1,
        };
        let largest = most >> level.min(31);
        if level > most.ilog2() || w > largest || h > largest || d > deepest.max(1) {
            return fail(gl::INVALID_VALUE);
        }
        let cube = (gl::TEXTURE_CUBE_MAP_POSITIVE_X..gl::TEXTURE_CUBE_MAP_POSITIVE_X + 6).contains(&target)
            || matches!(kind, Kind::Cube | Kind::CubeArray);
        if cube && (w != h || (kind == Kind::CubeArray && d % 6 != 0)) {
            return fail(gl::INVALID_VALUE);
        }
        Ok([w, h, d])
    }

    /// Reads pixels of the app and makes texels of them. None when the app gives no pixels.
    fn unpack(
        &self,
        a: &Args<'_>,
        at: usize,
        o: Outside,
        i: &Internal,
        size: [u32; 3],
    ) -> Gl<Option<Vec<u8>>> {
        let s = self.state.unpack;
        let [w, h, d] = size.map(|v| v as usize);
        let (row, picture) = strides(&s, o, size[0], size[1]);
        let line = w * o.bytes();
        let start = s.skip_images as usize * picture
            + s.skip_rows as usize * row
            + s.skip_pixels as usize * o.bytes();
        let empty = w == 0 || h == 0 || d == 0;
        let needed = if empty { 0 } else { start + (d - 1) * picture + (h - 1) * row + line };
        let from_buffer;
        let data: &[u8] = if let Some(buffer) = &self.buffers.unpack.object {
            if buffer.info.lock().mapped.is_some() || !(a.address(at) as usize).is_multiple_of(o.unit()) {
                return fail(gl::INVALID_OPERATION);
            }
            self.bring_back(&buffer.data);
            from_buffer = buffer.data.read();
            let offset = a.address(at) as usize;
            let end = offset.checked_add(needed).filter(|end| *end <= from_buffer.len());
            let Some(end) = end else { return fail(gl::INVALID_OPERATION) };
            &from_buffer.bytes()[offset..end]
        } else if a.is_null(at) {
            return Ok(None);
        } else {
            a.bytes(at, needed)?
        };
        let texel = i.format.bytes();
        let mut out = vec![0; w * h * d * texel];
        if !empty {
            for (n, to) in out.chunks_exact_mut(w * texel).enumerate() {
                let from = start + n / h * picture + n % h * row;
                convert::row_in(o, i, &data[from..from + line], to);
            }
        }
        Ok(Some(out))
    }

    /// `glTexImage2D` and `glTexImage3D`. `a` has the pixels at the place `at`.
    #[allow(clippy::too_many_arguments)] // They are those of OpenGL.
    pub(crate) fn texture_image(
        &mut self,
        a: &Args<'_>,
        at: usize,
        target: u32,
        level: i32,
        internal: u32,
        size: [i32; 3],
        border: i32,
        o: Outside,
    ) -> Gl<()> {
        let (texture, face) = self.texture_and_face(target)?;
        let shape = texture.shape();
        if shape.external || shape.multisample || target == gl::TEXTURE_BUFFER {
            return fail(gl::INVALID_ENUM);
        }
        let level = positive(level)?;
        let size = self.check_size(target, shape.kind, level, size)?;
        if border != 0 {
            return fail(gl::INVALID_VALUE);
        }
        let i = self.wanted_format(internal, o)?;
        if matches!(i.base, Base::Depth | Base::DepthStencil) && shape.kind == Kind::D3 {
            return fail(gl::INVALID_OPERATION);
        }
        if texture.content.lock().immutable > 0 {
            return fail(gl::INVALID_OPERATION);
        }
        let data = self.unpack(a, at, o, &i, size)?;
        self.set_level(&texture, face, level, Level { internal: i, size, samples: 1, data });
        if level == 0 && texture.content.lock().automatic_levels {
            self.generate_levels(target)?;
        }
        Ok(())
    }

    /// Gives a texture a new level.
    fn set_level(&self, texture: &Arc<Texture>, face: usize, level: u32, mut new: Level) {
        let mut own = texture.content.lock();
        let kind = texture.shape().kind;
        let fits = own.store.as_ref().is_some_and(|s| own.fits_store(&**s, level, &new, &*self.device, kind));
        if let (true, Some(store), Some(data)) = (fits, own.store.clone(), &new.data) {
            let region = Region { level, at: [0, 0, face as u32], size: new.size };
            if !new.size.contains(&0) {
                store.write(region, data);
            }
            new.data = None;
        }
        let list = &mut own.levels[face];
        if list.len() <= level as usize {
            list.resize(level as usize + 1, None);
        }
        list[level as usize] = Some(new);
        own.revision += 1;
    }

    /// Finds the level that `glTexSubImage...` changes, and checks the box.
    fn part_of_level(
        own: &Content,
        kind: Kind,
        face: usize,
        level: i32,
        at: [i32; 3],
        size: [i32; 3],
    ) -> Gl<(Region, Internal)> {
        let level = positive(level)?;
        let most = if kind == Kind::D3 { limits::TEXTURE_3D_SIZE } else { limits::TEXTURE_SIZE };
        if level > most.ilog2() {
            return fail(gl::INVALID_VALUE);
        }
        let (at, size) = (
            [positive(at[0])?, positive(at[1])?, positive(at[2])?],
            [positive(size[0])?, positive(size[1])?, positive(size[2])?],
        );
        let Some(known) = own.level(face, level) else { return fail(gl::INVALID_OPERATION) };
        if (0..3).any(|i| at[i].saturating_add(size[i]) > known.size[i]) {
            return fail(gl::INVALID_VALUE);
        }
        Ok((Region { level, at, size }, known.internal))
    }

    #[allow(clippy::too_many_arguments)] // They are those of OpenGL.
    pub(crate) fn texture_sub_image(
        &mut self,
        a: &Args<'_>,
        at: usize,
        target: u32,
        level: i32,
        place: [i32; 3],
        size: [i32; 3],
        o: Outside,
    ) -> Gl<()> {
        let (texture, face) = self.texture_and_face(target)?;
        let shape = texture.shape();
        if shape.external || shape.multisample {
            return fail(gl::INVALID_ENUM);
        }
        check_words(o.format, o.ty, self.version)?;
        let (region, i) = Self::part_of_level(&texture.content.lock(), shape.kind, face, level, place, size)?;
        if matches!(i.format, Format::Compressed(_)) || !(fits(&i, o) || self.is_loose(&i, o)) {
            return fail(gl::INVALID_OPERATION);
        }
        if let Some(data) = self.unpack(a, at, o, &i, region.size)? {
            self.write_part(&texture, face, region, &data)?;
        }
        if level == 0 && texture.content.lock().automatic_levels {
            self.generate_levels(target)?;
        }
        Ok(())
    }

    /// Whether the pixels fit a texture whose format came from other pixels, as version 2.0 allows.
    fn is_loose(&self, i: &Internal, o: Outside) -> bool {
        format::unsized_format(o.format, o.ty).is_some_and(|own| own.base == i.base && own.format == i.format)
    }

    fn write_part(&self, texture: &Arc<Texture>, face: usize, region: Region, data: &[u8]) -> Gl<()> {
        if region.size.contains(&0) {
            return Ok(());
        }
        let store = self.prepare(texture).ok_or(Stop::Error(gl::OUT_OF_MEMORY))?;
        let mut region = region;
        region.at[2] += face as u32;
        store.write(region, data);
        Ok(())
    }

    fn compressed_format(&self, name: u32) -> Gl<(Internal, Compressed)> {
        let found = format::find(name).and_then(|i| match i.format {
            Format::Compressed(c) => Some((i, c)),
            _ => None,
        });
        found.ok_or(Stop::Error(gl::INVALID_ENUM))
    }

    /// Blocks of the app, as they are or as texels.
    fn blocks(
        &self,
        a: &Args<'_>,
        at: usize,
        (i, c): (Internal, Compressed),
        kind: Kind,
        size: [u32; 3],
        given: i32,
    ) -> Gl<Vec<u8>> {
        let [w, h, d] = size.map(|v| v as usize);
        let picture = c.size(w, h);
        if positive(given)? as usize != picture * d {
            return fail(gl::INVALID_VALUE);
        }
        let from_buffer;
        let data: &[u8] = if let Some(buffer) = &self.buffers.unpack.object {
            if buffer.info.lock().mapped.is_some() {
                return fail(gl::INVALID_OPERATION);
            }
            self.bring_back(&buffer.data);
            from_buffer = buffer.data.read();
            let offset = a.address(at) as usize;
            let end = offset.checked_add(picture * d).filter(|end| *end <= from_buffer.len());
            let Some(end) = end else { return fail(gl::INVALID_OPERATION) };
            &from_buffer.bytes()[offset..end]
        } else {
            a.bytes(at, picture * d)?
        };
        Ok(if self.device.keeps(c, kind) { data.to_vec() } else { unpacked((i, c), size, data) })
    }

    #[allow(clippy::too_many_arguments)] // They are those of OpenGL.
    pub(crate) fn compressed_image(
        &mut self,
        a: &Args<'_>,
        at: usize,
        target: u32,
        level: i32,
        internal: u32,
        size: [i32; 3],
        border: i32,
        bytes: i32,
    ) -> Gl<()> {
        let (texture, face) = self.texture_and_face(target)?;
        let shape = texture.shape();
        if shape.external || shape.multisample {
            return fail(gl::INVALID_ENUM);
        }
        let format = self.compressed_format(internal)?;
        let level = positive(level)?;
        let size = self.check_size(target, shape.kind, level, size)?;
        if border != 0 {
            return fail(gl::INVALID_VALUE);
        }
        let flat = !matches!(format.1, Compressed::Astc(..));
        if (shape.kind == Kind::D3 && flat) || texture.content.lock().immutable > 0 {
            return fail(gl::INVALID_OPERATION);
        }
        let [width, height, depth] = size.map(|v| v as usize);
        if positive(bytes)? as usize != format.1.size(width, height) * depth {
            return fail(gl::INVALID_VALUE);
        }
        // Without texels the picture is there, and its colors have no meaning.
        let data = if a.is_null(at) && self.buffers.unpack.object.is_none() {
            None
        } else {
            Some(self.blocks(a, at, format, shape.kind, size, bytes)?)
        };
        let new = Level { internal: format.0, size, samples: 1, data };
        self.set_level(&texture, face, level, new);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)] // They are those of OpenGL.
    pub(crate) fn compressed_sub_image(
        &mut self,
        a: &Args<'_>,
        at: usize,
        target: u32,
        level: i32,
        place: [i32; 3],
        size: [i32; 3],
        format: u32,
        bytes: i32,
    ) -> Gl<()> {
        let (texture, face) = self.texture_and_face(target)?;
        let format = self.compressed_format(format)?;
        let (region, i, whole) = {
            let own = texture.content.lock();
            let (region, i) = Self::part_of_level(&own, texture.shape().kind, face, level, place, size)?;
            (region, i, own.level(face, region.level).map_or([0; 3], |l| l.size))
        };
        let [width, height, depth] = region.size.map(|v| v as usize);
        if positive(bytes)? as usize != format.1.size(width, height) * depth {
            return fail(gl::INVALID_VALUE);
        }
        if i.name != format.0.name {
            return fail(gl::INVALID_OPERATION);
        }
        let (w, h, _) = format.1.block();
        // A part has whole blocks, or it ends where the picture ends.
        let good = |i: usize, block: usize| {
            (region.at[i] as usize).is_multiple_of(block)
                && ((region.size[i] as usize).is_multiple_of(block)
                    || region.at[i] + region.size[i] == whole[i])
        };
        if !good(0, w) || !good(1, h) {
            return fail(gl::INVALID_OPERATION);
        }
        let data = self.blocks(a, at, format, texture.shape().kind, region.size, bytes)?;
        self.write_part(&texture, face, region, &data)
    }

    /// `glTexStorage2D`, `glTexStorage3D` and those for several samples.
    pub(crate) fn texture_storage(
        &mut self,
        target: u32,
        levels: i32,
        internal: u32,
        size: [i32; 3],
        samples: i32,
        fixed_places: bool,
    ) -> Gl<()> {
        let place = self.target_index(target)?;
        let texture = self.textures.texture(self.textures.active, place).clone();
        let shape = texture.shape();
        if shape.external || target == gl::TEXTURE_BUFFER {
            return fail(gl::INVALID_ENUM);
        }
        if levels < 1 || samples < 1 || size.iter().any(|v| *v < 1) {
            return fail(gl::INVALID_VALUE);
        }
        let i = format::find(internal).ok_or(Stop::Error(gl::INVALID_ENUM))?;
        let size = self.check_size(target, shape.kind, 0, size)?;
        if shape.multisample && samples as usize > limits::SAMPLES {
            return fail(gl::INVALID_OPERATION);
        }
        let flat = matches!(i.format, Format::Compressed(c) if !matches!(c, Compressed::Astc(..)));
        let levels = levels as u32;
        let own_name = self.textures.units[self.textures.active][place].name;
        let depth = matches!(i.base, Base::Depth | Base::DepthStencil);
        if levels > Content::full_chain(size, shape.kind)
            || (shape.kind == Kind::D3 && (flat || depth))
            || own_name == 0
            || texture.content.lock().immutable > 0
            || (shape.multisample && !i.renderable)
        {
            return fail(gl::INVALID_OPERATION);
        }
        // One to three samples become four.
        let samples = if shape.multisample { limits::SAMPLES as u32 } else { 1 };
        let faces = if shape.kind == Kind::Cube { 6 } else { 1 };
        {
            let mut own = texture.content.lock();
            own.levels = Default::default();
            own.store = None;
            own.immutable = levels;
            own.fixed_places = fixed_places;
            for list in &mut own.levels[..faces] {
                *list = (0..levels)
                    .map(|l| {
                        let half = |v: u32| (v >> l).max(1);
                        let depth = if shape.kind == Kind::D3 { half(size[2]) } else { size[2] };
                        let size = [half(size[0]), half(size[1]), depth];
                        Some(Level { internal: i, size, samples, data: None })
                    })
                    .collect();
            }
            own.revision += 1;
        }
        if self.prepare(&texture).is_none() {
            return fail(gl::OUT_OF_MEMORY);
        }
        Ok(())
    }

    pub(crate) fn generate_levels(&mut self, target: u32) -> Gl<()> {
        let texture = self.texture_at(target)?;
        let shape = texture.shape();
        if shape.multisample || shape.external || target == gl::TEXTURE_BUFFER {
            return fail(gl::INVALID_ENUM);
        }
        let faces = if shape.kind == Kind::Cube { 6 } else { 1 };
        let (base, last) = {
            let mut own = texture.content.lock();
            let base = if own.immutable > 0 { own.base_level.min(own.immutable - 1) } else { own.base_level };
            let Some(first) = own.level(0, base).cloned() else { return fail(gl::INVALID_OPERATION) };
            let same =
                |f| own.level(f, base).is_some_and(|l| l.size == first.size && l.internal == first.internal);
            let i = first.internal;
            let blocks = matches!(i.format, Format::Compressed(_));
            if !(0..faces).all(same) || blocks || i.format.class() != Class::Float || first.size.contains(&0)
            {
                return fail(gl::INVALID_OPERATION);
            }
            let chain = Content::full_chain(first.size, shape.kind);
            let mut last = (base + chain - 1).min(own.max_level.max(base));
            if own.immutable > 0 {
                last = last.min(own.immutable - 1);
            }
            for list in &mut own.levels[..faces] {
                if list.len() <= last as usize {
                    list.resize(last as usize + 1, None);
                }
                for l in base + 1..=last {
                    let half = |v: u32| (v >> (l - base)).max(1);
                    let depth = if shape.kind == Kind::D3 { half(first.size[2]) } else { first.size[2] };
                    let size = [half(first.size[0]), half(first.size[1]), depth];
                    list[l as usize] = Some(Level { internal: i, size, samples: 1, data: None });
                }
            }
            own.revision += 1;
            (base, last)
        };
        let store = self.prepare(&texture).ok_or(Stop::Error(gl::OUT_OF_MEMORY))?;
        if last > base {
            store.make_levels(base, last);
        }
        Ok(())
    }

    /// `glCopyTexImage2D`: a new level from the picture that is read.
    pub(crate) fn copy_texture_image(
        &mut self,
        target: u32,
        level: i32,
        internal: u32,
        [x, y, w, h]: [i32; 4],
        border: i32,
    ) -> Gl<()> {
        let (texture, face) = self.texture_and_face(target)?;
        let shape = texture.shape();
        if shape.external || shape.kind == Kind::D3 || shape.kind == Kind::D2Array {
            return fail(gl::INVALID_ENUM);
        }
        let level = positive(level)?;
        let size = self.check_size(target, shape.kind, level, [w, h, 1])?;
        if border != 0 {
            return fail(gl::INVALID_VALUE);
        }
        let source = self.read_picture()?;
        let from = source.internal;
        let whole = |i: &Internal| i.format.class();
        let to = match internal {
            // The bits of the source decide for the names without a size.
            gl::RGBA | gl::RGB | gl::LUMINANCE | gl::ALPHA | gl::LUMINANCE_ALPHA
                if whole(&from) == Class::Float =>
            {
                let float = matches!(from.format, Format::Rgba16Float | Format::R16Float | Format::Rg16Float);
                let ty = if float { gl::HALF_FLOAT } else { gl::UNSIGNED_BYTE };
                format::unsized_format(internal, ty).ok_or(Stop::Error(gl::INVALID_OPERATION))?
            }
            _ => format::find(internal).ok_or(Stop::Error(gl::INVALID_ENUM))?,
        };
        let lacks = match to.base {
            Base::Red | Base::Luminance => 1,
            Base::Rg => 2,
            Base::Rgb => 3,
            _ => 4,
        };
        let has = match from.base {
            Base::Red => 1,
            Base::Rg => 2,
            Base::Rgb => 3,
            _ => 4,
        };
        if whole(&from) != whole(&to)
            || lacks > has
            || matches!(to.format, Format::Compressed(_) | Format::Rgb9e5)
            || texture.content.lock().immutable > 0
        {
            return fail(gl::INVALID_OPERATION);
        }
        self.set_level(&texture, face, level, Level { internal: to, size, samples: 1, data: None });
        self.copy_into(&texture, face, level, [0, 0, 0], &source, [x, y, w, h])
    }

    /// `glCopyTexSubImage...`
    pub(crate) fn copy_texture_part(
        &mut self,
        target: u32,
        level: i32,
        place: [i32; 3],
        [x, y, w, h]: [i32; 4],
    ) -> Gl<()> {
        let (texture, face) = self.texture_and_face(target)?;
        if texture.shape().external {
            return fail(gl::INVALID_ENUM);
        }
        let (region, i) = Self::part_of_level(
            &texture.content.lock(),
            texture.shape().kind,
            face,
            level,
            place,
            [w, h, 1],
        )?;
        let source = self.read_picture()?;
        if source.internal.format.class() != i.format.class() || matches!(i.format, Format::Compressed(_)) {
            return fail(gl::INVALID_OPERATION);
        }
        self.copy_into(&texture, face, region.level, region.at, &source, [x, y, w, h])
    }

    fn copy_into(
        &self,
        texture: &Arc<Texture>,
        face: usize,
        level: u32,
        place: [u32; 3],
        source: &super::framebuffer::Picture,
        [x, y, w, h]: [i32; 4],
    ) -> Gl<()> {
        // Pixels outside of the source have no meaning, and nothing is copied for them.
        let (left, low) = (x.max(0), y.max(0));
        let right = x.saturating_add(w).min(source.width as i32);
        let top = y.saturating_add(h).min(source.height as i32);
        if right <= left || top <= low {
            self.prepare(texture);
            return Ok(());
        }
        let store = self.prepare(texture).ok_or(Stop::Error(gl::OUT_OF_MEMORY))?;
        let size = [(right - left) as u32, (top - low) as u32, 1];
        let at = [place[0] + (left - x) as u32, place[1] + (low - y) as u32, place[2] + face as u32];
        let to = Region { level, at, size };
        let from = Region {
            level: source.attachment.level,
            at: [left as u32, low as u32, source.attachment.layer],
            size,
        };
        let i = {
            let own = texture.content.lock();
            own.level(face, level).map(|l| l.internal).ok_or(Stop::Error(gl::INVALID_OPERATION))?
        };
        let description = source.attachment.texture.description();
        if description.format == store.description().format && description.samples == 1 {
            store.copy(to, &source.attachment.texture, from);
            return Ok(());
        }
        let pixels = source.attachment.texture.read(from);
        store.write(to, &converted(&source.internal, &i, &pixels));
        Ok(())
    }

    /// `glCopyImageSubData`: copies texels as they are.
    pub(crate) fn copy_image(&mut self, a: &Args<'_>) -> Gl<()> {
        let from = self.side_of_copy(a.u(0), a.u(1), a.i(2))?;
        let to = self.side_of_copy(a.u(6), a.u(7), a.i(8))?;
        let place = |i: usize| -> Gl<[u32; 3]> {
            Ok([positive(a.i(i))?, positive(a.i(i + 1))?, positive(a.i(i + 2))?])
        };
        let (source, target, size) = (place(3)?, place(9)?, place(12)?);
        let (from_block, to_block) = (from.block(), to.block());
        if from_block.2 != to_block.2 || from.store.description().samples != to.store.description().samples {
            return fail(gl::INVALID_OPERATION);
        }
        // One texel of the plain side is one block of the other one.
        let [columns, rows, layers] =
            [size[0].div_ceil(from_block.0), size[1].div_ceil(from_block.1), size[2]];
        let edge = |i: usize, len: u32| {
            if to_block.0 > 1 { len.min(to.size[i].saturating_sub(target[i])) } else { len }
        };
        let new = [edge(0, columns * to_block.0), edge(1, rows * to_block.1), layers];
        if !from.has(source, size) || !to.has(target, new) {
            return fail(gl::INVALID_VALUE);
        }
        if size.contains(&0) {
            return Ok(());
        }
        let at = Region { level: from.level, at: source, size };
        let region = Region { level: to.level, at: target, size: new };
        let (old_format, new_format) = (from.store.description().format, to.store.description().format);
        let is_packed = |side: &SideOfCopy| matches!(side.internal.format, Format::Compressed(_));
        match to.internal.format {
            _ if is_packed(&from) == is_packed(&to) && old_format == new_format => {
                to.store.copy(region, &from.store, at);
            }
            // The blocks of the source are gone when the device cannot use them.
            _ if is_packed(&from) && !matches!(old_format, Format::Compressed(_)) => {
                // Two names of one kind of block differ only in the curve of the colors.
                if from.internal.format != to.internal.format {
                    self.tell(
                        "glCopyImageSubData needs the blocks of a texture that is not kept in blocks".into(),
                    );
                    return fail(gl::INVALID_OPERATION);
                }
                to.store.write(region, &from.store.read(at));
            }
            Format::Compressed(c) if !matches!(new_format, Format::Compressed(_)) => {
                to.store.write(region, &unpacked((to.internal, c), new, &from.store.read(at)));
            }
            _ => to.store.write(region, &from.store.read(at)),
        }
        Ok(())
    }

    /// A texture or a renderbuffer for `glCopyImageSubData`.
    fn side_of_copy(&mut self, name: u32, target: u32, level: i32) -> Gl<SideOfCopy> {
        let level = positive(level)?;
        let missing = Stop::Error(gl::INVALID_VALUE);
        if target == gl::RENDERBUFFER {
            let found = self.shared.renderbuffers.lock().get(name).ok_or(missing)?;
            let own = found.0.lock();
            let own = own.as_ref().filter(|_| level == 0).ok_or(Stop::Error(gl::INVALID_VALUE))?;
            let size = [own.width, own.height, 1];
            return Ok(SideOfCopy { store: own.store.clone(), internal: own.internal, size, level });
        }
        if target == gl::TEXTURE_BUFFER || target == gl::TEXTURE_EXTERNAL_OES {
            return fail(gl::INVALID_ENUM);
        }
        self.target_index(target)?;
        let texture = self.shared.textures.lock().get(name).ok_or(missing)?;
        if texture.target() != target {
            return fail(gl::INVALID_ENUM);
        }
        let (mut size, internal) = {
            let own = texture.content.lock();
            let level = own.level(0, level).ok_or(Stop::Error(gl::INVALID_VALUE))?;
            (level.size, level.internal)
        };
        if texture.shape().kind == Kind::Cube {
            size[2] = 6;
        }
        let store = self.prepare(&texture).ok_or(Stop::Error(gl::INVALID_OPERATION))?;
        Ok(SideOfCopy { store, internal, size, level })
    }

    /// The form in which a texture keeps its texels.
    pub(super) fn stored(&self, i: &Internal, kind: Kind) -> Format {
        stored_format(i, &*self.device, kind)
    }
}

/// The source or the target of `glCopyImageSubData`.
struct SideOfCopy {
    store: Arc<dyn crate::device::Texture>,
    internal: Internal,
    size: [u32; 3],
    level: u32,
}

impl SideOfCopy {
    /// The width, the height and the bytes of what is copied as one: a texel, or a block.
    fn block(&self) -> (u32, u32, usize) {
        match self.internal.format {
            Format::Compressed(c) => {
                let (width, height, bytes) = c.block();
                (width as u32, height as u32, bytes)
            }
            format => (1, 1, format.bytes()),
        }
    }

    /// Whether a part lies in the picture and has whole blocks. The last ones can end behind its edge.
    fn has(&self, at: [u32; 3], size: [u32; 3]) -> bool {
        let (width, height, _) = self.block();
        [width, height, 1].into_iter().enumerate().all(|(i, block)| {
            let end = at[i].saturating_add(size[i]);
            let is_whole = size[i].is_multiple_of(block) || end == self.size[i];
            at[i].is_multiple_of(block) && is_whole && end <= self.size[i]
        })
    }
}

/// The texels of pictures in blocks, one behind the other.
fn unpacked((i, c): (Internal, Compressed), size: [u32; 3], blocks: &[u8]) -> Vec<u8> {
    let [width, height, _] = size.map(|v| v as usize);
    let pictures = blocks.chunks_exact(c.size(width, height).max(1));
    let opaque = i.base == Base::Rgb;
    pictures.flat_map(|p| unpack::unpack(c, width, height, p, i.srgb, opaque)).collect()
}
