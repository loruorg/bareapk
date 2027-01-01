//! `RenderScript`: contexts, memory, and those ready scripts that change pictures. It is out of use since Android 12, but apps
//! and their libraries still blur pictures with it. Scripts that an app has compiled itself do not run.

mod kernels;

use std::sync::Arc;

use bareapk_gfx::bitmap::Bitmap;
use bareapk_vm::{Env, JavaType, Peer, Ref, Registry, Thrown};
use parking_lot::{Condvar, Mutex};

use super::bitmap::of_object;
use kernels::Shape;

const CLASS: &str = "android/renderscript/RenderScript";
/// `Element.DataType`, as far as arrays of Java have it.
const FLOAT_32: i32 = 2;
const SIGNED_8: i32 = 4;
const SIGNED_16: i32 = 5;
const SIGNED_32: i32 = 6;
const SIGNED_64: i32 = 7;
/// Numbers of the ready scripts.
const CONVOLVE_3: i32 = 1;
const COLOR_MATRIX: i32 = 2;
const CONVOLVE_5: i32 = 4;
const BLUR: i32 = 5;

/// `nContextCreate`. All that belongs to a context ends with it.
#[derive(Default)]
struct Context {
    objects: Mutex<Vec<i64>>,
    messages: Arc<Messages>,
}

/// What the thread for messages waits for. There are none, so this is only the end of the context.
#[derive(Default)]
struct Messages {
    is_over: Mutex<bool>,
    changed: Condvar,
}

type C = Peer<Context>;

impl Context {
    fn keep<T: Send + Sync + 'static>(&self, env: &Env, object: T) -> i64 {
        let raw = Peer::new(env, object).raw();
        self.objects.lock().push(raw);
        raw
    }
}

impl Messages {
    fn end(&self) {
        *self.is_over.lock() = true;
        self.changed.notify_all();
    }

    fn wait(&self) {
        let mut is_over = self.is_over.lock();
        while !*is_over {
            self.changed.wait(&mut is_over);
        }
    }
}

/// Bytes of a single value, and of a whole element. One with 3 values has room for 4.
#[derive(Clone, Copy)]
struct Element {
    kind: i32,
    bytes: usize,
    channels: usize,
}

impl Element {
    fn new(kind: i32, values: i32) -> Element {
        if matches!(kind, 13..=15) {
            // Pixels with 16 bits, which have all channels in them.
            return Element { kind, bytes: 2, channels: 1 };
        }
        let single = match kind {
            1 | 5 | 9 => 2,
            2 | 6 | 10 => 4,
            3 | 7 | 11 => 8,
            4 | 8 | 12 => 1,
            // Matrices with 4, 3 and 2 columns of floats.
            16 => 64,
            17 => 36,
            18 => 16,
            // Handles of objects.
            _ => 8,
        };
        let channels = if values == 3 { 4 } else { values.clamp(1, 4) as usize };
        Element { kind, bytes: single * channels, channels }
    }

    fn is_bytes(&self) -> bool {
        matches!(self.kind, SIGNED_8 | 8) && self.bytes == self.channels
    }
}

/// `Type`: elements in up to 3 dimensions, one after the other.
#[derive(Clone, Copy)]
struct Type {
    element: Element,
    width: usize,
    height: usize,
    depth: usize,
}

impl Type {
    fn len(&self) -> Option<usize> {
        self.element.bytes.checked_mul(self.width)?.checked_mul(self.height)?.checked_mul(self.depth)
    }

    fn row(&self) -> usize {
        self.width * self.element.bytes
    }
}

enum Memory {
    Own(Mutex<Vec<u8>>),
    /// The pixels of a bitmap. What a script writes is there at once.
    Bitmap(Bitmap),
}

struct Allocation {
    of: Type,
    memory: Memory,
}

type A = Peer<Allocation>;

impl Allocation {
    /// All bytes, without gaps between the rows.
    fn read(&self) -> Vec<u8> {
        match &self.memory {
            Memory::Own(bytes) => bytes.lock().clone(),
            Memory::Bitmap(bitmap) => pixels_of(bitmap),
        }
    }

