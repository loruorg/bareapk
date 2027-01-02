//! What a back end does for the state machine of OpenGL ES.
//!
//! Two of them exist: `gpu` for graphics cards, and `soft` for processors. A back end gets only calls that make sense: the
//! state machine has checked all numbers and names before.
//!
//! The first row of a picture is the lowest one, as OpenGL has it, in every back end.

pub mod advanced;
mod buffer;
pub mod driver;
mod state;
pub mod store;
pub mod tools;
pub mod vertices;

use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) use buffer::hull;
pub use buffer::{Buffer, Contents, Pages};
pub use state::{
    Blend, BlendEquation, BlendFactor, Compare, Culled, Filter, Raster, SamplerState, StencilOp, StencilSide,
    Topology, Wrap,
};

use crate::glsl::link::Linked;
use crate::pixels::format::{Base, Compressed, Format};

/// There is no memory for a picture, or the back end cannot make one like it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct OutOfMemory;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    D2,
    D2Array,
    D3,
    Cube,
    CubeArray,
}

/// A picture with all its levels.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Description {
    pub kind: Kind,
    pub format: Format,
    pub width: u32,
    pub height: u32,
    /// Layers of an array, sides of a cube, or the depth.
    pub depth: u32,
    pub levels: u32,
    pub samples: u32,
    /// Something can be drawn into it.
    pub target: bool,
    /// A shader can write into it without drawing.
    pub storage: bool,
}

impl Description {
    /// Width, height and depth of a level.
    pub fn size(&self, level: u32) -> [u32; 3] {
        let half = |v: u32| (v >> level).max(1);
        let depth = if self.kind == Kind::D3 { half(self.depth) } else { self.depth };
        [half(self.width), half(self.height), depth]
    }
}

/// A box of texels in one level. The last numbers count layers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Region {
    pub level: u32,
    pub at: [u32; 3],
    pub size: [u32; 3],
}

/// A picture of a back end.
pub trait Texture: Any + Send + Sync {
    fn description(&self) -> &Description;
    /// Writes texels in the format of the picture, in rows without gaps.
    fn write(&self, region: Region, data: &[u8]);
    fn read(&self, region: Region) -> Vec<u8>;
    /// Copies texels from a picture with the same format.
    fn copy(&self, to: Region, from: &Arc<dyn Texture>, at: Region);
    /// Shows the pixels of the first level as red, green, blue and alpha, with the highest row first, and says how many bytes
    /// lie between two rows. `opaque` makes alpha 255. This is only for pictures of windows.
    fn look(&self, opaque: bool, see: &mut dyn FnMut(&[u8], usize));
    /// Makes the levels after `first`, up to and with `last`, each from the one before.
    fn make_levels(&self, first: u32, last: u32);
}

/// Linked shaders, with everything that a back end has made from them.
pub trait Program: Any + Send + Sync {
    fn linked(&self) -> &Arc<Linked>;
}

/// Counts the samples that pass in some draws.
pub trait Counter: Any + Send + Sync {
    /// None while the count is not known. `wait` waits for it.
    fn result(&self, wait: bool) -> Option<u64>;
}

/// A place in the order of all work.
pub trait Fence: Any + Send + Sync {
    /// Waits until the work before it is done, or the time is over. False when it is not done.
    fn wait(&self, nanos: u64) -> bool;
}

/// One picture that is drawn into.
#[derive(Clone)]
pub struct Attachment {
    pub texture: Arc<dyn Texture>,
    pub level: u32,
    /// The first layer.
    pub layer: u32,
    /// All layers, for shaders that choose one.
    pub layers: u32,
    /// What the program thinks that the picture has. Alpha of formats without it is always 1.
    pub base: Base,
    /// Colors go into a picture with the curve of sRGB as they are.
    pub skip_srgb: bool,
}

impl Attachment {
    /// The first layer of the first level.
    pub fn first(texture: Arc<dyn Texture>, base: Base) -> Self {
        Self { texture, level: 0, layer: 0, layers: 1, base, skip_srgb: false }
    }

    /// The format of the colors that are written.
    pub fn format(&self) -> Format {
        let own = self.texture.description().format;
        if self.skip_srgb { own.linear() } else { own }
    }
}

