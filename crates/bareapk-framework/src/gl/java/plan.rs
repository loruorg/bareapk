//! Methods of `GLES10` to `GLES32` and `GL10`: the functions of C with arguments of Java.
//!
//! An array with its first index, a buffer or a text takes the place of an address. What a method lacks, such as the size of
//! a text, is added here. So each function is written once, in `bareapk-gl`.

use std::ffi::CString;
use std::sync::Arc;

use bareapk_gl::api::{self, Args, Function};
use bareapk_gl::egl::Stopped;
use bareapk_vm::{Env, NativeCode, Ref, Thrown};

use super::super::{Gl, JAVA_MEMORY};
use crate::natives::graphics::streams::BufferPart;
use crate::raw::Words;

/// Where the next argument of the function of C comes from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Int,
    Long,
    /// An array of the primitive type with this letter, and the index of its first element.
    Array(u8),
    Buffer,
    Text,
    /// An array of texts: their number, and the address of their addresses.
    Texts,
    /// One text as if it were several: 1, the address of its address, and no lengths.
    OneText,
    /// The length of a text that ends with zero.
    WholeText,
    /// The size of the room for a text, and the address of its length.
    Room,
    /// The address of the room.
    TextOut,
    /// An argument that only the method of Java has.
    Unused,
}

/// What the method returns.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Out {
    Number,
    Flag,
    /// The text at the address that the function has returned.
    Constant,
    /// The text that the function has written.
    Written,
    /// A buffer over the memory whose size is argument 2.
    Mapped,
}

struct Plan {
    function: &'static Function,
    steps: Vec<Step>,
    out: Out,
    /// OpenGL reads the buffer later, so it must stay alive.
    keeps: bool,
    /// The call never waits and never does much.
    short: bool,
}

/// Room for the texts of logs and shaders.
const TEXT_ROOM: usize = 1 << 16;
/// No function has more arguments.
const MOST: usize = 16;
const STRING: &str = "Ljava/lang/String;";

/// Calls that only set some state. They run without a word to the collector, which costs more than they do.
const SHORT: [&str; 12] = [
    "glUniform",
    "glVertexAttrib",
    "glEnable",
    "glDisable",
    "glBind",
    "glActiveTexture",
    "glBlend",
    "glDepth",
    "glStencil",
    "glColor",
    "glGetError",
    "glTranslate",
];

/// Parts of a descriptor.
fn parameters(descriptor: &str) -> Option<(Vec<&str>, &str)> {
    let (mut rest, result) = descriptor.strip_prefix('(')?.split_once(')')?;
    let mut all = Vec::new();
    while !rest.is_empty() {
        let start = rest.find(|c| c != '[')?;
        let len = if rest[start..].starts_with('L') { rest.find(';')? + 1 } else { start + 1 };
        let (one, others) = rest.split_at(len);
        all.push(one);
        rest = others;
    }
    Some((all, result))
}