    /// Changes a part of the bytes. `f` sees them without gaps between the rows.
    fn change<R>(&self, f: impl FnOnce(&mut [u8]) -> R) -> R {
        match &self.memory {
            Memory::Own(bytes) => f(&mut bytes.lock()),
            Memory::Bitmap(bitmap) => {
                let mut bytes = pixels_of(bitmap);
                let out = f(&mut bytes);
                put_pixels(bitmap, &bytes);
                out
            }
        }
    }
}

fn pixels_of(bitmap: &Bitmap) -> Vec<u8> {
    let row = bitmap.info().stride();
    let pixels = bitmap.read();
    pixels
        .bytes()
        .chunks(bitmap.stride())
        .take(bitmap.height() as usize)
        .flat_map(|r| &r[..row])
        .copied()
        .collect()
}

/// Rows without gaps. Those that are not in both stay as they are.
fn put_pixels(bitmap: &Bitmap, bytes: &[u8]) {
    let row = bitmap.info().stride();
    let stride = bitmap.stride();
    let mut pixels = bitmap.write();
    for (to, from) in pixels.bytes_mut().chunks_mut(stride).zip(bytes.chunks_exact(row)) {
        to[..row].copy_from_slice(from);
    }
}

/// What a ready script does, with the values that Java code has set.
struct Script {
    kind: i32,
    values: Mutex<Values>,
}

#[derive(Clone, Default)]
struct Values {
    radius: f32,
    /// Weights or a matrix.
    numbers: Vec<f32>,
    /// What a color matrix adds.
    more: [f32; 4],
    input: i64,
}

type S = Peer<Script>;

fn floats(bytes: &[u8]) -> Vec<f32> {
    bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()
}

fn make_type(
    env: &Env,
    c: C,
    element: Peer<Element>,
    width: i32,
    height: i32,
    depth: i32,
) -> Result<i64, Thrown> {
    // A dimension that is not there is 0 for Java.
    let size = |v: i32| v.max(1) as usize;
    let of = Type { element: *element, width: size(width), height: size(height), depth: size(depth) };
    if of.len().is_none_or(|n| n > i32::MAX as usize) {
        return Err(env.throw_argument("a Type is too large"));
    }
    Ok(c.keep(env, of))
}

fn from_bitmap(env: &Env, c: C, of: Peer<Type>, bitmap: Ref, shares: bool) -> Result<i64, Thrown> {
    let bitmap = of_object(env, bitmap)?.live(env)?;
    if of.len() != Some(bitmap.info().stride() * bitmap.height() as usize) {
        return Err(env.throw_argument("the bitmap has another size than its Type"));
    }
    let memory = if shares { Memory::Bitmap(bitmap) } else { Memory::Own(Mutex::new(pixels_of(&bitmap))) };
    Ok(c.keep(env, Allocation { of: *of, memory }))
}

fn copy_bitmap(env: &Env, a: &A, object: Ref, to_bitmap: bool) -> Result<(), Thrown> {
    let bitmap = of_object(env, object)?.live(env)?;
    if matches!(&a.memory, Memory::Bitmap(own) if own.shares_pixels(&bitmap)) {
        return Ok(());
    }
    let row = bitmap.info().stride();
    if a.of.row() != row || a.of.height != bitmap.height() as usize {
        return Err(env.throw_argument("the bitmap has another size than the Allocation"));
    }
    if to_bitmap {
        put_pixels(&bitmap, &a.read());
    } else {
        let pixels = pixels_of(&bitmap);
        a.change(|bytes| bytes.copy_from_slice(&pixels));
    }
    Ok(())
}

/// A part of an allocation: offsets and sizes in elements.
#[derive(Clone, Copy)]
struct Part {
    x: i32,
    y: i32,
    z: i32,
    width: i32,
    height: i32,
    depth: i32,
}

impl Part {
    fn row(x: i32, width: i32) -> Part {
        Part { x, y: 0, z: 0, width, height: 1, depth: 1 }
    }

