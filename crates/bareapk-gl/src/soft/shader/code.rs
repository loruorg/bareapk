//! Shaders as a list of small steps. Each step works on four vertices, pixels or invocations at once.
//!
//! A register has 32 bits for each of the four. Truth is a register with all bits set. Branches become masks, and a step
//! that skips others when nobody needs them. The interpreter and the compiler both start from here.

/// A register.
pub type Reg = u32;
/// One number for each of the four.
pub type Lanes = [u32; 4];
/// A place that others jump to.
pub type Label = u32;

pub const TRUE: u32 = u32::MAX;

/// Steps with one operand.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum One {
    Not,
    Neg,
    Abs,
    Sqrt,
    Ceil,
    Floor,
    Trunc,
    /// To the nearest whole number, and to the even one of two.
    Round,
    INeg,
    IAbs,
    FromInt,
    FromUint,
    /// Numbers that do not fit become the nearest one that does.
    ToInt,
    ToUint,
    /// The difference to the pixel beside, or to the one above or below.
    SlopeX,
    SlopeY,
    // The steps from here on have no instruction on most processors.
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Sinh,
    Cosh,
    Tanh,
    Asinh,
    Acosh,
    Atanh,
    Exp,
    Exp2,
    Log,
    Log2,
    CountOnes,
    ReverseBits,
    FirstLow,
    FirstHighInt,
    FirstHighUint,
    PackHalf,
    PackSnorm16,
    PackUnorm16,
    PackSnorm8,
    PackUnorm8,
    UnpackHalfLow,
    UnpackHalfHigh,
}

impl One {
    /// Every processor does it in one or two instructions.
    pub fn is_plain(self) -> bool {
        (self as u8) < One::Sin as u8
    }
}

/// Steps with two operands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Two {
    Add,
    Sub,
    Mul,
    Div,
    Min,
    Max,
    Less,
    LessEqual,
    Equal,
    NotEqual,
    IAdd,
    ISub,
    IMul,
    IMin,
    IMax,
    UMin,
    UMax,
    ILess,
    ILessEqual,
    ULess,
    ULessEqual,
    IEqual,
    INotEqual,
    And,
    Or,
    Xor,
    /// The first one without the bits of the second one.
    AndNot,
    // The steps from here on have no instruction for four numbers on most processors.
    ShiftLeft,
    ShiftRightInt,
    ShiftRightUint,
    IDiv,
    IRem,
    UDiv,
    URem,
    Rem,
    Pow,
    Atan2,
}

