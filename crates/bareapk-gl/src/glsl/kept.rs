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

/// The code while somebody needs it.
#[derive(Debug)]
pub struct Kept {
    text: Arc<str>,
    now: Mutex<Option<Arc<Code>>>,
}

impl Kept {
    /// Code whose text comes later, with [`set_text`](Self::set_text).
    pub fn new(code: Code) -> Self {
        Self { text: "".into(), now: Mutex::new(Some(Arc::new(code))) }
    }

    pub fn set_text(&mut self, text: &str) {
        self.text = text.into();
    }

    /// The code of a shader for a stage.
    pub fn get(&self, stage: Stage) -> Result<Arc<Code>, String> {
        let mut now = self.now.lock();
        if let Some(code) = &*now {
            return Ok(code.clone());
        }
        // The text was right before, whatever its version.
        let again = super::compile(&self.text, stage, u32::MAX).map_err(|e| e.to_string())?;
        let code = again.code.now.into_inner().ok_or("a shader without code")?;
        *now = Some(code.clone());
        Ok(code)
    }

    /// Frees the memory.
    pub fn forget(&self) {
        *self.now.lock() = None;
    }
}

impl Clone for Kept {
    fn clone(&self) -> Self {
        Self { text: self.text.clone(), now: Mutex::new(self.now.lock().clone()) }
    }
}
