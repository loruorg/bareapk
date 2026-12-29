//! Drawing calls with a matrix, a clip and layers, as `android.graphics.Canvas` has them.

mod clip;
mod paint;
mod painter;
mod shapes;
mod surface;
#[cfg(test)]
mod tests;

pub use paint::{Blender, Paint, ShadowLayer, Style};
pub use painter::{LayerPaint, Painter, Quality};
pub use shapes::{PointMode, VertexMode, Vertices};
pub use surface::{Renderer, Surface};
