//! Methods that machine instructions can stand for.

use bareapk_vm::Method;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Sqrt,
    /// The absolute value of any number type.
    Abs,
    Floor,
    Ceil,
    /// To the next integer, halves to the even one.
    Rint,
    /// The high half of a product.
    MultiplyHigh,
    /// The same bits as another type.
    Bits,
    CountOnes,
    LeadingZeros,
    TrailingZeros,
    ReverseBytes,
    CharAt,
    GetClass,
}

impl Op {
    /// The operation for a method of the core library that does exactly the same.
    pub fn of(method: &Method) -> Option<Op> {
        let class = method.class();
        let name = class.descriptor().strip_prefix(b"Ljava/lang/")?;
        // Only these classes have such methods, so the names of most methods need no look.
        if !matches!(name, b"Math;" | b"StrictMath;" | b"Float;" | b"Double;" | b"Integer;" | b"Long;" | b"String;" | b"Object;")
            || !class.is_from_platform()
        {
            return None;
        }
        Some(match (name, &*method.name(), method.descriptor().as_str()) {
            (b"Math;" | b"StrictMath;", "sqrt", "(D)D") => Op::Sqrt,
            (b"Math;" | b"StrictMath;", "abs", _) => Op::Abs,
            (b"Math;" | b"StrictMath;", "floor", "(D)D") => Op::Floor,
            (b"Math;" | b"StrictMath;", "ceil", "(D)D") => Op::Ceil,
            (b"Math;" | b"StrictMath;", "rint", "(D)D") => Op::Rint,
            (b"Math;", "multiplyHigh", "(JJ)J") => Op::MultiplyHigh,
            (b"Float;", "floatToRawIntBits" | "intBitsToFloat", _) => Op::Bits,
            (b"Double;", "doubleToRawLongBits" | "longBitsToDouble", _) => Op::Bits,
            (b"Integer;" | b"Long;", "bitCount", _) => Op::CountOnes,
            (b"Integer;" | b"Long;", "numberOfLeadingZeros", _) => Op::LeadingZeros,
            (b"Integer;" | b"Long;", "numberOfTrailingZeros", _) => Op::TrailingZeros,
            (b"Integer;" | b"Long;", "reverseBytes", _) => Op::ReverseBytes,
            (b"String;", "charAt", "(I)C") => Op::CharAt,
            (b"Object;", "getClass", "()Ljava/lang/Class;") => Op::GetClass,
            _ => return None,
        })
    }

    /// True if the operation never calls anything on its normal way.
    pub fn is_quiet(self) -> bool {
        self != Op::CharAt
    }
}
