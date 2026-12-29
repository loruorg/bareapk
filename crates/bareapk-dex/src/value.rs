use crate::error::{Error, Result};
use crate::reader::Reader;

/// Values that contain values are limited to this depth, so a damaged file cannot use up the stack.
const MAX_DEPTH: u32 = 64;

/// A constant of the file: a static field's first value, an annotation member or a call site argument.
#[derive(Clone, Copy, Debug)]
pub enum Value<'a> {
    Byte(i8),
    Short(i16),
    Char(u16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    Boolean(bool),
    Null,
    MethodType(u32),
    MethodHandle(u32),
    String(u32),
    Type(u32),
    Field(u32),
    Method(u32),
    Enum(u32),
    Array(EncodedArray<'a>),
    Annotation(EncodedAnnotation<'a>),
}

/// An array of values, decoded while it is walked.
#[derive(Clone, Copy, Debug)]
pub struct EncodedArray<'a> {
    r: Option<Reader<'a>>,
    len: u32,
}

/// An annotation: its type, and names with values.
#[derive(Clone, Copy, Debug)]
pub struct EncodedAnnotation<'a> {
    pub ty: u32,
    pub len: u32,
    r: Reader<'a>,
}

impl<'a> Value<'a> {
    pub(crate) fn read(r: &mut Reader<'a>, depth: u32) -> Result<Self> {
        let head = r.u8()?;
        let arg = usize::from(head >> 5);
        let size = arg + 1;
        let fits = |max: usize| if size <= max { Ok(size) } else { Err(r.invalid()) };
        Ok(match head & 0x1f {
            0x00 => Value::Byte({
                fits(1)?;
                r.u8()? as i8
            }),
            0x02 => Value::Short({
                let n = fits(2)?;
                r.sized_signed(n)? as i16
            }),
            0x03 => Value::Char({
                let n = fits(2)?;
                r.sized_unsigned(n, None)? as u16
            }),
            0x04 => Value::Int({
                let n = fits(4)?;
                r.sized_signed(n)? as i32
            }),
            0x06 => Value::Long(r.sized_signed(size)?),
            0x10 => Value::Float(f32::from_bits({
                let n = fits(4)?;
                r.sized_unsigned(n, Some(32))? as u32
            })),
            0x11 => Value::Double(f64::from_bits(r.sized_unsigned(size, Some(64))?)),
            kind @ 0x15..=0x1b => {
                let n = fits(4)?;
                let index = r.sized_unsigned(n, None)? as u32;
                match kind {
                    0x15 => Value::MethodType(index),
                    0x16 => Value::MethodHandle(index),
                    0x17 => Value::String(index),
                    0x18 => Value::Type(index),
                    0x19 => Value::Field(index),
                    0x1a => Value::Method(index),
                    _ => Value::Enum(index),
                }
            }
            0x1c => {
                let array = EncodedArray::inline(r)?;
                array.skip(r, depth + 1)?;
                Value::Array(array)
            }
            0x1d => {
                let annotation = EncodedAnnotation::read(r)?;
                annotation.skip(r, depth + 1)?;
                Value::Annotation(annotation)
            }
            0x1e => Value::Null,
            0x1f if arg <= 1 => Value::Boolean(arg == 1),
            _ => return Err(r.invalid()),
        })
    }
}

fn deeper(r: &Reader<'_>, depth: u32) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(Error::Invalid { what: "values that contain each other too deeply", offset: r.pos() });
    }
    Ok(())
}

impl<'a> EncodedArray<'a> {
    pub(crate) fn read(data: &'a [u8], off: u32) -> Result<Self> {
        if off == 0 {
            return Ok(EncodedArray { r: None, len: 0 });
        }
        EncodedArray::inline(&mut Reader::new(data, off as usize, "encoded values"))
    }

    fn inline(r: &mut Reader<'a>) -> Result<Self> {
        let len = r.uleb()?;
        Ok(EncodedArray { r: Some(*r), len })
    }

    fn skip(&self, r: &mut Reader<'a>, depth: u32) -> Result<()> {
        deeper(r, depth)?;
        for _ in 0..self.len {
            Value::read(r, depth)?;
        }
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Stops after the first damaged value.
    pub fn iter(&self) -> impl Iterator<Item = Result<Value<'a>>> + use<'a> {
        let (mut r, mut left) = (self.r, self.len);
        std::iter::from_fn(move || {
            let r = r.as_mut().filter(|_| left > 0)?;
            left -= 1;
            let value = Value::read(r, 0);
            if value.is_err() {
                left = 0;
            }
            Some(value)
        })
    }
}

impl<'a> EncodedAnnotation<'a> {
    pub(crate) fn read(r: &mut Reader<'a>) -> Result<Self> {
        let ty = r.uleb()?;
        let len = r.uleb()?;
        Ok(EncodedAnnotation { ty, len, r: *r })
    }

    fn skip(&self, r: &mut Reader<'a>, depth: u32) -> Result<()> {
        deeper(r, depth)?;
        for _ in 0..self.len {
            r.uleb()?;
            Value::read(r, depth)?;
        }
        Ok(())
    }

    /// Pairs of a string index (the member's name) and a value. Stops after the first damaged one.
    pub fn elements(&self) -> impl Iterator<Item = Result<(u32, Value<'a>)>> + use<'a> {
        let (mut r, mut left) = (self.r, self.len);
        std::iter::from_fn(move || {
            if left == 0 {
                return None;
            }
            left -= 1;
            let element = r.uleb().and_then(|name| Ok((name, Value::read(&mut r, 0)?)));
            if element.is_err() {
                left = 0;
            }
            Some(element)
        })
    }
}
