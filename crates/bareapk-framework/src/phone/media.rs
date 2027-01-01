//! Codecs and sound.

use super::Part;
use crate::natives::media::codec_list;

pub(super) const CODECS: Part = Part {
    works: &["codecs"],
    fill: |vm, _, phone| phone.codecs = Some(codec_list::seen(vm)),
    only_shown: |_, phone| codec_list::not_supported(phone),
    ..Part::new("codecs")
};
pub(super) const AUDIO: Part = Part::new("audio");