impl Plan {
    fn new(function: &'static Function, descriptor: &str, has_limit: bool) -> Option<Self> {
        let (parameters, result) = parameters(descriptor)?;
        let mut letters = function.args.bytes().peekable();
        let mut steps = Vec::new();
        let writes_text = result == STRING && function.result == 'v';
        let mut has_room = !writes_text;
        let mut java = parameters.into_iter().peekable();
        // Arguments of the function that no argument of the method stands for.
        let skip_two = |letters: &mut std::iter::Peekable<std::str::Bytes<'_>>| {
            letters.next();
            letters.next();
        };
        while let Some(p) = java.next() {
            if !has_room && !matches!(p, "I" | "J") {
                has_room = true;
                steps.push(Step::Room);
                skip_two(&mut letters);
            }
            let step = match p {
                "I" | "Z" | "B" | "S" | "F" => Step::Int,
                "J" => Step::Long,
                STRING if function.name == "glShaderSource" => {
                    skip_two(&mut letters);
                    Step::OneText
                }
                STRING if letters.peek() == Some(&b'i') => {
                    letters.next();
                    steps.push(Step::WholeText);
                    Step::Text
                }
                STRING => Step::Text,
                "[Ljava/lang/String;" => {
                    letters.next();
                    Step::Texts
                }
                _ if p.starts_with('[') && p.len() == 2 => {
                    // The index follows.
                    java.next_if_eq(&"I")?;
                    Step::Array(p.as_bytes()[1])
                }
                _ if p.starts_with("Ljava/nio/") => Step::Buffer,
                _ => return None,
            };
            if has_limit && java.peek().is_none() && step == Step::Int {
                steps.push(Step::Unused);
                break;
            }
            let letter = letters.next()?;
            let fits = match step {
                Step::Int if p == "F" => letter == b'f',
                Step::Int | Step::Long => letter != b'f',
                _ => letter == b'p',
            };
            if !fits {
                return None;
            }
            steps.push(step);
        }
        if writes_text {
            if !has_room {
                steps.push(Step::Room);
                skip_two(&mut letters);
            }
            steps.push(Step::TextOut);
            letters.next()?;
        }
        let out = match result {
            "Z" => Out::Flag,
            STRING if writes_text => Out::Written,
            STRING => Out::Constant,
            "Ljava/nio/Buffer;" => Out::Mapped,
            "V" | "I" | "J" | "F" => Out::Number,
            _ => return None,
        };
        let short = SHORT.iter().any(|s| function.name.starts_with(s));
        let keeps = function.name.contains("Pointer") && steps.contains(&Step::Buffer);
        letters.next().is_none().then_some(Self { function, steps, out, keeps, short })
    }

    fn call(&self, env: &Env, gl: &Gl, words: &mut Words<'_>) -> Result<u64, Thrown> {
        let mut values = [0u64; MOST];
        let mut rooms = [usize::MAX; MOST];
        let mut count = 0;
        let mut put = |value: u64, room: usize| {
            (values[count], rooms[count]) = (value, room);
            count += 1;
        };
        // Texts and addresses that live as long as the call.
        let mut texts: Vec<CString> = Vec::new();
        let mut addresses: Vec<u64> = Vec::new();
        let (mut length, mut room) = (0i32, Vec::new());
        let mut kept = None;
        for step in &self.steps {
            match step {
                Step::Int => put(words.int() as i64 as u64, usize::MAX),
                Step::Long => put(words.long() as u64, usize::MAX),
                Step::Array(letter) => {
                    let (array, first) = (words.object(), words.int());
                    let (at, len) = array_part(env, array, *letter, first)?;
                    put(at, len);
                }
                Step::Buffer => {
                    let buffer = words.object();
                    if buffer.is_null() {
                        put(0, 0);
                    } else {
                        let (at, len) = BufferPart::new(env, buffer)?.place();
                        put(at, len);
                    }
                    kept = Some(buffer);
                }
                Step::Text | Step::OneText => {
                    let text = words.object();
                    if text.is_null() {
                        return Err(env.throw_argument("the text is null"));
                    }
                    let text = c_text(env.string(text)?);
                    let at = text.as_ptr() as u64;
                    texts.push(text);
                    if *step == Step::Text {
                        put(at, usize::MAX);
                    } else {
                        addresses = vec![at];
                        put(1, usize::MAX);
                        put(addresses.as_ptr() as u64, 8);
                        put(0, 0);
                    }
                }
                Step::Texts => {
                    let array = words.object();
                    if array.is_null() {
                        return Err(env.throw_argument("the array of texts is null"));
                    }
                    for text in env.elements::<Ref>(array)?.iter() {
                        let text = if text.is_null() { String::new() } else { env.string(text)? };
                        texts.push(c_text(text));
                    }
                    addresses = texts.iter().map(|t| t.as_ptr() as u64).collect();
                    put(addresses.len() as u64, usize::MAX);
                    put(addresses.as_ptr() as u64, addresses.len() * 8);
                }
                Step::WholeText => put(u64::MAX, usize::MAX),
                Step::Room => {
                    room = vec![0u8; TEXT_ROOM];
                    put(TEXT_ROOM as u64, usize::MAX);
                    put(&raw mut length as u64, 4);
                }
                Step::TextOut => put(room.as_mut_ptr() as u64, TEXT_ROOM),
                Step::Unused => _ = words.int(),
            }
        }
        if self.keeps
            && let Some(buffer) = kept
        {
            self.keep(env, gl, buffer, values[0] as u32);
        }
        let run = || gl.egl.call(self.function, &Args::new(&values[..count], &rooms[..count], &JAVA_MEMORY));
        let done = if self.short { run() } else { env.blocking(run) };
        drop((texts, addresses));
        let value = match done {
            Ok(v) => v,
            // The call does nothing, as on a phone.
            Err(Stopped::NoContext) => 0,
            Err(Stopped::Fault { argument, needed }) => {
                let there = rooms[argument.min(MOST - 1)];
                let name = self.function.name;
                let what = format!("{name}: argument {argument} has {there} bytes but {needed} are needed");
                return Err(env.throw_argument(&what));
            }
        };
        if !self.short {
            gl.log_notes();
        }
        Ok(match self.out {
            Out::Number => value,
            Out::Flag => u64::from(value as u8 != 0),
            Out::Written => {
                room.truncate(length.max(0) as usize);
                env.new_string(&String::from_utf8_lossy(&room))?.offset().into()
            }
            Out::Constant => match bareapk_gl::api::Memory::text(&JAVA_MEMORY, value) {
                Some(text) if value != 0 => env.new_string(&String::from_utf8_lossy(&text))?.offset().into(),
                _ => 0,
            },
            Out::Mapped if value == 0 => 0,
            Out::Mapped => {
                let size = values[2] as i32;
                env.new_object("java/nio/DirectByteBuffer", "(JI)V", (value as i64, size))?.offset().into()
            }
        })
    }

    /// Keeps the buffer of a client array until another one takes its place.
    fn keep(&self, env: &Env, gl: &Gl, buffer: Ref, number: u32) {
        // Only general attributes have a number. The others have one array for each function.
        let number = if self.function.name.starts_with("glVertexAttrib") { number } else { 0 };
        let key = (gl.egl.current_context(), self.function.name, number);
        let mut arrays = gl.arrays.lock();
        if buffer.is_null() {
            arrays.remove(&key);
        } else {
            arrays.insert(key, env.global(buffer));
        }
    }
}

