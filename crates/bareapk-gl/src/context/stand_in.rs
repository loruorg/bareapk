//! Images that a shader uses in another form than that of their texture.

use std::sync::Arc;

use super::Context;
use super::storage::stored_format;
use crate::device::{Description, Kind, Region, Stored, Texture};
use crate::pixels::format::find;

/// A copy of one level with the same bytes and another format, or of one slice of a picture with a depth. No card gives a
/// second view of a texture for all formats, or shows a slice as a flat picture.
pub(crate) struct StandIn {
    copy: Arc<dyn Texture>,
    texture: Arc<dyn Texture>,
    region: Region,
    is_written: bool,
}

impl StandIn {
    /// Brings what the shader wrote back into the texture.
    pub fn finish(&self) {
        if self.is_written {
            self.texture.write(self.region, &self.copy.read(Region { level: 0, at: [0; 3], ..self.region }));
        }
    }
}

impl Context {
    /// The image, or its copy in the GL format `name` when the texture has another one. Without a format of the same size
    /// the result has no meaning, and the image stays as it is.
    pub(super) fn with_format(
        &self,
        image: Stored,
        name: u32,
        is_written: bool,
        all: &mut Vec<StandIn>,
    ) -> Stored {
        let (Some(texture), Some(wanted)) = (&image.texture, find(name)) else { return image };
        let d = texture.description();
        let format = stored_format(&wanted, &*self.device, d.kind);
        let slice = image.layer.filter(|_| d.kind == Kind::D3);
        let is_same = format == d.format && slice.is_none();
        let [width, height, depth] = d.size(image.level);
        let is_there = image.level < d.levels && slice.is_none_or(|z| z < depth);
        if is_same || format.bytes() != d.format.bytes() || !is_there {
            return image;
        }
        let (kind, depth) = if slice.is_some() { (Kind::D2, 1) } else { (d.kind, depth) };
        let region =
            Region { level: image.level, at: [0, 0, slice.unwrap_or(0)], size: [width, height, depth] };
        let known = all.iter_mut().find(|s| {
            Arc::ptr_eq(&s.texture, texture)
                && s.region == region
                && s.copy.description().format == format
        });
        let copy = match known {
            Some(known) => {
                known.is_written |= is_written;
                known.copy.clone()
            }
            None => {
                let like =
                    Description { kind, width, height, depth, format, levels: 1, target: false, ..d.clone() };
                let Ok(copy) = self.device.texture(like) else { return image };
                copy.write(Region { level: 0, at: [0; 3], ..region }, &texture.read(region));
                all.push(StandIn { copy: copy.clone(), texture: texture.clone(), region, is_written });
                copy
            }
        };
        let layer = if slice.is_some() { Some(0) } else { image.layer };
        Stored { texture: Some(copy), level: 0, layer, ..image }
    }
}
