//! Bytes from and to streams, files and buffers of Java.

use bareapk_vm::{Env, Ref, Thrown};

const CHUNK: usize = 16 * 1024;

/// An `OutputStream` with the array that carries bytes to it.
pub(super) struct JavaOutput<'a> {
    env: &'a Env,
    stream: Ref,
    storage: Ref,
}

impl<'a> JavaOutput<'a> {
    pub fn new(env: &'a Env, stream: Ref, storage: Ref) -> Self {
        Self { env, stream, storage }
    }

    /// Writes everything, then flushes the stream.
    pub fn write(&self, bytes: &[u8]) -> Result<(), Thrown> {
        let env = self.env;
        let storage = env.elements::<i8>(self.storage)?;
        if storage.is_empty() {
            return Err(env.throw_argument("the array for the stream is empty"));
        }
        for part in bytes.chunks(storage.len()) {
            storage.write(0, bytemuck::cast_slice(part));
            let len = part.len() as i32;
            env.call::<()>(self.stream, "write", "([BII)V", (self.storage, 0, len))?;
        }
        env.call(self.stream, "flush", "()V", ())
    }
}

/// Reads an `InputStream` to its end. `storage` is an array that carries the bytes, or null.
pub(super) fn read_all(env: &Env, stream: Ref, storage: Ref) -> Result<Vec<u8>, Thrown> {
    let storage = match storage.non_null().filter(|s| env.array_len(*s) > 0) {
        Some(storage) => storage,
        None => env.new_array::<i8>(CHUNK)?,
    };
    let elements = env.elements::<i8>(storage)?;
    let mut out: Vec<u8> = Vec::new();
    loop {
        let count: i32 =
            env.call(stream, "read", "([BII)I", (storage, 0, elements.len() as i32))?;
        let Ok(count) = usize::try_from(count) else { return Ok(out) };
        let count = count.min(elements.len());
        let start = out.len();
        out.resize(start + count, 0);
        elements.read(0, bytemuck::cast_slice_mut(&mut out[start..]));
    }
}

/// The memory of a `java.nio.Buffer` between its position and its limit.
pub(super) struct BufferPart {
    at: *mut u8,
    len: usize,
}

impl BufferPart {
    pub fn new(env: &Env, buffer: Ref) -> Result<Self, Thrown> {
        let position = env.field::<i32>(buffer, "position")?.max(0) as usize;
        let limit = env.field::<i32>(buffer, "limit")?.max(0) as usize;
        let shift = env.field::<i32>(buffer, "_elementSizeShift")? as u32 & 3;
        let len = limit.saturating_sub(position) << shift;
        let address = env.field::<i64>(buffer, "address")?;
        if address != 0 {
            return Ok(Self { at: (address as usize + (position << shift)) as *mut u8, len });
        }
        const ACCESS: &str = "java/nio/NIOAccess";
        let array: Ref =
            env.call_static(ACCESS, "getBaseArray", "(Ljava/nio/Buffer;)Ljava/lang/Object;", (buffer,))?;
        if array.is_null() {
            return Err(env.throw_argument("the buffer has no memory that can be reached"));
        }
        let offset: i32 =
            env.call_static(ACCESS, "getBaseArrayOffset", "(Ljava/nio/Buffer;)I", (buffer,))?;
        let (start, size) = match env.class_of(array).name().as_ref() {
            "[S" => part::<i16>(env, array)?,
            "[C" => part::<u16>(env, array)?,
            "[I" => part::<i32>(env, array)?,
            "[F" => part::<f32>(env, array)?,
            "[J" => part::<i64>(env, array)?,
            "[D" => part::<f64>(env, array)?,
            _ => part::<i8>(env, array)?,
        };
        let offset = (offset.max(0) as usize).min(size);
        Ok(Self { at: start.wrapping_add(offset), len: len.min(size - offset) })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// Copies out. The caller holds a reference to the buffer in a native method, so its memory is alive.
    pub fn read(&self, to: &mut [u8]) {
        let count = to.len().min(self.len);
        // SAFETY: `at` has `len` bytes for as long as the buffer lives, and it is an argument of the running method.
        unsafe { std::ptr::copy_nonoverlapping(self.at, to.as_mut_ptr(), count) };
    }

    /// Copies in, as [`read`](Self::read) copies out.
    pub fn write(&self, from: &[u8]) {
        let count = from.len().min(self.len);
        // SAFETY: as in `read`.
        unsafe { std::ptr::copy_nonoverlapping(from.as_ptr(), self.at, count) };
    }

    pub fn to_vec(&self) -> Vec<u8> {
        let mut out = vec![0; self.len];
        self.read(&mut out);
        out
    }
}

/// The first byte and the number of bytes of an array.
fn part<T: bareapk_vm::JavaType>(env: &Env, array: Ref) -> Result<(*mut u8, usize), Thrown> {
    let elements = env.elements::<T>(array)?;
    Ok((elements.as_ptr().cast(), elements.len() * size_of::<T>()))
}