/// A text for C. It ends at the first zero, as there.
fn c_text(text: String) -> CString {
    let bytes: Vec<u8> = text.into_bytes().into_iter().take_while(|b| *b != 0).collect();
    CString::new(bytes).unwrap_or_default()
}

/// The address of an element, and the bytes from there to the end of the array.
fn array_part(env: &Env, array: Ref, letter: u8, first: i32) -> Result<(u64, usize), Thrown> {
    if array.is_null() {
        return Ok((0, 0));
    }
    let size = match letter {
        b'J' | b'D' => 8,
        b'I' | b'F' => 4,
        b'S' | b'C' => 2,
        _ => 1,
    };
    let (start, len) = env.array_bytes(array).ok_or_else(|| env.throw_argument("no array of numbers"))?;
    let skip = usize::try_from(first).map_err(|_| env.throw_argument("offset < 0"))?.saturating_mul(size);
    if skip > len {
        return Err(env.throw_argument("length - offset < 0"));
    }
    Ok((start as u64 + skip as u64, len - skip))
}

/// Methods that say what this device cannot do, or that have nothing to say.
fn plain(name: &str) -> Option<NativeCode> {
    Some(match name {
        // Nobody writes messages for these.
        "glDebugMessageCallback"
        | "glDebugMessageCallbackKHR"
        | "glGetDebugMessageCallback"
        | "glGetDebugMessageCallbackKHR"
        | "glGetDebugMessageLog"
        | "glGetDebugMessageLogKHR"
        | "allowIndirectBuffers" => NativeCode::raw(|_, _, _| Ok(0)),
        "glGetPointerv" => NativeCode::raw(|env, _, _| {
            Err(env.throw("java/lang/UnsupportedOperationException", "glGetPointerv has no result in Java"))
        }),
        _ => return None,
    })
}

/// Functions of extensions that this device does not have. Phones do nothing for them either.
const ABSENT: [&str; 8] = [
    "glCurrentPaletteMatrix",
    "glEGLImageTarget",
    "glGetTexGen",
    "glLoadPaletteFromModelViewMatrix",
    "glMatrixIndexPointer",
    "glQueryMatrixx",
    "glTexGen",
    "glWeightPointer",
];

