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
    /// `String.equals`.
    SameText,
    /// Adds one character to a string builder.
    AppendChar,
    GetClass,
    /// `Thread.currentThread`.
    CurrentThread,
    /// The number that `System.identityHashCode` gives.
    IdentityHash,
    /// The object behind a `java.lang.ref.Reference`.
    Referent,
    /// `Unsafe` with an object and an offset, by the letter of the type.
    Read(u8),
    ReadVolatile(u8),
    WriteVolatile(u8),
    CompareAndSet(u8),
    GetAndAdd(u8),
    GetAndSet(u8),
}

/// The operation for a method of `Unsafe` in either package.
fn of_unsafe(name: &str) -> Option<Op> {
    // The first ones have several types in their names.
    let typed = |rest: &str| match rest {
        "Int" => Some(b'I'),
        "Long" => Some(b'J'),
        "Object" | "Reference" => Some(b'L'),
        _ => None,
    };
    let after = |start: &str| typed(name.strip_prefix(start)?);
    if let Some(letter) = after("compareAndSwap").or_else(|| after("compareAndSet")) {
        return Some(Op::CompareAndSet(letter));
    }
    if let Some(letter) = after("getAndAdd").filter(|l| *l != b'L') {
        return Some(Op::GetAndAdd(letter));
    }
    if let Some(letter) = after("getAndSet") {
        return Some(Op::GetAndSet(letter));
    }
    if let Some(name) = name.strip_suffix("Volatile") {
        let read = name.strip_prefix("get").and_then(typed).map(Op::ReadVolatile);
        return read.or_else(|| name.strip_prefix("put").and_then(typed).map(Op::WriteVolatile));
    }
    after("get").map(Op::Read)
}

impl Op {
    /// The operation for a method of `VarHandle`, by the letter of the type of its values, and how many values it takes. Each
    /// one has the strongest order, which all of them allow.
    pub fn of_variable(name: &str, letter: u8) -> Option<(Op, usize)> {
        if !matches!(letter, b'I' | b'J' | b'L') {
            return None;
        }
        Some(match name {
            "get" | "getVolatile" | "getAcquire" | "getOpaque" => (Op::ReadVolatile(letter), 0),
            "set" | "setVolatile" | "setRelease" | "setOpaque" => (Op::WriteVolatile(letter), 1),
            "getAndSet" | "getAndSetAcquire" | "getAndSetRelease" => (Op::GetAndSet(letter), 1),
            "getAndAdd" | "getAndAddAcquire" | "getAndAddRelease" if letter != b'L' => (Op::GetAndAdd(letter), 1),
            "compareAndSet" => (Op::CompareAndSet(letter), 2),
            name if name.starts_with("weakCompareAndSet") => (Op::CompareAndSet(letter), 2),
            _ => return None,
        })
    }

    /// The operation for a method of the core library that does exactly the same.
    pub fn of(method: &Method) -> Option<Op> {
        let class = method.class();
        let full = class.descriptor();
        // A method of the same name with an address has no object.
        if matches!(full, b"Lsun/misc/Unsafe;" | b"Ljdk/internal/misc/Unsafe;")
            && class.is_from_platform()
            && !method.is_static()
            && method.descriptor().starts_with("(Ljava/lang/Object;J")
        {
            return of_unsafe(&method.name());
        }
        let name = full.strip_prefix(b"Ljava/lang/")?;
        // Only these classes have such methods, so the names of most methods need no look.
        if !matches!(name, b"Math;" | b"StrictMath;" | b"Float;" | b"Double;" | b"Integer;" | b"Long;" | b"String;" | b"Object;" | b"System;" | b"Thread;" | b"ref/Reference;" | b"AbstractStringBuilder;")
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
            (b"String;", "equals", "(Ljava/lang/Object;)Z") => Op::SameText,
            (b"AbstractStringBuilder;", "append", "(C)Ljava/lang/AbstractStringBuilder;") => Op::AppendChar,
            (b"Object;", "getClass", "()Ljava/lang/Class;") => Op::GetClass,
            (b"Object;" | b"System;", "identityHashCode", _) => Op::IdentityHash,
            (b"Thread;", "currentThread", _) => Op::CurrentThread,
            (b"ref/Reference;", "getReferent", _) => Op::Referent,
            _ => return None,
        })
    }

    /// True if the operation never calls anything on its normal way.
    pub fn is_quiet(self) -> bool {
        !matches!(self, Op::CharAt | Op::AppendChar | Op::SameText | Op::Read(b'J'))
    }
}
