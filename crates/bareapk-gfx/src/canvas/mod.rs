//! Drawing calls with a matrix, a clip and layers, as `android.graphics.Canvas` has them.

mod clip;
mod dark;
mod difference;
mod nine;
mod node;
#[cfg(test)]
mod node_tests;
mod op;
mod paint;
mod painter;
mod shapes;
mod stretch;
mod surface;
#[cfg(test)]
mod tests;
mod text;

pub(crate) use difference::same_color_filter;
pub use nine::NinePatch;
pub(crate) use node::forget_results;
pub use node::{Changes, LayerType, Node, Outline, Properties};
pub use op::{DisplayList, Grid, Live, Op, Recorder};
pub use paint::{Blender, Paint, ShadowLayer, Style};
pub use painter::{LayerPaint, Painter, Quality};
pub use shapes::{PointMode, VertexMode, Vertices};
pub use stretch::Stretch;
pub use surface::{Renderer, Surface};
pub use text::{GlyphRun, clear_glyph_cache};
