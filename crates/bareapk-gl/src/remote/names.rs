//! Names of what only the two sides of the calls know, and the numbers in their answers.

pub(super) const NAMES: &str = "names";
pub(super) const CREATE: &str = "createContext";
pub(super) const DESTROY: &str = "destroyContext";
pub(super) const SIZE: &str = "setSize";
pub(super) const SHOW: &str = "showFrame";
pub(super) const VERTICES: &str = "clientVertices";
pub(super) const ELEMENTS: &str = "drawClientElements";
pub(super) const READ_BUFFER: &str = "readBuffer";
pub(super) const TEXT: &str = "textOf";

/// Texts of the page for [`TEXT`].
pub(super) const TEXT_RENDERER: u32 = 0;
pub(super) const TEXT_EXTENSIONS: u32 = 1;
