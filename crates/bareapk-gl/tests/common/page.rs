//! The other side of `remote` in this program: it reads the blocks as a page does, and draws with the normal back end.

use std::ffi::CString;
use std::sync::atomic::{AtomicU32, Ordering};

use bareapk_gl::api::{self, Args};
use bareapk_gl::context::Context;
use bareapk_gl::remote::{HEAD, Page};
use parking_lot::Mutex;

use super::Everything;

const ARRAY_BUFFER: u32 = 0x8892;
const ARRAY_BUFFER_BINDING: u32 = 0x8894;
const MAP_READ_BIT: u32 = 1;

pub struct Painter(Mutex<Inner>);

struct Inner {
    context: Context,
    names: Vec<String>,
    /// Vertices and indices that came with a call. They stay for the draws after it.
    vertices: [Vec<u8>; 16],
    /// The last block, when its frame goes on.
    open: Option<usize>,
}

/// An argument that is an address.
enum Behind {
    Place(u64),
    Bytes(Vec<u8>),
    Address { at: u64, room: usize },
}

/// Reads the words of a call.
struct Words<'a>(std::slice::Iter<'a, u32>);

impl Words<'_> {
    fn next(&mut self) -> u32 {
        *self.0.next().expect("the call has more words")
    }

    fn int(&mut self) -> u64 {
        self.next() as i32 as i64 as u64
    }

    fn behind(&mut self) -> Behind {
        match self.next() {
            0 => Behind::Place(self.next().into()),
            1 => {
                let count = self.next() as usize;
                let mut bytes: Vec<u8> =
                    (0..count.div_ceil(4)).flat_map(|_| self.next().to_le_bytes()).collect();
                bytes.truncate(count);
                Behind::Bytes(bytes)
            }
            2 => {
                let at = u64::from(self.next()) | u64::from(self.next()) << 32;
                Behind::Address { at, room: self.next() as usize }
            }
            other => panic!("{other} is no kind of an address"),
        }
    }

    /// The bytes of a call that nobody writes to.
    fn bytes(&mut self) -> Vec<u8> {
        match self.behind() {
            Behind::Bytes(bytes) => bytes,
            Behind::Address { at, room } => {
                // SAFETY: the caller waits, and its memory has this many bytes.
                unsafe { std::slice::from_raw_parts(at as usize as *const u8, room) }.to_vec()
            }
            Behind::Place(place) => panic!("a place {place} and no bytes"),
        }
    }
}

/// Texts of C, and their addresses.
struct Lines(Vec<u64>, #[expect(dead_code, reason = "the addresses are in here")] Vec<CString>);

impl Lines {
    fn new(bytes: Vec<u8>) -> Self {
        let text = String::from_utf8(bytes).expect("names");
        let all: Vec<_> = text.lines().map(|l| CString::new(l).expect("a name")).collect();
        Self(all.iter().map(|t| t.as_ptr() as u64).collect(), all)
    }

    fn address(&self) -> u64 {
        self.0.as_ptr() as u64
    }
}

impl Painter {
    pub fn new(context: Context) -> Self {
        Self(Mutex::new(Inner { context, names: Vec::new(), vertices: Default::default(), open: None }))
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut Context) -> R) -> R {
        f(&mut self.0.lock().context)
    }
}

impl Page for Painter {
    fn send(&self, _: u32, block: *mut u32, words: usize, before: Option<*mut u32>) -> bool {
        let mut own = self.0.lock();
        assert_eq!(own.open, before.map(|b| b.addr()), "the block before this one");
        // SAFETY: the block belongs to this side now.
        let all = unsafe { std::slice::from_raw_parts(block, words) }.to_vec();
        assert_eq!((all[0], all[1] as usize), (0, words));
        let (mut at, mut result) = (HEAD, 0);
        own.open = Some(block.addr());
        while at < words {
            let [number, length] = [all[at] as usize, all[at + 1] as usize];
            let mut call = Words(all[at + 2..at + length].iter());
            result = own.run(number, &mut call);
            assert_eq!(call.0.len(), 0, "all words of {} are read", own.names[number]);
            at += length;
        }
        // SAFETY: as above.
        unsafe {
            block.add(2).write(result as u32);
            block.add(3).write((result >> 32) as u32);
            AtomicU32::from_ptr(block).store(1, Ordering::Release);
        }
        true
    }

    fn wait(&self, block: *mut u32) -> bool {
        // SAFETY: the caller has the block until this side says that it is done.
        unsafe { AtomicU32::from_ptr(block) }.load(Ordering::Acquire) != 0
    }
}

impl Inner {
    fn call(&mut self, name: &str, values: &[u64], rooms: &[usize]) -> u64 {
        let f = api::find(name).unwrap_or_else(|| panic!("no function {name}"));
        let done = f.call(&mut self.context, &Args::new(values, rooms, &Everything));
        done.unwrap_or_else(|e| panic!("{name}: {e:?}"))
    }

