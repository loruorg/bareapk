//! `glGetString`.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use super::get::Values;
use super::{Context, fail};
use crate::api::{Gl, Lent, Memory, Stop};
use crate::limits::table::Form;
use crate::{gl, limits};

/// Texts with a zero at their end, whose places never change. Java and machine code can ask for the same one in one context, and
/// an address for Java is of no use to code with 32 bits. So there is one text for each size of an address.
#[derive(Default)]
pub struct Strings(HashMap<(String, usize), Text>);

enum Text {
    Own(Box<[u8]>),
    Lent(Box<dyn Lent>),
}

impl Strings {
    /// The address of a text for machine code.
    pub fn address(&mut self, text: String, memory: &dyn Memory) -> Gl<u64> {
        let text = match self.0.entry((text, memory.word())) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(place) => {
                let bytes = [place.key().0.as_bytes(), &[0]].concat();
                let lent = memory.lend(&bytes)?;
                place.insert(lent.map_or_else(|| Text::Own(bytes.into()), Text::Lent))
            }
        };
        Ok(match text {
            Text::Own(bytes) => bytes.as_ptr() as u64,
            Text::Lent(lent) => lent.address(),
        })
    }
}

impl Context {
    /// The version that the app knows. Functions of a newer one work too, because apps ask for version 2 and use those of 3.
    pub(super) fn shown_version(&self) -> u32 {
        self.version.min(self.names.version())
    }

    pub fn extensions(&self) -> Vec<&str> {
        self.names.extensions(self.version)
    }

    pub(crate) fn text(&self, what: u32) -> Gl<String> {
        Ok(match what {
            gl::VENDOR => self.names.vendor().to_owned(),
            gl::RENDERER => self.names.renderer(|| self.device.name()),
            gl::VERSION => self.names.version_text(self.version),
            gl::SHADING_LANGUAGE_VERSION if self.version >= 30 => {
                let v = self.shown_version();
                format!("OpenGL ES GLSL ES {}.{}0", v / 10, v % 10)
            }
            gl::SHADING_LANGUAGE_VERSION if self.version >= 20 => "OpenGL ES GLSL ES 1.00".into(),
            gl::EXTENSIONS => self.extensions().join(" "),
            _ => return fail(gl::INVALID_ENUM),
        })
    }

    pub(crate) fn text_at(&self, what: u32, index: u32) -> Gl<String> {
        if what != gl::EXTENSIONS {
            return fail(gl::INVALID_ENUM);
        }
        self.extensions().get(index as usize).map(|e| (*e).to_owned()).ok_or(Stop::Error(gl::INVALID_VALUE))
    }

    /// A limit for `glGetIntegerv` and its relatives.
    pub(super) fn limit(&self, what: u32) -> Option<Values> {
        let limit = limits::table::find(what).filter(|l| self.version >= l.since)?;
        let value = self.names.limit(limit);
        match limit.form {
            Form::Whole => Some(Values::Int(vec![value])),
            Form::Pair => Some(Values::Int(vec![value; 2])),
            Form::Fraction => Some(Values::Float(vec![value as f32])),
            Form::Each(_) => None,
        }
    }

    /// The same for one of three directions.
    pub(super) fn limit_at(&self, what: u32, index: usize) -> Option<i64> {
        let limit = limits::table::find(what).filter(|l| self.version >= l.since)?;
        let Form::Each(most) = limit.form else { return None };
        most.get(index).map(|most| self.names.limit(limit).min(*most))
    }

    /// Layers of a picture.
    pub(crate) fn most_layers(&self) -> usize {
        self.names.limit_of(gl::MAX_ARRAY_TEXTURE_LAYERS) as usize
    }

    /// Pixels on one side of a picture.
    pub(crate) fn most_pixels(&self) -> usize {
        self.names.limit_of(gl::MAX_TEXTURE_SIZE) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Memory of Java, which sees all of this program, or of code with 32 bits.
    struct Seen {
        is_wide: bool,
    }

    struct Window;

    const PLACE: u64 = 0x1000;

    impl Lent for Window {
        fn address(&self) -> u64 {
            PLACE
        }

        fn read(&self) -> Option<Vec<u8>> {
            None
        }
    }

    impl Memory for Seen {
        fn read(&self, _: u64, _: usize) -> Option<&[u8]> {
            None
        }

        fn write(&self, _: u64, _: &[u8]) -> Option<()> {
            None
        }

        fn text(&self, _: u64) -> Option<Vec<u8>> {
            None
        }

        fn word(&self) -> usize {
            if self.is_wide { 8 } else { 4 }
        }

        fn lend(&self, _: &[u8]) -> Gl<Option<Box<dyn Lent>>> {
            Ok(if self.is_wide { None } else { Some(Box::new(Window)) })
        }
    }

    #[test]
    fn code_with_32_bits_gets_its_own_text_after_java() {
        let (mut texts, java, code) = (Strings::default(), Seen { is_wide: true }, Seen { is_wide: false });
        let first = texts.address("a card".into(), &java).unwrap();
        assert_ne!(first, PLACE);
        assert_eq!(texts.address("a card".into(), &code), Ok(PLACE));
        assert_eq!(texts.address("a card".into(), &java), Ok(first));
    }
}
