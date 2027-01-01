//! Pixels to and from the card.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::Gpu;
use super::texture::{CardTexture, ROW};
use super::work::Work;
use crate::device::tools::Source;
use crate::device::{Attachment, Description, Kind, Region};
use crate::pixels::format::{Base, Class, Format};

fn aspect_of(f: Format) -> wgpu::TextureAspect {
    match f {
        Format::Depth16 | Format::Depth32 => wgpu::TextureAspect::DepthOnly,
        _ => wgpu::TextureAspect::All,
    }
}

impl Gpu {
    pub fn write_texture(&self, t: &CardTexture, region: Region, data: &[u8]) {
        match t.description.format {
            Format::Depth32 => return self.write_depth(t, region, data),
            Format::Depth32Stencil8 => {
                let (mut depth, mut stencil) = (Vec::new(), Vec::new());
                for b in data.as_chunks::<8>().0 {
                    depth.extend(&b[..4]);
                    stencil.push(b[4]);
                }
                self.write_part(t, region, &stencil, wgpu::TextureAspect::StencilOnly, region.size[0]);
                return self.write_depth(t, region, &depth);
            }
            _ => {}
        }
        let (row, _) = t.rows(region.size);
        self.write_part(t, region, data, aspect_of(t.description.format), row);
    }

    /// Writes rows of `row` bytes.
    fn write_part(
        &self,
        t: &CardTexture,
        region: Region,
        data: &[u8],
        aspect: wgpu::TextureAspect,
        row: u32,
    ) {
        let (_, rows) = t.rows(region.size);
        let needed = row as usize * rows as usize * region.size[2] as usize;
        if data.len() < needed {
            return;
        }
        let [width, height, _] = t.description.size(region.level);
        let whole = Region { at: [0, 0, region.at[2]], size: [width, height, region.size[2]], ..region };
        if t.description.format.class() == Class::Depth && whole != region {
            // The card takes only whole layers of depth and stencil.
            let texel = row / region.size[0].max(1);
            let mut all = self.read_part(t, whole, aspect, width * texel);
            paste(&mut all, whole, data, region, texel as usize);
            return self.write_part(t, whole, &all, aspect, width * texel);
        }
        let mut work = self.work.lock();
        if t.used.load(Ordering::Relaxed) < work.batch {
            // The batch does not know the picture yet.
            self.write_before(t, region, &data[..needed], aspect, (row, rows));
            return;
        }
        let wide = row.next_multiple_of(ROW);
        let (to, place) = work.stream.room(self, wide as usize * (needed / row as usize), 256);
        for (from, to) in data[..needed].chunks_exact(row as usize).zip(to.chunks_exact_mut(wide as usize)) {
            to[..row as usize].copy_from_slice(from);
        }
        let layout = wgpu::TexelCopyBufferLayout {
            offset: place.offset,
            bytes_per_row: Some(wide),
            rows_per_image: Some(rows),
        };
        let from = wgpu::TexelCopyBufferInfo { buffer: &place.buffer, layout };
        work.encoder(self).copy_buffer_to_texture(from, t.place(region, aspect), t.extent(region));
    }