/// All pictures that are drawn into together.
#[derive(Clone, Default)]
pub struct Target {
    pub colors: Vec<Option<Attachment>>,
    pub depth: Option<Attachment>,
    pub stencil: Option<Attachment>,
    pub width: u32,
    pub height: u32,
    pub samples: u32,
    /// Changes with each new target, so that two of them can be told apart quickly.
    pub number: u64,
}

impl Target {
    /// How many layers its pictures have together. Most targets have one.
    pub fn layers(&self) -> u32 {
        let all = self.colors.iter().flatten().chain(&self.depth).chain(&self.stencil);
        all.map(|a| a.layers).max().unwrap_or(1)
    }

    /// The picture with the depth, or with the stencil when there is no depth.
    pub fn deep(&self) -> Option<&Attachment> {
        self.depth.as_ref().or(self.stencil.as_ref())
    }

    /// The pictures that are not needed any more when an app gives up these colors, the depth or the stencil. One with
    /// several layers or levels stays, because this is only a part of it.
    pub fn without(&self, colors: u8, depth: bool, stencil: bool) -> impl Iterator<Item = &Attachment> {
        // Depth and stencil can share a picture, and it goes only when neither is needed.
        let format = |a: &Attachment| a.texture.description().format;
        let depth = self.depth.as_ref().filter(|a| depth && (stencil || !format(a).has_stencil()));
        let stencil = self.stencil.as_ref().filter(|a| stencil && !format(a).has_depth());
        let colors = self.colors.iter().enumerate().filter(move |(i, _)| colors >> i & 1 != 0);
        let is_whole = |a: &&Attachment| {
            let d = a.texture.description();
            d.levels <= 1 && d.depth <= 1
        };
        colors.filter_map(|(_, a)| a.as_ref()).chain(depth).chain(stencil).filter(is_whole)
    }

    /// One of the layers alone.
    pub fn layer(&self, layer: u32) -> Self {
        let one = |a: &Attachment| Attachment { layer: a.layer + layer, layers: 1, ..a.clone() };
        Self {
            colors: self.colors.iter().map(|a| a.as_ref().map(one)).collect(),
            depth: self.depth.as_ref().map(one),
            stencil: self.stencil.as_ref().map(one),
            number: next_target_number(),
            ..*self
        }
    }
}

static TARGETS: AtomicU64 = AtomicU64::new(1);

/// A number that no other target has.
pub fn next_target_number() -> u64 {
    TARGETS.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self { x, y, width, height }
    }

    pub fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub fn intersect(&self, other: &Self) -> Self {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let right = self.x.saturating_add(self.width).min(other.x.saturating_add(other.width));
        let top = self.y.saturating_add(self.height).min(other.y.saturating_add(other.height));
        Self { x, y, width: right.saturating_sub(x).max(0), height: top.saturating_sub(y).max(0) }
    }
}

/// Fills pictures with one value.
#[derive(Clone, Debug, Default)]
pub struct Clear {
    /// The bits of four numbers and the components that are written, for each color.
    pub colors: [Option<([u32; 4], u8)>; 8],
    pub depth: Option<f32>,
    /// The value and the bits that are written.
    pub stencil: Option<(u8, u8)>,
    pub area: Rect,
}

/// The type of the numbers of an attribute in memory.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Number {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F16,
    F32,
    /// 16 bits before the point and 16 behind it.
    Fixed,
    /// Four numbers in 32 bits, the last one with two.
    I2101010,
    U2101010,
}

impl Number {
    /// Bytes of `count` numbers.
    pub fn bytes(self, count: u32) -> u32 {
        match self {
            Self::I8 | Self::U8 => count,
            Self::I16 | Self::U16 | Self::F16 => 2 * count,
            Self::I2101010 | Self::U2101010 => 4,
            _ => 4 * count,
        }
    }
}

/// How an attribute lies in memory.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Element {
    pub number: Number,
    pub count: u8,
    /// Whole numbers become floats from 0 to 1, or from -1 to 1.
    pub normalized: bool,
    /// The shader gets whole numbers.
    pub integer: bool,
}

/// Where the numbers of an attribute come from.
#[derive(Clone)]
pub enum Source<'a> {
    /// The same bits for all vertices.
    Constant([u32; 4]),
    Buffer(&'a Arc<Buffer>, u64),
    /// Memory of the app. The first byte belongs to the vertex with this number.
    Memory(&'a [u8], u32),
}

#[derive(Clone)]
pub struct Attribute<'a> {
    pub source: Source<'a>,
    pub element: Element,
    pub stride: u32,
    /// 0 for a new value with each vertex, else the instances that share one.
    pub divisor: u32,
}

