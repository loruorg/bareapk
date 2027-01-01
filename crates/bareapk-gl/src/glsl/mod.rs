//! GLSL ES 1.00, 3.00, 3.10 and 3.20.
//!
//! 1. `token` and `preprocess` make a list of words from the text.
//! 2. `parse` reads them, checks all types and makes a [`tree`]. Constant expressions become numbers on the way.
//! 3. `link` puts the shaders of a program together: which uniforms there are and where they lie, and which outputs of one
//!    stage are inputs of the next one.
//! 4. `lower` makes a module of `naga` from a shader. The back ends take it from there. The same shader can become
//!    different modules, because modern graphics systems want to know at that moment what OpenGL decides later.

pub mod builtin;
mod constant;
mod kept;
pub mod layout;
pub mod link;
pub mod lower;
mod names;
mod parse;
mod preprocess;
pub mod rewrite;
pub mod shelf;
mod token;
pub mod tree;
pub mod types;

pub use kept::{Code, Kept};
pub use preprocess::EXTENSIONS;
pub use tree::Shader;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Stage {
    Vertex,
    TessControl,
    TessEvaluation,
    Geometry,
    Fragment,
    Compute,
}

impl Stage {
    pub const ALL: [Self; 6] = [
        Self::Vertex,
        Self::TessControl,
        Self::TessEvaluation,
        Self::Geometry,
        Self::Fragment,
        Self::Compute,
    ];
}

/// Something wrong at a line of the text.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Failure {
    pub line: u32,
    pub text: String,
}

impl Failure {
    pub fn new(line: u32, text: impl Into<String>) -> Self {
        Self { line, text: text.into() }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "0:{}: {}", self.line, self.text)
    }
}

impl std::error::Error for Failure {}

/// Reads and checks the text of a shader. `newest` is the highest version that the context knows, such as 300.
pub fn compile(text: &str, stage: Stage, newest: u32) -> Result<Shader, Failure> {
    let processed = preprocess::process(text, stage)?;
    if processed.version > newest {
        let text = format!("version {} needs a newer context", processed.version);
        return Err(Failure::new(1, text));
    }
    let since = match stage {
        Stage::Vertex | Stage::Fragment => 100,
        _ => 310,
    };
    if processed.version < since {
        return Err(Failure::new(1, format!("a shader of this kind needs #version {since} es or higher")));
    }
    let mut shader = parse::parse(processed, stage)?;
    shader.code.set_text(text);
    Ok(shader)
}