    /// Where each row of the part begins, and its length. None when the part is not inside.
    fn rows(&self, of: &Type) -> Option<(Vec<usize>, usize)> {
        let within = |at: i32, len: i32, all: usize| {
            let (at, len) = (usize::try_from(at).ok()?, usize::try_from(len).ok()?);
            (at.checked_add(len)? <= all).then_some((at, len))
        };
        // Java names all elements by one number when it copies a whole allocation.
        let whole = self.height == 1 && self.depth == 1 && self.y == 0 && self.z == 0;
        let all = if whole { of.width * of.height * of.depth } else { of.width };
        let (x, width) = within(self.x, self.width, all)?;
        let (y, height) = within(self.y, self.height, of.height)?;
        let (z, depth) = within(self.z, self.depth, of.depth)?;
        let start = |z: usize, y: usize| ((z * of.height + y) * of.width + x) * of.element.bytes;
        let rows = (z..z + depth).flat_map(|z| (y..y + height).map(move |y| start(z, y))).collect();
        Some((rows, width * of.element.bytes))
    }
}

/// Values of Java that are copied as they are in memory.
trait Raw: JavaType {
    fn bytes(values: &[Self]) -> Vec<u8>;
    fn values(bytes: &[u8]) -> Vec<Self>;
}

macro_rules! raw {
    ($($t:ty: $n:literal),*) => {$(
        impl Raw for $t {
            fn bytes(values: &[$t]) -> Vec<u8> {
                values.iter().flat_map(|v| v.to_le_bytes()).collect()
            }
            fn values(bytes: &[u8]) -> Vec<$t> {
                bytes.as_chunks::<$n>().0.iter().map(|b| <$t>::from_le_bytes(*b)).collect()
            }
        }
    )*};
}
raw!(i8: 1, i16: 2, i32: 4, i64: 8, f32: 4);

fn outside(env: &Env) -> Thrown {
    env.throw(
        "java/lang/ArrayIndexOutOfBoundsException",
        "the part is outside of the Allocation or the array",
    )
}

/// Copies between an array and a part of an allocation.
fn copy<T: Raw>(env: &Env, a: &A, part: Part, array: Ref, to_array: bool) -> Result<(), Thrown> {
    let (rows, len) = part.rows(&a.of).ok_or_else(|| outside(env))?;
    let array = env.elements::<T>(array)?;
    let count = rows.len() * len / size_of::<T>();
    if count > array.len() {
        return Err(outside(env));
    }
    if to_array {
        let all = a.read();
        let part: Vec<u8> = rows.iter().flat_map(|at| &all[*at..][..len]).copied().collect();
        array.write(0, &T::values(&part));
    } else {
        let mut values = vec![T::ZERO; count];
        array.read(0, &mut values);
        let bytes = T::bytes(&values);
        a.change(|all| {
            rows.iter()
                .zip(bytes.chunks(len.max(1)))
                .for_each(|(at, row)| all[*at..][..row.len()].copy_from_slice(row))
        });
    }
    Ok(())
}

fn copy_array(env: &Env, a: &A, part: Part, array: Ref, kind: i32, to_array: bool) -> Result<(), Thrown> {
    match kind {
        // Each unsigned kind is in an array of the signed one.
        SIGNED_8 | 8 | 12 => copy::<i8>(env, a, part, array, to_array),
        SIGNED_16 | 9 => copy::<i16>(env, a, part, array, to_array),
        SIGNED_32 | 10 => copy::<i32>(env, a, part, array, to_array),
        SIGNED_64 | 11 => copy::<i64>(env, a, part, array, to_array),
        FLOAT_32 => copy::<f32>(env, a, part, array, to_array),
        other => {
            env.vm().note_missing(&format!("RenderScript: arrays of the kind {other}"));
            Err(env.throw_argument("this kind of array cannot be copied"))
        }
    }
}

fn whole(a: &A) -> Part {
    let Type { width, height, depth, .. } = a.of;
    Part::row(0, (width * height * depth) as i32)
}

