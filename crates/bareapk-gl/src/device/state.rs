//! Settings of the steps after the shaders.

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Topology {
    Points,
    Lines,
    LineLoop,
    LineStrip,
    Triangles,
    TriangleStrip,
    TriangleFan,
    LinesAdjacency,
    LineStripAdjacency,
    TrianglesAdjacency,
    TriangleStripAdjacency,
    /// Patches with this number of corners.
    Patches(u8),
}

impl Topology {
    /// Vertices of each primitive that is drawn. Neighbours do not count.
    pub fn corners(self) -> usize {
        match self {
            Self::Points => 1,
            Self::Lines
            | Self::LineLoop
            | Self::LineStrip
            | Self::LinesAdjacency
            | Self::LineStripAdjacency => 2,
            _ => 3,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Compare {
    Never,
    #[default]
    Less,
    Equal,
    LessEqual,
    Greater,
    NotEqual,
    GreaterEqual,
    Always,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum BlendFactor {
    #[default]
    Zero,
    One,
    SrcColor,
    OneMinusSrcColor,
    DstColor,
    OneMinusDstColor,
    SrcAlpha,
    OneMinusSrcAlpha,
    DstAlpha,
    OneMinusDstAlpha,
    Constant,
    OneMinusConstant,
    ConstantAlpha,
    OneMinusConstantAlpha,
    SrcAlphaSaturate,
}

impl BlendFactor {
    pub fn is_constant_color(self) -> bool {
        matches!(self, Self::Constant | Self::OneMinusConstant)
    }

    pub fn is_constant_alpha(self) -> bool {
        matches!(self, Self::ConstantAlpha | Self::OneMinusConstantAlpha)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum BlendEquation {
    #[default]
    Add,
    Subtract,
    ReverseSubtract,
    Min,
    Max,
}

/// How a new color joins the one that is there: first for red, green and blue, then for alpha.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Blend {
    pub source: [BlendFactor; 2],
    pub target: [BlendFactor; 2],
    pub equation: [BlendEquation; 2],
}

impl Default for Blend {
    fn default() -> Self {
        Self {
            source: [BlendFactor::One; 2],
            target: [BlendFactor::Zero; 2],
            equation: [BlendEquation::Add; 2],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum StencilOp {
    #[default]
    Keep,
    Zero,
    Replace,
    Increment,
    IncrementWrap,
    Decrement,
    DecrementWrap,
    Invert,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct StencilSide {
    pub compare: Compare,
    pub read_mask: u8,
    pub write_mask: u8,
    pub fail: StencilOp,
    pub depth_fail: StencilOp,
    pub pass: StencilOp,
}

impl StencilSide {
    /// No sample fails, and nothing changes. The operation for a sample that fails never runs then.
    pub fn is_idle(&self) -> bool {
        let keeps = [self.depth_fail, self.pass] == [StencilOp::Keep; 2];
        self.compare == Compare::Always && (keeps || self.write_mask == 0)
    }
}

impl Default for StencilSide {
    fn default() -> Self {
        let keep = StencilOp::Keep;
        Self {
            compare: Compare::Always,
            read_mask: 255,
            write_mask: 255,
            fail: keep,
            depth_fail: keep,
            pass: keep,
        }
    }
}

/// Triangles that are not drawn.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Culled {
    Front,
    Back,
    Both,
}

/// All settings that change rarely. Back ends make one pipeline for each combination.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Raster {
    /// None where colors replace what is there.
    pub blend: [Option<Blend>; 8],
    /// Components that are written: 1 is red, 8 is alpha.
    pub color_mask: [u8; 8],
    pub cull: Option<Culled>,
    /// The front has its corners in the order of a clock.
    pub clockwise: bool,
    /// None when there is no test. Then the depth is not written.
    pub depth: Option<Compare>,
    pub depth_write: bool,
    /// Front and back.
    pub stencil: Option<[StencilSide; 2]>,
    /// The bits of the numbers of `glPolygonOffsetClamp`: the factor, the units, and how far both may go. That is not limited by 0.
    pub offset: Option<[u32; 3]>,
    pub alpha_to_coverage: bool,
    /// Samples that are written.
    pub sample_mask: u32,
    /// The fragment shader runs for each sample, as if it had asked for its number.
    pub each_sample: bool,
    /// Only the outputs of the vertices are wanted.
    pub discard: bool,
}

impl Default for Raster {
    fn default() -> Self {
        Self {
            blend: [None; 8],
            color_mask: [15; 8],
            cull: None,
            clockwise: false,
            depth: None,
            depth_write: true,
            stencil: None,
            offset: None,
            alpha_to_coverage: false,
            sample_mask: u32::MAX,
            each_sample: false,
            discard: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Filter {
    Nearest,
    Linear,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Wrap {
    Repeat,
    Clamp,
    Mirror,
    /// Outside of the texture lies the border.
    Border,
    /// Once back, then the edge.
    MirrorOnce,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SamplerState {
    pub magnify: Filter,
    pub minify: Filter,
    /// How two levels are mixed. None reads the first level only.
    pub levels: Option<Filter>,
    pub wrap: [Wrap; 3],
    /// Bits of the lowest and the highest level.
    pub lod: [u32; 2],
    pub compare: Option<Compare>,
    /// Bits of the largest ratio for slanted surfaces.
    pub anisotropy: u8,
    /// Bits of the color of the border.
    pub border: [u32; 4],
}

impl Default for SamplerState {
    fn default() -> Self {
        Self {
            magnify: Filter::Linear,
            minify: Filter::Nearest,
            levels: Some(Filter::Linear),
            wrap: [Wrap::Repeat; 3],
            lod: [(-1000.0f32).to_bits(), 1000.0f32.to_bits()],
            compare: None,
            anisotropy: 1,
            border: [0; 4],
        }
    }
}