/// A part of a buffer for a block.
#[derive(Clone)]
pub struct Range {
    /// None when the program has bound no buffer. Shaders read zeros then.
    pub buffer: Option<Arc<Buffer>>,
    pub offset: u64,
    pub size: u64,
}

/// A picture as a sampler reads it.
#[derive(Clone)]
pub struct Sampled {
    /// None for a texture that is not complete. It is black.
    pub texture: Option<Arc<dyn Texture>>,
    pub first_level: u32,
    /// Levels that the sampler uses.
    pub levels: u32,
    /// Levels that the shader can name, also when the sampler uses only the first one.
    pub named_levels: u32,
    /// Where each component comes from. The last two stand for 0 and 1.
    pub order: [Channel; 4],
    /// The stencil of a picture with depth.
    pub stencil: bool,
    /// Texels are read as they are, without the curve of sRGB.
    pub skip_srgb: bool,
    pub state: SamplerState,
    /// Texels of a texture that is a buffer.
    pub texels: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Channel {
    R,
    G,
    B,
    A,
    Zero,
    One,
}

impl Channel {
    pub const PLAIN: [Self; 4] = [Self::R, Self::G, Self::B, Self::A];
}

/// A picture that a shader reads and writes by the numbers of its texels.
#[derive(Clone)]
pub struct Stored {
    pub texture: Option<Arc<dyn Texture>>,
    pub level: u32,
    /// None for all layers.
    pub layer: Option<u32>,
    /// Texels of a texture that is a buffer.
    pub texels: u32,
}

/// The bytes of one index.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum IndexKind {
    U8,
    U16,
    U32,
}

impl IndexKind {
    pub fn bytes(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::U16 => 2,
            Self::U32 => 4,
        }
    }

    /// The index that starts a new strip.
    pub fn restart(self) -> u32 {
        match self {
            Self::U8 => 0xff,
            Self::U16 => 0xffff,
            Self::U32 => u32::MAX,
        }
    }

    /// All whole indices in some bytes.
    pub fn read(self, bytes: &[u8]) -> Vec<u32> {
        match self {
            Self::U8 => bytes.iter().map(|b| (*b).into()).collect(),
            Self::U16 => bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b).into()).collect(),
            Self::U32 => bytes.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect(),
        }
    }
}

/// Numbers of vertices in memory.
#[derive(Clone)]
pub enum Indices<'a> {
    Buffer(&'a Arc<Buffer>, u64),
    Memory(&'a [u8]),
}

/// The numbers of the vertices.
#[derive(Clone)]
pub enum Vertices<'a> {
    Plain { first: u32, count: u32 },
    Indexed { indices: Indices<'a>, kind: IndexKind, count: u32, base: i32 },
}

impl Vertices<'_> {
    pub fn count(&self) -> u32 {
        match self {
            Self::Plain { count, .. } | Self::Indexed { count, .. } => *count,
        }
    }

    /// The numbers one by one, without `base`.
    pub fn list(&self) -> Vec<u32> {
        match self {
            Self::Plain { first, count } => (*first..first.saturating_add(*count)).collect(),
            Self::Indexed { indices, kind, count, .. } => {
                let len = *count as usize * kind.bytes();
                match indices {
                    Indices::Memory(bytes) => kind.read(&bytes[..len.min(bytes.len())]),
                    Indices::Buffer(buffer, offset) => {
                        let own = buffer.read();
                        let start = (*offset as usize).min(own.len());
                        kind.read(&own.bytes()[start..(start + len).min(own.len())])
                    }
                }
            }
        }
    }
}

/// Everything that shaders of a program read.
#[derive(Clone)]
pub struct Resources<'a> {
    pub program: &'a Arc<dyn Program>,
    /// The uniforms that are in no block. The number changes with them.
    pub uniforms: &'a [u8],
    pub uniforms_number: u64,
    pub blocks: &'a [Range],
    pub storage: &'a [Range],
    pub counters: &'a [Range],
    pub samplers: &'a [Sampled],
    pub images: &'a [Stored],
}

