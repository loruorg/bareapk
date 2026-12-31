//! What the caller and the encoder must know about a function.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::table::{BETWEEN, THREE, TWO};
use crate::api::ENDINGS;

/// A function of OpenGL ES that somebody else runs.
pub struct Function {
    pub name: &'static str,
    /// One letter for each argument: `i` 32 bits, `q` 64 bits, `l` as many as an address has, `f` a float, `p` an address.
    pub args: &'static str,
    /// The same for the result, and `v` for none.
    pub result: char,
    pub(super) behind: Behind,
    pub(super) own: Option<Own>,
}

/// What lies behind the last address of a function.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Behind {
    /// There is no address.
    Nothing,
    /// As many bytes as this argument says.
    Bytes(usize),
    /// Numbers with 32 bits: as many as the first one says, times the second.
    Words(usize, usize),
    /// Always this many numbers with 32 bits.
    Fixed(usize),
    /// A text with a zero at its end. It travels without the zero.
    Text,
    /// The numbers of `glClearBufferfv`: four for a color, else one.
    Color,
    /// Pixels. These arguments have the width, before the height, the number of pictures, and the format, before the type.
    Pixels { size: usize, planes: Option<usize>, format: usize },
    /// Room for an answer, so the caller waits.
    Answer,
}

/// Functions that need to know what the app has set before.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Own {
    BindBuffer,
    BindVertexArray,
    DeleteBuffers,
    DeleteVertexArrays,
    DisableVertexAttribArray,
    DrawArrays,
    DrawArraysInstanced,
    DrawElements,
    DrawElementsInstanced,
    DrawRangeElements,
    EnableVertexAttribArray,
    Flush,
    FlushMappedBufferRange,
    GetActiveUniformsiv,
    GetError,
    GetString,
    GetStringi,
    GetUniformIndices,
    MapBuffer,
    MapBufferRange,
    PixelStorei,
    ReadPixels,
    ShaderSource,
    TransformFeedbackVaryings,
    UnmapBuffer,
    VertexAttribIPointer,
    VertexAttribPointer,
}

pub(super) const fn known(name: &'static str, args: &'static str, result: char, behind: Behind) -> Function {
    Function { name, args, result, behind, own: None }
}

pub(super) const fn own(
    name: &'static str,
    args: &'static str,
    result: char,
    own: Own,
    behind: Behind,
) -> Function {
    Function { name, args, result, behind, own: Some(own) }
}

impl Function {
    /// The number that stands for the function in a block. The page learns it from the names.
    pub(super) fn number(&'static self) -> u32 {
        let mut before = 0;
        for part in [BETWEEN, TWO, THREE] {
            if let Some(i) = part.element_offset(self) {
                return (before + i) as u32;
            }
            before += part.len();
        }
        unreachable!("all functions are in one of the lists")
    }
}

/// All functions in the order of their numbers.
pub(super) fn all() -> impl Iterator<Item = &'static Function> {
    BETWEEN.iter().chain(TWO).chain(THREE)
}

/// Finds a function of OpenGL ES by its name, also with the ending of an extension.
pub fn find(name: &str) -> Option<&'static Function> {
    static ALL: OnceLock<HashMap<&'static str, &'static Function>> = OnceLock::new();
    let all = ALL.get_or_init(|| TWO.iter().chain(THREE).map(|f| (f.name, f)).collect());
    if let Some(f) = all.get(name) {
        return Some(f);
    }
    ENDINGS.iter().find_map(|e| all.get(name.strip_suffix(e)?)).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_places_in_the_list() {
        for (i, f) in all().enumerate() {
            assert_eq!(f.number() as usize, i, "{}", f.name);
            // Whoever has an address must say what is there.
            assert!(!f.args.contains('p') || f.behind != Behind::Nothing || f.own.is_some(), "{}", f.name);
        }
        assert!(find("glBindVertexArrayOES").is_some() && find("glDispatchCompute").is_none());
    }

    #[cfg(feature = "draw")]
    #[test]
    fn functions_are_the_same_as_in_this_program() {
        for f in TWO.iter().chain(THREE) {
            let here = crate::api::find(f.name).unwrap();
            assert_eq!((here.name, here.args, here.result), (f.name, f.args, f.result));
        }
    }
}
