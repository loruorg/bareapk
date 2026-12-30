//! Arguments of the functions of OpenGL, for callers from Java and from machine code.

use std::borrow::Cow;

use bytemuck::Pod;

/// Memory of the app.
pub trait Memory {
    /// Bytes at an address. None when some of them do not exist.
    fn read(&self, at: u64, len: usize) -> Option<&[u8]>;
    /// Writes bytes. None when some of them do not exist.
    fn write(&self, at: u64, bytes: &[u8]) -> Option<()>;
    /// A text that ends with zero, without the zero.
    fn text(&self, at: u64) -> Option<Vec<u8>>;
    /// Bytes of an address in memory. Programs with 32 bits have 4.
    fn word(&self) -> usize {
        8
    }
    /// A copy of some bytes for an app that does not see the memory of this program. None when it does.
    fn lend(&self, _bytes: &[u8]) -> Gl<Option<Box<dyn Lent>>> {
        Ok(None)
    }
}

/// Bytes that belong to this program and that the app can read and write, until this is dropped.
pub trait Lent: Send + Sync {
    /// The address, as the functions of [`Memory`] take it.
    fn address(&self) -> u64;
    /// The bytes as the app has left them.
    fn read(&self) -> Option<Vec<u8>>;
}

/// Why a function ended early.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stop {
    /// For `glGetError`.
    Error(u32),
    /// The argument with this number is an address with less memory behind it than the function needs.
    Fault { argument: usize, needed: usize },
}

impl From<u32> for Stop {
    fn from(error: u32) -> Self {
        Self::Error(error)
    }
}

pub type Gl<T> = Result<T, Stop>;

pub struct Args<'a> {
    values: &'a [u64],
    /// Bytes behind each address. An address without a limit has the largest number.
    rooms: &'a [usize],
    memory: &'a dyn Memory,
}

impl<'a> Args<'a> {
    pub fn new(values: &'a [u64], rooms: &'a [usize], memory: &'a dyn Memory) -> Self {
        Self { values, rooms, memory }
    }

    pub fn memory(&self) -> &'a dyn Memory {
        self.memory
    }

    fn value(&self, i: usize) -> u64 {
        self.values.get(i).copied().unwrap_or(0)
    }

    pub fn u(&self, i: usize) -> u32 {
        self.value(i) as u32
    }

    pub fn i(&self, i: usize) -> i32 {
        self.value(i) as i32
    }

    pub fn b(&self, i: usize) -> bool {
        self.value(i) as u8 != 0
    }

    pub fn f(&self, i: usize) -> f32 {
        f32::from_bits(self.u(i))
    }

    /// A number with 64 bits, or an address.
    pub fn l(&self, i: usize) -> i64 {
        self.value(i) as i64
    }

    pub fn address(&self, i: usize) -> u64 {
        self.value(i)
    }

    pub fn room(&self, i: usize) -> usize {
        self.rooms.get(i).copied().unwrap_or(usize::MAX)
    }

    pub fn is_null(&self, i: usize) -> bool {
        self.value(i) == 0
    }

    pub fn bytes(&self, i: usize, len: usize) -> Gl<&'a [u8]> {
        self.bytes_at(i, 0, len)
    }

    /// Bytes behind an address, some way after its start.
    pub fn bytes_at(&self, i: usize, skip: usize, len: usize) -> Gl<&'a [u8]> {
        if len == 0 {
            return Ok(&[]);
        }
        let fault = Stop::Fault { argument: i, needed: skip.saturating_add(len) };
        let fits = skip.checked_add(len).is_some_and(|end| end <= self.room(i)) && !self.is_null(i);
        let found = if fits { self.memory.read(self.value(i) + skip as u64, len) } else { None };
        found.ok_or(fault)
    }

    /// Numbers behind an address, copied only when they do not lie at a multiple of their size.
    pub fn list<T: Pod>(&self, i: usize, count: usize) -> Gl<Cow<'a, [T]>> {
        let bytes = self.bytes(i, count.saturating_mul(size_of::<T>()))?;
        Ok(match bytemuck::try_cast_slice(bytes) {
            Ok(list) => Cow::Borrowed(list),
            Err(_) => {
                Cow::Owned(bytes.chunks_exact(size_of::<T>()).map(bytemuck::pod_read_unaligned).collect())
            }
        })
    }

    pub fn put_bytes(&self, i: usize, skip: usize, bytes: &[u8]) -> Gl<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let needed = skip.saturating_add(bytes.len());
        let fits = needed <= self.room(i) && !self.is_null(i);
        let done = if fits { self.memory.write(self.value(i) + skip as u64, bytes) } else { None };
        done.ok_or(Stop::Fault { argument: i, needed })
    }

    pub fn put<T: Pod>(&self, i: usize, list: &[T]) -> Gl<()> {
        self.put_bytes(i, 0, bytemuck::cast_slice(list))
    }

    /// Writes a number if the caller wants it.
    pub fn put_if<T: Pod>(&self, i: usize, value: T) -> Gl<()> {
        if self.is_null(i) { Ok(()) } else { self.put(i, &[value]) }
    }

    pub fn text(&self, i: usize) -> Gl<String> {
        let found = if self.is_null(i) { None } else { self.memory.text(self.value(i)) };
        let text = found.ok_or(Stop::Fault { argument: i, needed: 1 })?;
        Ok(String::from_utf8_lossy(&text).into_owned())
    }

    /// Reads the text behind one of several addresses, as `glShaderSource` has them.
    pub fn text_of_pointer(&self, i: usize, index: usize, len: Option<usize>) -> Gl<Vec<u8>> {
        let word = self.memory.word();
        let fault = Stop::Fault { argument: i, needed: word * (index + 1) };
        let mut at = [0; 8];
        at[..word].copy_from_slice(self.bytes_at(i, word * index, word)?);
        let at = u64::from_le_bytes(at);
        match len {
            _ if at == 0 => Err(fault),
            Some(0) => Ok(Vec::new()),
            Some(len) => self.memory.read(at, len).map(<[u8]>::to_vec).ok_or(fault),
            None => self.memory.text(at).ok_or(fault),
        }
    }

    /// Writes an address.
    pub fn put_address(&self, i: usize, address: u64) -> Gl<()> {
        self.put_bytes(i, 0, &address.to_le_bytes()[..self.memory.word()])
    }

    /// Writes a text with a zero at its end into `room` bytes, and its length without the zero.
    pub fn put_text(&self, i: usize, room: i32, length: usize, text: &str) -> Gl<()> {
        let Ok(room) = usize::try_from(room) else { return Err(Stop::Error(crate::gl::INVALID_VALUE)) };
        let len = text.len().min(room.saturating_sub(1));
        if room > 0 && !self.is_null(i) {
            let mut bytes = text.as_bytes()[..len].to_vec();
            bytes.push(0);
            self.put_bytes(i, 0, &bytes)?;
        }
        self.put_if(length, if room == 0 { 0 } else { len as i32 })
    }
}
