//! The code of a shader. It is large and is read only while a back end makes a program, so it goes after that. The text of
//! the shader brings it back.

use std::sync::Arc;

use parking_lot::Mutex;

use super::Stage;
use super::tree::{Expr, Function, VariableId};

/// What a shader does. The numbers of variables and functions are the same each time, because the text is.
#[derive(Debug)]
pub struct Code {
    pub functions: Vec<Function>,
    /// Values for global variables that are no constants, in their order.
    pub start: Vec<(VariableId, Expr)>,
}

/// Shorter texts stay as they are.
const SMALL: usize = 1 << 11;

/// The code while somebody needs it.
#[derive(Debug)]
pub struct Kept {
    text: Mutex<Text>,
    now: Mutex<Option<Arc<Code>>>,
}

#[derive(Clone, Debug)]
enum Text {
    Plain(Box<str>),
    /// The bytes that [`bareapk_mem::pack`] made, and how many there were before.
    Packed(Box<[u8]>, usize),
}

impl Text {
    fn whole(&self) -> Result<String, String> {
        match self {
            Self::Plain(text) => Ok(text.to_string()),
            Self::Packed(bytes, len) => {
                let mut out = vec![0; *len];
                let whole = bareapk_mem::unpack(bytes, &mut out);
                String::from_utf8(out)
                    .ok()
                    .filter(|_| whole)
                    .ok_or_else(|| "the text of a shader is lost".into())
            }
        }
    }

    fn pack(&mut self) {
        let Self::Plain(text) = self else { return };
        let mut out = Vec::new();
        if text.len() > SMALL && bareapk_mem::pack(text.as_bytes(), &mut out, text.len() * 3 / 4) {
            *self = Self::Packed(out.into(), text.len());
        }
    }
}

impl Kept {
    /// Code whose text comes later, with [`set_text`](Self::set_text).
    pub fn new(code: Code) -> Self {
        Self { now: Mutex::new(Some(Arc::new(code))), ..Self::default() }
    }

    pub fn set_text(&mut self, text: &str) {
        *self.text.get_mut() = Text::Plain(text.into());
    }

    /// The code of a shader for a stage.
    pub fn get(&self, stage: Stage) -> Result<Arc<Code>, String> {
        let mut now = self.now.lock();
        if let Some(code) = &*now {
            return Ok(code.clone());
        }
        // The text was right before, whatever its version.
        let again = super::compile(&self.text.lock().whole()?, stage, u32::MAX).map_err(|e| e.to_string())?;
        let code = again.code.now.into_inner().ok_or("a shader without code")?;
        *now = Some(code.clone());
        Ok(code)
    }

    /// Frees the code. The text stays as it is.
    pub fn drop_code(&self) {
        *self.now.lock() = None;
    }

    /// Frees all memory that the text can bring back, and packs the text.
    pub fn forget(&self) {
        *self.now.lock() = None;
        self.text.lock().pack();
    }
}

impl Default for Kept {
    /// Without code. It comes from the text.
    fn default() -> Self {
        Self { text: Mutex::new(Text::Plain("".into())), now: Mutex::default() }
    }
}

impl Clone for Kept {
    fn clone(&self) -> Self {
        Self { text: Mutex::new(self.text.lock().clone()), now: Mutex::new(self.now.lock().clone()) }
    }
}