/// `glGetActiveUniformBlockName` with a buffer for the length and one for the text, whose room is the size.
fn block_name(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Result<u64, Thrown> {
    let (program, index) = (words.int() as u64, words.int() as u64);
    let (length, length_room) = BufferPart::new(env, words.object())?.place();
    let (text, text_room) = BufferPart::new(env, words.object())?.place();
    let values = [program, index, text_room as u64, length, text];
    let rooms = [usize::MAX, usize::MAX, usize::MAX, length_room, text_room];
    if let Some(function) = api::find("glGetActiveUniformBlockName")
        && let Err(Stopped::Fault { .. }) = gl.egl.call(function, &Args::new(&values, &rooms, &JAVA_MEMORY))
    {
        return Err(env.throw_argument("a buffer is too small"));
    }
    Ok(0)
}

/// `glGetBufferPointerv`: a buffer over the mapped part.
fn mapped_buffer(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Result<u64, Thrown> {
    let (target, what) = (words.int() as u64, words.int() as u64);
    let (mut address, mut length) = (0u64, 0i64);
    let ask = |name: &str, what: u64, to: u64| {
        let function = api::find(name)?;
        gl.egl
            .call(function, &Args::new(&[target, what, to], &[usize::MAX, usize::MAX, 8], &JAVA_MEMORY))
            .ok()
    };
    ask("glGetBufferPointerv", what, &raw mut address as u64);
    ask("glGetBufferParameteri64v", u64::from(bareapk_gl::gl::BUFFER_MAP_LENGTH), &raw mut length as u64);
    if address == 0 {
        return Ok(0);
    }
    Ok(env.new_object("java/nio/DirectByteBuffer", "(JI)V", (address as i64, length as i32))?.offset().into())
}

pub(super) fn find(name: &str, descriptor: &str, is_static: bool, gl: &Arc<Gl>) -> Option<NativeCode> {
    if let Some(code) = plain(name) {
        return Some(code);
    }
    if ABSENT.iter().any(|a| name.starts_with(a)) {
        let name = name.to_owned();
        return Some(NativeCode::raw(move |env, _, _| {
            env.vm().note_missing(&name);
            Ok(0)
        }));
    }
    let gl = gl.clone();
    let skip = usize::from(!is_static);
    if name == "glGetActiveUniformBlockName" && descriptor == "(IILjava/nio/Buffer;Ljava/nio/Buffer;)V" {
        return Some(NativeCode::raw(move |env, _, words| {
            block_name(env, &gl, &mut Words::new(&words[skip..]))
        }));
    }
    if name == "glGetBufferPointerv" {
        return Some(NativeCode::raw(move |env, _, words| {
            mapped_buffer(env, &gl, &mut Words::new(&words[skip..]))
        }));
    }
    let name = name.trim_start_matches('_');
    // These also get the number of elements behind the address, which the buffer itself knows.
    let (name, has_limit) = name.strip_suffix("Bounds").map_or((name, false), |n| (n, true));
    let plan = Plan::new(api::find(name)?, descriptor, has_limit)?;
    Some(NativeCode::raw(move |env, _, words| plan.call(env, &gl, &mut Words::new(&words[skip..]))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(name: &str, descriptor: &str) -> Vec<Step> {
        Plan::new(api::find(name).unwrap(), descriptor, false).unwrap().steps
    }

    #[test]
    fn arguments_find_their_places() {
        use Step::*;
        assert_eq!(steps("glUniform4fv", "(II[FI)V"), [Int, Int, Array(b'F')]);
        assert_eq!(steps("glShaderSource", "(ILjava/lang/String;)V"), [Int, OneText]);
        assert_eq!(steps("glGetShaderInfoLog", "(I)Ljava/lang/String;"), [Int, Room, TextOut]);
        assert_eq!(
            steps("glGetActiveUniform", "(II[II[II)Ljava/lang/String;"),
            [Int, Int, Room, Array(b'I'), Array(b'I'), TextOut]
        );
        assert_eq!(
            steps("glGetUniformIndices", "(I[Ljava/lang/String;Ljava/nio/IntBuffer;)V"),
            [Int, Texts, Buffer]
        );
        let f = api::find("glVertexPointer").unwrap();
        let plan = Plan::new(f, "(IIILjava/nio/Buffer;I)V", true).unwrap();
        assert_eq!(plan.steps, [Int, Int, Int, Buffer, Unused]);
        assert!(plan.keeps && Plan::new(f, "(II)V", false).is_none());
    }
}