fn make_script(env: &Env, c: C, kind: i32) -> i64 {
    if !matches!(kind, CONVOLVE_3 | COLOR_MATRIX | CONVOLVE_5 | BLUR) {
        env.vm().note_missing(&format!("RenderScript: the ready script {kind}"));
        // Java throws `RSRuntimeException` for it.
        return 0;
    }
    c.keep(env, Script { kind, values: Mutex::default() })
}

fn run(env: &Env, script: &S, inputs: Ref, out: &A, limits: Ref) -> Result<(), Thrown> {
    let values = script.values.lock().clone();
    let first = if inputs.is_null() { None } else { env.read_array::<i64>(inputs)?.first().copied() };
    let input: A = match first.filter(|raw| *raw != 0).unwrap_or(values.input) {
        0 => return Err(env.throw_state("the script has no input")),
        raw => Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("the input was destroyed"))?,
    };
    let limits = if limits.is_null() { Vec::new() } else { env.read_array::<i32>(limits)? };
    let of = input.of;
    if !of.element.is_bytes() || of.len() != out.of.len() || of.width != out.of.width {
        env.vm().note_missing(&format!("RenderScript: the ready script {} for such elements", script.kind));
        return Err(
            env.throw_argument("a ready script needs bytes, and an input and an output of the same size")
        );
    }
    let shape = Shape { width: of.width, height: of.height, channels: of.element.channels };
    env.blocking(|| {
        let from = input.read();
        let numbers = |n: usize| {
            let mut all = values.numbers.clone();
            all.resize(n, 0.0);
            all
        };
        let result = match script.kind {
            BLUR => kernels::blur(&from, shape, values.radius),
            CONVOLVE_3 => kernels::convolve(&from, shape, 3, &numbers(9)),
            CONVOLVE_5 => kernels::convolve(&from, shape, 5, &numbers(25)),
            // One channel has nothing to mix.
            _ if shape.channels != 4 => from,
            _ => kernels::color_matrix(&from, &numbers(16).try_into().unwrap_or([0.0; 16]), &values.more),
        };
        // A limit whose end is 0 is not there.
        let range = |at: usize, all: usize| match limits.get(at..at + 2) {
            Some([from, to]) if *to > 0 => (*from).max(0) as usize..(*to as usize).min(all),
            _ => 0..all,
        };
        let (columns, lines) = (range(0, shape.width), range(2, shape.height));
        out.change(|to| {
            for y in lines {
                let row = y * shape.width;
                let part = (row + columns.start) * shape.channels..(row + columns.end) * shape.channels;
                if let (Some(to), Some(from)) = (to.get_mut(part.clone()), result.get(part)) {
                    to.copy_from_slice(from);
                }
            }
        });
    });
    Ok(())
}

