//! The operations of vector instructions, as fields of [`super::inst::Inst`].

use super::inst::Round;

/// Vector operations on three registers with lanes of one size.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum V3 {
    Shadd,
    Uhadd,
    Sqadd,
    Uqadd,
    Srhadd,
    Urhadd,
    And,
    Bic,
    Orr,
    Orn,
    Eor,
    Bsl,
    Bit,
    Bif,
    Shsub,
    Uhsub,
    Sqsub,
    Uqsub,
    Cmgt,
    Cmhi,
    Cmge,
    Cmhs,
    Sshl,
    Ushl,
    Sqshl,
    Uqshl,
    Srshl,
    Urshl,
    Sqrshl,
    Uqrshl,
    Smax,
    Umax,
    Smin,
    Umin,
    Sabd,
    Uabd,
    Saba,
    Uaba,
    Add,
    Sub,
    Cmtst,
    Cmeq,
    Mla,
    Mls,
    Mul,
    Pmul,
    Smaxp,
    Umaxp,
    Sminp,
    Uminp,
    Sqdmulh,
    Sqrdmulh,
    Addp,
    Sqrdmlah,
    Sqrdmlsh,
}

/// Floating point vector operations on three registers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum V3Fp {
    MaxNm,
    Mla,
    Add,
    Mulx,
    CmEq,
    Max,
    Recps,
    MinNm,
    Mls,
    Sub,
    Min,
    Rsqrts,
    MaxNmp,
    Addp,
    Mul,
    CmGe,
    AcGe,
    Maxp,
    Div,
    MinNmp,
    Abd,
    CmGt,
    AcGt,
    Minp,
}

/// Vector operations where the result or one operand has lanes of double size.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum V3Wide {
    Saddl,
    Uaddl,
    Saddw,
    Uaddw,
    Ssubl,
    Usubl,
    Ssubw,
    Usubw,
    Addhn,
    Raddhn,
    Sabal,
    Uabal,
    Subhn,
    Rsubhn,
    Sabdl,
    Uabdl,
    Smlal,
    Umlal,
    Sqdmlal,
    Smlsl,
    Umlsl,
    Sqdmlsl,
    Smull,
    Umull,
    Sqdmull,
    Pmull,
}

/// Vector operations on one register.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum V2 {
    Rev64,
    Rev32,
    Rev16,
    Saddlp,
    Uaddlp,
    Suqadd,
    Usqadd,
    Cls,
    Clz,
    Cnt,
    Not,
    Rbit,
    Sadalp,
    Uadalp,
    Sqabs,
    Sqneg,
    Cmgt0,
    Cmge0,
    Cmeq0,
    Cmle0,
    Cmlt0,
    Abs,
    Neg,
    Xtn,
    Sqxtun,
    Shll,
    Sqxtn,
    Uqxtn,
    Urecpe,
    Ursqrte,
}

/// Floating point vector operations on one register.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum V2Fp {
    Cvtn,
    Cvtxn,
    Cvtl,
    Rint(Round),
    RintCurrent { exact: bool },
    ToInt { round: Round, unsigned: bool },
    FromInt { unsigned: bool },
    CmGt0,
    CmGe0,
    CmEq0,
    CmLe0,
    CmLt0,
    Abs,
    Neg,
    Recpe,
    Rsqrte,
    Recpx,
    Sqrt,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Across {
    Saddlv,
    Uaddlv,
    Smaxv,
    Umaxv,
    Sminv,
    Uminv,
    Addv,
    FmaxNmv,
    FminNmv,
    Fmaxv,
    Fminv,
}

/// Shifts by a constant.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VShift {
    Sshr,
    Ushr,
    Ssra,
    Usra,
    Srshr,
    Urshr,
    Srsra,
    Ursra,
    Sri,
    Shl,
    Sli,
    Sqshlu,
    Sqshl,
    Uqshl,
    Shrn,
    Rshrn,
    Sqshrn,
    Uqshrn,
    Sqrshrn,
    Uqrshrn,
    Sqshrun,
    Sqrshrun,
    Sshll,
    Ushll,
    /// Fixed point to floating point and back; the shift is the number of fraction bits.
    Scvtf,
    Ucvtf,
    Fcvtzs,
    Fcvtzu,
}

/// Operations with one lane of the last register.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VIndexed {
    Same(V3),
    Fp(V3Fp),
    Wide(V3Wide),
    Dot { unsigned: bool },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VImmediate {
    Mov,
    Orr,
    Bic,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Permute {
    Uzp1,
    Trn1,
    Zip1,
    Uzp2,
    Trn2,
    Zip2,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Crypto {
    Aese,
    Aesd,
    Aesmc,
    Aesimc,
    Sha1h,
    Sha1su1,
    Sha256su0,
    Sha1c,
    Sha1p,
    Sha1m,
    Sha1su0,
    Sha256h,
    Sha256h2,
    Sha256su1,
}