impl Two {
    pub fn is_plain(self) -> bool {
        (self as u8) < Two::ShiftLeft as u8
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Atomic {
    Add,
    And,
    Or,
    Xor,
    IMin,
    IMax,
    UMin,
    UMax,
    Exchange,
    CompareExchange,
}

/// How a texture is read.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Look {
    Sample {
        level: Level,
        compare: bool,
        /// Collects one component of four texels.
        gather: Option<u8>,
    },
    /// One texel by its numbers. The level or the sample is argument [`LEVEL`].
    Fetch,
    Size,
    Levels,
    Layers,
    /// Six layers of the picture are one cube.
    Cubes,
    Samples,
    /// The same for pictures that a shader writes.
    StoredFetch,
    StoredSize,
    StoredLayers,
    Store,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    /// From the slopes of the coordinates.
    Auto,
    Zero,
    Exact,
    Bias,
    Slopes,
}

/// Places of the arguments of a [`Look`].
pub const PLACE: usize = 0;
pub const LAYER: usize = 3;
pub const REFERENCE: usize = 4;
pub const LEVEL: usize = 5;
pub const SLOPE_X: usize = 6;
pub const SLOPE_Y: usize = 9;
pub const OFFSET: usize = 12;
/// The four numbers to store.
pub const VALUE: usize = 6;
pub const LOOK_ARGUMENTS: usize = 16;

/// A question to a texture.
#[derive(Clone, PartialEq, Debug)]
pub struct Call {
    pub look: Look,
    /// The number of the sampler or of the image.
    pub slot: u32,
    pub arguments: [Option<Reg>; LOOK_ARGUMENTS],
    pub to: [Option<Reg>; 4],
    /// Those of the four that change something. None for all that run.
    pub mask: Option<Reg>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Step {
    Constant {
        to: Reg,
        bits: u32,
    },
    Copy {
        to: Reg,
        from: Reg,
    },
    One {
        step: One,
        to: Reg,
        a: Reg,
    },
    Two {
        step: Two,
        to: Reg,
        a: Reg,
        b: Reg,
    },
    /// One of the three shifts, by the same number of bits for all.
    Shift {
        step: Two,
        to: Reg,
        a: Reg,
        by: u8,
    },
    Select {
        to: Reg,
        mask: Reg,
        yes: Reg,
        no: Reg,
    },
    Input {
        to: Reg,
        at: u32,
    },
    Output {
        at: u32,
        from: Reg,
    },
    /// Memory of the four alone, in units of [`Lanes`].
    Load {
        to: Reg,
        at: u32,
    },
    Store {
        at: u32,
        from: Reg,
        mask: Option<Reg>,
    },
    /// The same with a number from a register, which is less than `count`.
    LoadAt {
        to: Reg,
        first: u32,
        index: Reg,
        count: u32,
    },
    StoreAt {
        first: u32,
        index: Reg,
        count: u32,
        from: Reg,
        mask: Option<Reg>,
    },
    /// The same number for all, from a place in a buffer that always exists.
    Uniform {
        to: Reg,
        buffer: u32,
        at: u32,
    },
    /// `at` counts bytes. What lies behind the end is zero.
    LoadBuffer {
        to: Reg,
        buffer: u32,
        at: Reg,
    },
    StoreBuffer {
        buffer: u32,
        at: Reg,
        from: Reg,
        mask: Reg,
    },
    /// Bytes of a buffer.
    BufferSize {
        to: Reg,
        buffer: u32,
    },
    Atomic {
        step: Atomic,
        to: Reg,
        buffer: u32,
        at: Reg,
        value: Reg,
        compare: Reg,
        mask: Reg,
    },
    /// A question from the list of the code.
    Look(u32),
    /// Goes on at the label when no bit of the mask is set.
    SkipUnless {
        mask: Reg,
        to: Label,
    },
    Label(Label),
    /// Goes back to the label while a bit of the mask is set.
    Repeat {
        mask: Reg,
        to: Label,
    },
    /// Waits for all others of the group. The number says where to go on.
    Barrier(u32),
}

/// Numbers of buffers.
pub const FIRST_STORAGE: u32 = 64;
/// Memory that a group of invocations shares.
pub const SHARED: u32 = 127;
/// The three buffers between two stages.
pub const FIRST_BETWEEN: u32 = SHARED - 3;
pub const BUFFERS: usize = 128;

/// Places of inputs and outputs: four for each location, then those with a name.
pub const LOCATIONS: u32 = 32;
pub const NAMED: u32 = LOCATIONS * 4;
pub mod input {
    use super::NAMED;
    /// Four numbers.
    pub const POSITION: u32 = NAMED;
    pub const FRONT: u32 = NAMED + 4;
    /// Two numbers.
    pub const POINT: u32 = NAMED + 5;
    pub const SAMPLE: u32 = NAMED + 7;
    pub const COVERAGE: u32 = NAMED + 8;
    pub const PRIMITIVE: u32 = NAMED + 9;
    pub const VERTEX: u32 = NAMED + 10;
    pub const INSTANCE: u32 = NAMED + 11;
    /// Those of the four that count. The others only help.
    pub const LIVE: u32 = NAMED + 12;
    /// Three numbers each.
    pub const GROUPS: u32 = NAMED + 13;
    pub const GROUP: u32 = NAMED + 16;
    pub const LOCAL: u32 = NAMED + 19;
    pub const GLOBAL: u32 = NAMED + 22;
    pub const LOCAL_INDEX: u32 = NAMED + 25;
    pub const COUNT: usize = NAMED as usize + 26;
}
pub mod output {
    use super::NAMED;
    /// Four numbers.
    pub const POSITION: u32 = NAMED;
    pub const POINT_SIZE: u32 = NAMED + 4;
    pub const DEPTH: u32 = NAMED + 5;
    pub const COVERAGE: u32 = NAMED + 6;
    /// Those of the four that the shader has thrown away.
    pub const GONE: u32 = NAMED + 7;
    pub const COUNT: usize = NAMED as usize + 8;
}

/// A shader.
#[derive(Clone, Debug, Default)]
pub struct Code {
    pub steps: Vec<Step>,
    pub calls: Vec<Call>,
    pub registers: u32,
    pub labels: u32,
    /// [`Lanes`] of memory for the four alone.
    pub memory: u32,
    /// Bytes that the shader reads from uniform buffers at fixed places.
    pub uniforms: Vec<u32>,
    /// Bytes that a group shares.
    pub shared: u32,
    pub barriers: u32,
    /// Bits for the inputs and outputs that are used.
    pub inputs: Places,
    pub outputs: Places,
    /// It can throw pixels away.
    pub discards: bool,
    pub local_size: [u32; 3],
    /// Depth and stencil are tested before the shader runs, whatever it does.
    pub early_tests: bool,
}

/// A set of places.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Places([u64; 3]);

impl Places {
    pub fn add(&mut self, at: u32) {
        self.0[at as usize / 64] |= 1 << (at % 64);
    }

    pub fn has(&self, at: u32) -> bool {
        self.0[at as usize / 64] >> (at % 64) & 1 != 0
    }
}
