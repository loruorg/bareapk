//! Bytes from and to streams, files and buffers of Java.

use bareapk_os::abi::SEEK_CUR;
use bareapk_vm::{Env, Ref, Thrown};
use bytes::Bytes;

use crate::natives::content::assets;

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
    let mut out = Vec::new();
    read_into(env, stream, storage, &mut out).map(|()| out)
}

/// As [`read_all`], but an exception leaves the bytes that came before it.
pub(super) fn read_into(env: &Env, stream: Ref, storage: Ref, out: &mut Vec<u8>) -> Result<(), Thrown> {
    let storage = match storage.non_null().filter(|s| env.array_len(*s) > 0) {
        Some(storage) => storage,
        None => env.new_array::<i8>(CHUNK)?,
    };
    let elements = env.elements::<i8>(storage)?;
    loop {
        let count: i32 = env.call(stream, "read", "([BII)I", (storage, 0, elements.len() as i32))?;
        let Ok(count) = usize::try_from(count) else { return Ok(()) };
        let count = count.min(elements.len());
        let start = out.len();
        out.resize(start + count, 0);
        elements.read(0, bytemuck::cast_slice_mut(&mut out[start..]));
        // The other end of a pipe can stay open after the picture.
        if ends_png(out) {
            return Ok(());
        }
    }
}

/// The bytes of a file from its present place, `length` of them or all. The place stays the same.
pub(super) fn read_descriptor(env: &Env, file: Ref, length: Option<usize>) -> Result<Vec<u8>, Thrown> {
    read_file(env, env.field(file, "descriptor")?, length)
}

/// As [`read_descriptor`], for the number of the file.
pub(super) fn read_file(env: &Env, fd: i32, length: Option<usize>) -> Result<Vec<u8>, Thrown> {
    let os = env.vm().os();
    let most = length.unwrap_or(usize::MAX);
    let done = env.blocking(|| {
        // Pipes have no place. Their bytes are gone after this, as on a device.
        let start = os.lseek(fd, 0, SEEK_CUR).ok();
        let mut out: Vec<u8> = Vec::new();
        while out.len() < most {
            let from = out.len();
            out.resize(from + CHUNK.max(from).min(most - from), 0);
            let count = match start {
                Some(start) => os.pread(fd, &mut out[from..], start as i64 + from as i64)?,
                None => os.read(fd, &mut out[from..])?,
            };
            out.truncate(from + count);
            if count == 0 || (start.is_none() && ends_png(&out)) {
                break;
            }
        }
        Ok::<_, bareapk_os::Errno>(out)
    });
    done.map_err(|e| env.throw_io(e.message()))
}

/// Whether the bytes are a whole PNG file.
fn ends_png(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG") && bytes.ends_with(b"IEND\xae\x42\x60\x82")
}

pub(super) fn is_seekable(env: &Env, file: Ref) -> Result<bool, Thrown> {
    let fd: i32 = env.field(file, "descriptor")?;
    Ok(env.vm().os().lseek(fd, 0, SEEK_CUR).is_ok())
}

/// The bytes of an open file of an `AssetManager`.
pub(super) fn read_asset(env: &Env, asset: i64) -> Result<Bytes, Thrown> {
    assets::bytes_of(env, asset).ok_or_else(|| env.throw_state("the asset was closed"))
}

/// The memory of a `java.nio.Buffer` between its position and its limit.
pub(crate) struct BufferPart {
    at: *mut u8,
    len: usize,
}

impl BufferPart {
    pub fn new(env: &Env, buffer: Ref) -> Result<Self, Thrown> {
        Self::between(env, buffer, env.field(buffer, "position")?, env.field(buffer, "limit")?)
    }

    /// The elements from one index up to another one.
    pub fn between(env: &Env, buffer: Ref, position: i32, limit: i32) -> Result<Self, Thrown> {
        let capacity = env.field::<i32>(buffer, "capacity")?;
        let limit = limit.clamp(0, capacity) as usize;
        let position = (position.max(0) as usize).min(limit);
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
        let offset: i32 = env.call_static(ACCESS, "getBaseArrayOffset", "(Ljava/nio/Buffer;)I", (buffer,))?;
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

    /// The address, and the bytes behind it.
    pub fn place(&self) -> (u64, usize) {
        (self.at as u64, self.len)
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

/// The bytes of a `ByteBuffer` from one index up to another one, also when Java does not give its array.
pub(super) fn read_buffer(env: &Env, buffer: Ref, start: i32, end: i32) -> Result<Vec<u8>, Thrown> {
    let hidden =
        env.field::<i64>(buffer, "address")? == 0 && !env.call::<bool>(buffer, "hasArray", "()Z", ())?;
    if !hidden {
        return Ok(BufferPart::between(env, buffer, start, end)?.to_vec());
    }
    let own: Ref = env.call(buffer, "duplicate", "()Ljava/nio/ByteBuffer;", ())?;
    let _: Ref = env.call(own, "limit", "(I)Ljava/nio/Buffer;", (end,))?;
    let _: Ref = env.call(own, "position", "(I)Ljava/nio/Buffer;", (start,))?;
    let count = end.saturating_sub(start).max(0);
    let array = env.new_array_from(&vec![0i8; count as usize])?;
    let _: Ref = env.call(own, "get", "([B)Ljava/nio/ByteBuffer;", (array,))?;
    let bytes = env.array_range::<i8>(array, 0, count)?.to_vec();
    Ok(bytes.into_iter().map(|b| b as u8).collect())
}

/// The first byte and the number of bytes of an array.
fn part<T: bareapk_vm::JavaType>(env: &Env, array: Ref) -> Result<(*mut u8, usize), Thrown> {
    let elements = env.elements::<T>(array)?;
    Ok((elements.as_ptr().cast(), elements.len() * size_of::<T>()))
}