/// Buffers that get the outputs of the vertices.
#[derive(Clone)]
pub struct Capture<'a> {
    pub buffers: &'a [Range],
    /// All outputs go to the first buffer, one vertex after the other.
    pub together: bool,
    /// Vertices that the buffers got already.
    pub written: u64,
}

#[derive(Clone)]
pub struct Draw<'a> {
    pub target: &'a Target,
    pub resources: Resources<'a>,
    /// By location.
    pub attributes: &'a [Option<Attribute<'a>>],
    pub topology: Topology,
    pub vertices: Vertices<'a>,
    /// A number that is not a vertex but starts a new strip.
    pub restart: bool,
    pub instances: u32,
    pub raster: &'a Raster,
    pub viewport: Rect,
    pub depth_range: (f32, f32),
    pub scissor: Rect,
    pub blend_color: [f32; 4],
    /// For the front and the back.
    pub stencil_reference: [u8; 2],
    pub line_width: f32,
    /// The target is one of several layers, and only primitives that a geometry shader made for this one are drawn.
    pub layer: Option<u32>,
    pub capture: Option<Capture<'a>>,
    /// Gets the number of primitives from a program with tessellation or a geometry shader. For all others it is known before.
    pub made: Option<&'a AtomicU64>,
    /// Counts the samples that pass.
    pub counter: Option<&'a Arc<dyn Counter>>,
}

/// Runs a compute shader.
pub struct Dispatch<'a> {
    pub resources: Resources<'a>,
    pub groups: [u32; 3],
}

/// Copies a part of a target to another one, scaled.
pub struct Blit<'a> {
    pub from: &'a Target,
    /// The number of the color to read.
    pub color: usize,
    pub to: &'a Target,
    /// Two corners. The first one can be behind the second one, which turns the picture.
    pub source: [i32; 4],
    pub place: [i32; 4],
    pub scissor: Rect,
    /// Colors of the target that are written: one bit for each.
    pub colors: u8,
    pub depth: bool,
    pub stencil: bool,
    pub smooth: bool,
}

pub trait Device: Send + Sync {
    /// The name for `GL_RENDERER`.
    fn name(&self) -> String;
    /// Whether textures keep this format. Others are unpacked before they come.
    fn keeps(&self, format: Compressed, kind: Kind) -> bool;
    fn texture(&self, description: Description) -> Result<Arc<dyn Texture>, OutOfMemory>;
    fn program(&self, linked: Arc<Linked>) -> Result<Arc<dyn Program>, String>;
    fn clear(&self, target: &Target, clear: &Clear);
    /// The error is a text for the log.
    fn draw(&self, draw: &Draw<'_>) -> Result<(), String>;
    fn dispatch(&self, dispatch: &Dispatch<'_>) -> Result<(), String>;
    fn blit(&self, blit: &Blit<'_>);
    /// A counter that starts with 0. Draws name the one that counts them.
    fn counter(&self) -> Arc<dyn Counter>;
    /// Brings what a shader has written into a buffer to the memory of the processor.
    fn fetch(&self, buffer: &Arc<Buffer>);
    fn fence(&self) -> Arc<dyn Fence>;
    /// Starts all work that waits.
    fn flush(&self);
    /// The same at the end of a picture that a window shows. `large` tells that a person sees little else.
    fn flush_picture(&self, _large: bool) {
        self.flush();
    }
    /// Waits for all work.
    fn finish(&self);
    /// The app does not need these pictures any more. Their pixels can be anything from now on.
    fn discard(&self, _target: &Target, _colors: u8, _depth: bool, _stencil: bool) {}
    /// Gives up memory that comes back by itself, because nobody has drawn for some time.
    fn rest(&self) {}
    /// Whether a graphics card draws now that [`leave`](Self::leave) gives up.
    fn has_card(&self) -> bool {
        false
    }
    /// Gives up all that comes back, also what takes long. What only this back end has goes to the memory of the processor.
    fn leave(&self) {
        self.rest();
    }
    /// Texts about changes that somebody who reads the log wants to know, such as another device.
    fn take_news(&self) -> Vec<String> {
        Vec::new()
    }
    /// Texts about commands that the system below has refused. Each of them is a fault of this crate.
    fn take_errors(&self) -> Vec<String> {
        Vec::new()
    }
    /// How many times a graphics card has gone away with all pictures on it: its driver has started again, it has no memory
    /// left, or somebody has pulled it out.
    fn losses(&self) -> u32 {
        0
    }
}