pub(super) fn register(reg: &mut Registry) {
    let mut class = reg.class(CLASS);
    class
        .method("_nInit", "()V", |_: &Env| ())
        .method("rsnSystemGetPointerSize", "()I", |_: &Env| size_of::<i64>() as i32)
        // Only the number 0 has a meaning.
        .method("nDeviceCreate", "()J", |_: &Env, _this: Ref| 1i64)
        .method("nDeviceDestroy", "(J)V", |_: &Env, _this: Ref, _device: i64| ())
        .method("nDeviceSetConfig", "(JII)V", |_: &Env, _this: Ref, _device: i64, _name: i32, _value: i32| ())
        .method(
            "rsnContextCreate",
            "(JIII)J",
            |env: &Env, _this: Ref, _device: i64, _flags: i32, _sdk: i32, _kind: i32| {
                Peer::new(env, Context::default())
            },
        )
        .method(
            "rsnContextSetCacheDir",
            "(JLjava/lang/String;)V",
            |_: &Env, _this: Ref, _c: C, _folder: Ref| (),
        )
        .method("rsnContextSetPriority", "(JI)V", |_: &Env, _this: Ref, _c: C, _priority: i32| ())
        .method("rsnContextFinish", "(J)V", |_: &Env, _this: Ref, _c: C| ())
        .method("rsnContextDump", "(JI)V", |_: &Env, _this: Ref, _c: C, _bits: i32| ())
        .method("rsnContextDestroy", "(J)V", |env: &Env, _this: Ref, c: C| {
            c.messages.end();
            let all = std::mem::take(&mut *c.objects.lock());
            all.into_iter().for_each(|raw| _ = env.free_peer(raw));
            c.free();
        })
        .method("nContextInitToClient", "(J)V", |_: &Env, _this: Ref, _c: C| ())
        .method("nContextDeinitToClient", "(J)V", |_: &Env, _this: Ref, c: C| c.messages.end())
        .method("nContextPeekMessage", "(J[I)I", |env: &Env, _this: Ref, c: C, _about: Ref| {
            let own = c.messages.clone();
            env.wait_outside(move || own.end(), || c.messages.wait());
            // No message.
            0i32
        })
        .method("rsnAssignName", "(JJ[B)V", |_: &Env, _this: Ref, _c: C, _object: i64, _name: Ref| ())
        .method("rsnObjDestroy", "(JJ)V", |env: &Env, _this: Ref, c: C, raw: i64| {
            c.objects.lock().retain(|known| *known != raw);
            env.free_peer(raw);
        })
        .method(
            "rsnElementCreate",
            "(JJIZI)J",
            |env: &Env, _this: Ref, c: C, kind: i64, _pixel: i32, _norm: bool, values: i32| {
                c.keep(env, Element::new(kind as i32, values))
            },
        )
        .method(
            "rsnTypeCreate",
            "(JJIIIZZI)J",
            |env: &Env,
             _this: Ref,
             c: C,
             e: Peer<Element>,
             x: i32,
             y: i32,
             z: i32,
             _mips: bool,
             _faces: bool,
             _yuv: i32| { make_type(env, c, e, x, y, z) },
        );
    scripts(reg);
    allocations(reg);
}

fn scripts(reg: &mut Registry) {
    reg.class(CLASS)
        .method(
            "rsnScriptIntrinsicCreate",
            "(JIJ)J",
            |env: &Env, _this: Ref, c: C, kind: i32, _element: i64| make_script(env, c, kind),
        )
        .method(
            "rsnScriptCCreate",
            "(JLjava/lang/String;Ljava/lang/String;[BI)J",
            |env: &Env,
             _this: Ref,
             _c: C,
             name: Ref,
             _folder: Ref,
             _code: Ref,
             _len: i32|
             -> Result<i64, Thrown> {
                let name = if name.is_null() { String::new() } else { env.string(name)? };
                env.vm().note_missing(&format!("RenderScript: the script {name} of the app"));
                // Java throws `RSRuntimeException` for it.
                Ok(0)
            },
        )
        .method(
            "rsnScriptSetVarF",
            "(JJIF)V",
            |_: &Env, _this: Ref, _c: C, script: S, _at: i32, value: f32| {
                script.values.lock().radius = value;
            },
        )
        .method(
            "rsnScriptSetVarObj",
            "(JJIJ)V",
            |_: &Env, _this: Ref, _c: C, script: S, _at: i32, input: i64| {
                script.values.lock().input = input;
            },
        )
        .method(
            "rsnScriptSetVarV",
            "(JJI[B)V",
            |env: &Env, _this: Ref, _c: C, script: S, at: i32, bytes: Ref| {
                let bytes: Vec<u8> = env.read_array::<i8>(bytes)?.into_iter().map(|b| b as u8).collect();
                let numbers = floats(&bytes);
                let mut values = script.values.lock();
                match (at, numbers.as_slice()) {
                    (1, [r, g, b, a, ..]) => values.more = [*r, *g, *b, *a],
                    _ => values.numbers = numbers,
                }
                Ok::<_, Thrown>(())
            },
        )
        .method(
            "rsnScriptForEach",
            "(JJI[JJ[B[I)V",
            |env: &Env,
             _this: Ref,
             _c: C,
             script: S,
             _slot: i32,
             inputs: Ref,
             out: A,
             _more: Ref,
             limits: Ref| { run(env, &script, inputs, &out, limits) },
        );
}