    fn run(&mut self, number: usize, words: &mut Words<'_>) -> u64 {
        // The first function tells the names of all.
        if number == 0 {
            let text = String::from_utf8(words.bytes()).expect("names");
            self.names = text.lines().filter_map(|l| l.split(' ').next()).map(str::to_owned).collect();
            return 0;
        }
        let name = self.names[number].clone();
        match name.as_str() {
            "createContext" => {
                let wish: [u32; 5] = std::array::from_fn(|_| words.next());
                assert_eq!(wish[0], 3);
                1
            }
            "destroyContext" => 0,
            "setSize" => {
                words.next();
                words.next();
                0
            }
            "showFrame" => {
                words.next();
                words.next();
                self.open = None;
                0
            }
            "clientVertices" => {
                let numbers: [u64; 6] = std::array::from_fn(|_| words.int());
                let [index, size, ty, normalized, step, integer] = numbers;
                self.vertices[index as usize] = words.bytes();
                let at = self.vertices[index as usize].as_ptr() as u64;
                let mut bound = [0u32];
                self.call("glGetIntegerv", &[ARRAY_BUFFER_BINDING.into(), bound.as_mut_ptr() as u64], &[]);
                self.call("glBindBuffer", &[ARRAY_BUFFER.into(), 0], &[]);
                if integer == 0 {
                    self.call("glVertexAttribPointer", &[index, size, ty, normalized, step, at], &[]);
                } else {
                    self.call("glVertexAttribIPointer", &[index, size, ty, step, at], &[]);
                }
                self.call("glBindBuffer", &[ARRAY_BUFFER.into(), bound[0].into()], &[])
            }
            "drawClientElements" => {
                let [mode, count, ty] = std::array::from_fn(|_| words.int());
                let instances = words.next();
                let indices = words.bytes();
                let at = indices.as_ptr() as u64;
                if instances == u32::MAX {
                    self.call("glDrawElements", &[mode, count, ty, at], &[])
                } else {
                    self.call("glDrawElementsInstanced", &[mode, count, ty, at, instances.into()], &[])
                }
            }
            "readBuffer" => {
                let [target, first, count] = std::array::from_fn(|_| words.int());
                let Behind::Address { at, room } = words.behind() else { panic!("room for the bytes") };
                assert_eq!(count as usize, room);
                let from = self.call("glMapBufferRange", &[target, first, count, MAP_READ_BIT.into()], &[]);
                // SAFETY: the buffer has this many bytes, and the caller has room for them.
                unsafe {
                    std::ptr::copy_nonoverlapping(from as usize as *const u8, at as usize as *mut u8, room)
                };
                self.call("glUnmapBuffer", &[target], &[])
            }
            "textOf" => {
                let text =
                    if words.next() == 0 { "test".into() } else { self.context.extensions().join(" ") };
                let room = words.next() as usize;
                let (length, to) = (words.behind(), words.behind());
                let (Behind::Address { at: length, .. }, Behind::Address { at: to, .. }) = (length, to)
                else {
                    panic!("room for the text")
                };
                let count = text.len().min(room);
                // SAFETY: the caller waits, and has room for the length and the text.
                unsafe {
                    (length as usize as *mut u32).write(count as u32);
                    std::ptr::copy_nonoverlapping(text.as_ptr(), to as usize as *mut u8, count);
                }
                0
            }
            "glShaderSource" => {
                let shader = words.int();
                let text = CString::new(words.bytes()).expect("a text");
                let list = [text.as_ptr() as u64];
                self.call(&name, &[shader, 1, list.as_ptr() as u64, 0], &[])
            }
            "glTransformFeedbackVaryings" => {
                let [program, count] = std::array::from_fn(|_| words.int());
                let names = Lines::new(words.bytes());
                assert_eq!(names.0.len(), count as usize);
                let mode = words.int();
                self.call(&name, &[program, count, names.address(), mode], &[])
            }
            "glGetUniformIndices" => {
                let [program, count] = std::array::from_fn(|_| words.int());
                let names = Lines::new(words.bytes());
                let Behind::Address { at, .. } = words.behind() else { panic!("room for the numbers") };
                self.call(&name, &[program, count, names.address(), at], &[])
            }
            _ => self.plain(&name, words),
        }
    }

    /// A function whose words are its arguments.
    fn plain(&mut self, name: &str, words: &mut Words<'_>) -> u64 {
        let f = api::find(name).unwrap_or_else(|| panic!("no function {name}"));
        let (mut values, mut rooms, mut kept) = (Vec::new(), Vec::new(), Vec::new());
        for letter in f.args.bytes() {
            let mut room = usize::MAX;
            values.push(match letter {
                b'q' => u64::from(words.next()) | u64::from(words.next()) << 32,
                b'p' => match words.behind() {
                    Behind::Place(place) => place,
                    Behind::Address { at, room: r } => {
                        room = r;
                        at
                    }
                    Behind::Bytes(mut bytes) => {
                        room = bytes.len();
                        // A text of C needs its zero.
                        bytes.push(0);
                        // Numbers lie at a multiple of four.
                        let mut aligned = vec![0u32; bytes.len().div_ceil(4)];
                        bytemuck::cast_slice_mut::<u32, u8>(&mut aligned)[..bytes.len()]
                            .copy_from_slice(&bytes);
                        kept.push(aligned);
                        kept.last().map_or(0, |b| b.as_ptr() as u64)
                    }
                },
                _ => words.int(),
            });
            rooms.push(room);
        }
        self.call(name, &values, &rooms)
    }
}