    /// Writes texels before the batch that is collected now.
    fn write_before(
        &self,
        t: &CardTexture,
        region: Region,
        data: &[u8],
        aspect: wgpu::TextureAspect,
        (row, rows): (u32, u32),
    ) {
        let layout =
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(rows) };
        self.card.queue.write_texture(t.place(region, aspect), data, layout, t.extent(region));
    }

    /// Fills a picture that no command knows yet. A draw can call this while it collects its own commands.
    pub fn fill_new(&self, t: &CardTexture, region: Region, data: &[u8]) {
        self.write_before(t, region, data, aspect_of(t.description.format), t.rows(region.size));
    }

    /// Depth cannot be copied from memory, so a shader draws it.
    fn write_depth(&self, t: &CardTexture, region: Region, data: &[u8]) {
        let Some(me) = self.me() else { return };
        let description = Description {
            kind: Kind::D2Array,
            format: Format::R32Float,
            width: region.size[0],
            height: region.size[1],
            depth: region.size[2],
            levels: 1,
            samples: 1,
            target: false,
            storage: false,
        };
        let (Ok(from), Some(to)) = (CardTexture::new(&me, description), t.shared()) else { return };
        let whole = Region { level: 0, at: [0; 3], size: region.size };
        self.write_part(&from, whole, data, wgpu::TextureAspect::All, region.size[0] * 4);
        let Some(from) = from.shared() else { return };
        for layer in 0..region.size[2] {
            let attachment = Attachment {
                texture: to.clone(),
                level: region.level,
                layer: region.at[2] + layer,
                layers: 1,
                base: Base::Depth,
            };
            let source = Source { texture: &from, level: 0, layer, opaque: false };
            self.tools().write_depth(&me, source, &attachment, [region.at[0], region.at[1]], region.size);
        }
    }

    pub fn read_texture(&self, t: &CardTexture, region: Region) -> Vec<u8> {
        if t.description.format == Format::Depth32Stencil8 {
            let depth = self.read_part(t, region, wgpu::TextureAspect::DepthOnly, region.size[0] * 4);
            let stencil = self.read_part(t, region, wgpu::TextureAspect::StencilOnly, region.size[0]);
            let pairs = depth.as_chunks::<4>().0.iter().zip(stencil);
            return pairs.flat_map(|(d, s)| [d[0], d[1], d[2], d[3], s, 0, 0, 0]).collect();
        }
        let (row, _) = t.rows(region.size);
        self.read_part(t, region, aspect_of(t.description.format), row)
    }

    fn read_part(&self, t: &CardTexture, region: Region, aspect: wgpu::TextureAspect, row: u32) -> Vec<u8> {
        let (_, rows) = t.rows(region.size);
        let wide = row.next_multiple_of(ROW);
        let count = rows as usize * region.size[2] as usize;
        let size = u64::from(wide) * count as u64;
        // Depth can only be copied as a whole.
        let whole = if t.description.format.class() == Class::Depth || t.description.samples > 1 {
            Region {
                at: [0, 0, region.at[2]],
                size: [
                    t.description.size(region.level)[0],
                    t.description.size(region.level)[1],
                    region.size[2],
                ],
                ..region
            }
        } else {
            region
        };
        if whole != region {
            let texel = row / region.size[0].max(1);
            let all = self.read_part(t, whole, aspect, whole.size[0] * texel);
            return cut(&all, whole, region, texel as usize);
        }
        let buffer = self.card.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout =
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(wide), rows_per_image: Some(rows) };
        let mut work = self.work.lock();
        let to = wgpu::TexelCopyBufferInfo { buffer: &buffer, layout };
        work.encoder(self).copy_texture_to_buffer(t.place(region, aspect), to, t.extent(region));
        work.send(self);
        drop(work);
        let Some(bytes) = self.read_mapped(&buffer, size) else { return vec![0; row as usize * count] };
        if wide == row {
            return bytes;
        }
        bytes.chunks_exact(wide as usize).flat_map(|r| &r[..row as usize]).copied().collect()
    }

    pub fn copy_texture(&self, to: &CardTexture, region: Region, from: &CardTexture, at: Region) {
        let same = std::ptr::eq(to, from) && region.level == at.level;
        let whole = to.is_whole(region) && from.is_whole(at);
        let partial_depth = to.description.format.class() == Class::Depth && !whole;
        if same || partial_depth || to.description.format != from.description.format {
            // The card does not copy inside of one level, and not a part of the depth.
            let data = self.read_texture(from, at);
            return self.write_texture(to, region, &data);
        }
        let mut work = self.work.lock();
        let batch = work.batch;
        to.used.store(batch, Ordering::Relaxed);
        from.used.store(batch, Ordering::Relaxed);
        let all = wgpu::TextureAspect::All;
        let is_3d = |t: &CardTexture| t.description.kind == Kind::D3;
        // Drivers copy only the first slice between a picture with a depth and one with layers.
        let parts = if is_3d(to) == is_3d(from) { 1 } else { region.size[2] };
        for i in 0..parts {
            let part = |r: Region| Region {
                at: [r.at[0], r.at[1], r.at[2] + i],
                size: [r.size[0], r.size[1], r.size[2] / parts],
                ..r
            };
            work.encoder(self).copy_texture_to_texture(
                from.place(part(at), all),
                to.place(part(region), all),
                to.extent(part(region)),
            );
        }
    }

    /// A copy of some levels of a picture, as they are at this point of the batch.
    pub fn snapshot(
        self: &Arc<Self>,
        work: &mut Work,
        t: &CardTexture,
        first: u32,
        levels: u32,
    ) -> Option<Arc<CardTexture>> {
        let d = &t.description;
        // Only a target can have several samples.
        let like = Description { target: d.samples > 1, storage: false, ..d.clone() };
        let copy = CardTexture::new(self, like).ok()?;
        for level in first..(first + levels).min(d.levels) {
            let whole = Region { level, at: [0; 3], size: d.size(level) };
            let all = wgpu::TextureAspect::All;
            let (from, to) = (t.place(whole, all), copy.place(whole, all));
            work.encoder(self).copy_texture_to_texture(from, to, t.extent(whole));
        }
        t.used.store(work.batch, Ordering::Relaxed);
        copy.used.store(work.batch, Ordering::Relaxed);
        Some(copy)
    }

    pub fn make_levels(&self, t: &CardTexture, first: u32, last: u32) {
        let (Some(me), Some(texture)) = (self.me(), t.shared()) else { return };
        for level in first + 1..=last {
            let size = t.description.size(level);
            let before = t.description.size(level - 1);
            for layer in 0..size[2] {
                let attachment =
                    Attachment { texture: texture.clone(), level, layer, layers: 1, base: Base::Rgba };
                let source = Source { texture: &texture, level: level - 1, layer, opaque: false };
                self.tools().halve(&me, source, &attachment, size, before);
            }
        }
    }

    fn me(&self) -> Option<Arc<Self>> {
        self.me.upgrade()
    }
}

/// Takes a part out of rows without gaps.
fn cut(all: &[u8], whole: Region, part: Region, texel: usize) -> Vec<u8> {
    let len = part.size[0] as usize * texel;
    rows_of(whole, part, texel).flat_map(|start| &all[start..start + len]).copied().collect()
}

/// The opposite of [`cut`].
fn paste(all: &mut [u8], whole: Region, data: &[u8], part: Region, texel: usize) {
    let len = part.size[0] as usize * texel;
    for (start, row) in rows_of(whole, part, texel).zip(data.chunks_exact(len.max(1))) {
        all[start..start + len].copy_from_slice(row);
    }
}

/// Where the rows of a part start in the bytes of a whole.
fn rows_of(whole: Region, part: Region, texel: usize) -> impl Iterator<Item = usize> {
    let [width, height, _] = whole.size.map(|v| v as usize);
    let [_, h, d] = part.size.map(|v| v as usize);
    let (x, y) = (part.at[0] as usize, part.at[1] as usize);
    (0..d).flat_map(move |z| (y..y + h).map(move |row| ((z * height + row) * width + x) * texel))
}