fn allocations(reg: &mut Registry) {
    reg.class(CLASS)
        .method(
            "rsnAllocationCreateTyped",
            "(JJIIJ)J",
            |env: &Env, _this: Ref, c: C, of: Peer<Type>, _mips: i32, _use: i32, _at: i64| {
                let bytes = vec![0; of.len().unwrap_or(0)];
                c.keep(env, Allocation { of: *of, memory: Memory::Own(Mutex::new(bytes)) })
            },
        )
        .method(
            "rsnAllocationCreateFromBitmap",
            "(JJILandroid/graphics/Bitmap;I)J",
            |env: &Env, _this: Ref, c: C, of: Peer<Type>, _mips: i32, bitmap: Ref, _use: i32| {
                from_bitmap(env, c, of, bitmap, false)
            },
        )
        .method(
            "rsnAllocationCreateBitmapBackedAllocation",
            "(JJILandroid/graphics/Bitmap;I)J",
            |env: &Env, _this: Ref, c: C, of: Peer<Type>, _mips: i32, bitmap: Ref, _use: i32| {
                from_bitmap(env, c, of, bitmap, true)
            },
        )
        .method(
            "rsnAllocationCopyToBitmap",
            "(JJLandroid/graphics/Bitmap;)V",
            |env: &Env, _this: Ref, _c: C, a: A, bitmap: Ref| copy_bitmap(env, &a, bitmap, true),
        )
        .method(
            "rsnAllocationCopyFromBitmap",
            "(JJLandroid/graphics/Bitmap;)V",
            |env: &Env, _this: Ref, _c: C, a: A, bitmap: Ref| copy_bitmap(env, &a, bitmap, false),
        )
        // Scripts and Java code use the same memory.
        .method("rsnAllocationSyncAll", "(JJI)V", |_: &Env, _this: Ref, _c: C, _a: A, _from: i32| ())
        .method("rsnAllocationGenerateMipmaps", "(JJ)V", |_: &Env, _this: Ref, _c: C, _a: A| ())
        .method(
            "rsnAllocationData1D",
            "(JJIIILjava/lang/Object;IIIZ)V",
            |env: &Env,
             _this: Ref,
             _c: C,
             a: A,
             x: i32,
             _mip: i32,
             n: i32,
             array: Ref,
             _bytes: i32,
             kind: i32,
             _size: i32,
             _pad: bool| { copy_array(env, &a, Part::row(x, n), array, kind, false) },
        )
        .method(
            "rsnAllocationData2D",
            "(JJIIIIIILjava/lang/Object;IIIZ)V",
            |env: &Env,
             _this: Ref,
             _c: C,
             a: A,
             x: i32,
             y: i32,
             _mip: i32,
             _face: i32,
             width: i32,
             height: i32,
             array: Ref,
             _bytes: i32,
             kind: i32,
             _size: i32,
             _pad: bool| {
                copy_array(env, &a, Part { x, y, z: 0, width, height, depth: 1 }, array, kind, false)
            },
        )
        .method(
            "rsnAllocationRead",
            "(JJLjava/lang/Object;IIZ)V",
            |env: &Env, _this: Ref, _c: C, a: A, array: Ref, kind: i32, _size: i32, _pad: bool| {
                copy_array(env, &a, whole(&a), array, kind, true)
            },
        )
        .method(
            "rsnAllocationRead1D",
            "(JJIIILjava/lang/Object;IIIZ)V",
            |env: &Env,
             _this: Ref,
             _c: C,
             a: A,
             x: i32,
             _mip: i32,
             n: i32,
             array: Ref,
             _bytes: i32,
             kind: i32,
             _size: i32,
             _pad: bool| { copy_array(env, &a, Part::row(x, n), array, kind, true) },
        )
        .method(
            "rsnAllocationRead2D",
            "(JJIIIIIILjava/lang/Object;IIIZ)V",
            |env: &Env,
             _this: Ref,
             _c: C,
             a: A,
             x: i32,
             y: i32,
             _mip: i32,
             _face: i32,
             width: i32,
             height: i32,
             array: Ref,
             _bytes: i32,
             kind: i32,
             _size: i32,
             _pad: bool| {
                copy_array(env, &a, Part { x, y, z: 0, width, height, depth: 1 }, array, kind, true)
            },
        );
}
