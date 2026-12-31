//! A build without the feature `video`: moving pictures give an error that says so.

use super::film::{Drawn, Film};
use super::{BadMedia, Codec, PictureDecoder, Result};

fn missing(codec: Codec) -> BadMedia {
    BadMedia(format!(
        "this build cannot read or write {}, because it is without the feature `video`",
        codec.mime()
    ))
}

pub fn picture_decoder(codec: Codec) -> Result<Box<dyn PictureDecoder>> {
    Err(missing(codec))
}

/// Nobody can make one.
pub enum PictureEncoder {}

impl PictureEncoder {
    pub fn new(codec: Codec, _: Film) -> Result<PictureEncoder> {
        Err(missing(codec))
    }

    pub fn film(&self) -> &Film {
        match *self {}
    }

    pub fn config(&self) -> Vec<Vec<u8>> {
        match *self {}
    }

    pub fn size(&self) -> usize {
        match *self {}
    }

    pub fn encode(&mut self, _: &[u8]) -> Result<Drawn> {
        match *self {}
    }

    pub fn ask_for_key(&mut self) {
        match *self {}
    }
}
