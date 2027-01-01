//! What the app has set in a context, as far as the calls themselves need it. The rest is known only to the other side.

use std::collections::HashMap;
use std::ffi::CString;
use std::sync::Arc;

use super::arrays::{Arrays, index_bytes, largest_index};
use super::functions::{Behind, Function, Own, all};
use super::mapped::Mapped;
use super::names;
use super::stream::{LARGE, Page, Stream};
use super::table::BETWEEN;
use crate::api::{Args, Gl, Stop};
use crate::gl;
use crate::names::Names;
use crate::pixels::outside::{Outside, Store, strides};

/// A page can do this version of OpenGL ES.
const VERSION: u32 = 30;
/// Room for a list of extensions.
const TEXT_ROOM: usize = 1 << 14;
/// More instances than any draw has: the draw is a plain one.
const PLAIN: u32 = u32::MAX;

pub struct Context {
    pub(super) stream: Stream,
    unpack: Store,
    pack: Store,
    /// The names of the buffers for vertices and for pixels, which decide what an address means.
    array_buffer: u32,
    pack_buffer: u32,
    unpack_buffer: u32,
    arrays: Arrays,
    pub(super) mapped: HashMap<u32, Mapped>,
    /// An error that the other side does not know.
    error: u32,
    /// Texts that the app has the address of.
    texts: HashMap<String, CString>,
    extensions: Option<Vec<String>>,
    /// What the card says about itself.
    pub(super) names: Arc<Names>,
    /// The texts for the log that nobody has read.
    notes: Vec<String>,
    /// The other side has thrown its part away.
    is_ended: bool,
}

impl Drop for Context {
    /// The other side waits for the next block in the memory of the last one, so it must know that none comes.
    fn drop(&mut self) {
        self.end();
    }
}

/// One of the functions between the two sides.
pub(super) fn between(name: &str) -> &'static Function {
    BETWEEN.iter().find(|f| f.name == name).expect("the list has all names of this file")
}

fn fail<T>(error: u32) -> Gl<T> {
    Err(Stop::Error(error))
}

impl Context {
    pub(super) fn new(page: Arc<dyn Page>, number: u32) -> Self {
        let mut stream = Stream::new(page, number);
        stream.begin(between(names::NAMES).number());
        let list: Vec<_> = all().map(|f| format!("{} {} {}", f.name, f.args, f.result)).collect();
        stream.put_bytes(list.join("\n").as_bytes());
        stream.end();
        Self {
            stream,
            unpack: Store::default(),
            pack: Store::default(),
            array_buffer: 0,
            pack_buffer: 0,
            unpack_buffer: 0,
            arrays: Arrays::default(),
            mapped: HashMap::new(),
            error: 0,
            texts: HashMap::new(),
            extensions: None,
            names: Arc::default(),
            notes: Vec::new(),
            is_ended: false,
        }
    }

    /// Throws away what the other side has. No call may follow.
    pub(super) fn end(&mut self) {
        if !std::mem::replace(&mut self.is_ended, true) {
            self.tell(names::DESTROY, &[]);
        }
    }

    /// Texts for the log that nobody has read.
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    /// Says how pixels that come from the app lie in memory, and returns what was set before.
    pub fn replace_unpack(&mut self, store: Store) -> Store {
        let before = std::mem::replace(&mut self.unpack, store);
        let values = [
            (gl::UNPACK_ALIGNMENT, store.alignment, before.alignment),
            (gl::UNPACK_ROW_LENGTH, store.row_length, before.row_length),
            (gl::UNPACK_IMAGE_HEIGHT, store.image_height, before.image_height),
            (gl::UNPACK_SKIP_PIXELS, store.skip_pixels, before.skip_pixels),
            (gl::UNPACK_SKIP_ROWS, store.skip_rows, before.skip_rows),
            (gl::UNPACK_SKIP_IMAGES, store.skip_images, before.skip_images),
        ];
        let set = super::functions::find("glPixelStorei").expect("the list has it");
        for (what, value, _) in values.into_iter().filter(|(_, new, old)| new != old) {
            self.numbers(set, &[what, value]);
        }
        before
    }

    pub(super) fn set_view(&mut self, width: u32, height: u32) {
        for name in ["glViewport", "glScissor"] {
            let set = super::functions::find(name).expect("the list has it");
            self.numbers(set, &[0, 0, width, height]);
        }
    }

    /// Runs one of the functions between the two sides that has only numbers.
    pub(super) fn tell(&mut self, name: &str, numbers: &[u32]) {
        self.numbers(between(name), numbers);
    }

    pub(super) fn ask(&mut self, name: &str, numbers: &[u32]) -> u64 {
        self.stream.begin(between(name).number());
        numbers.iter().for_each(|n| self.stream.put(*n));
        self.stream.end_and_wait()
    }

    /// Shows the picture. The next one has the size `next`.
    pub(super) fn end_frame(&mut self, (width, height): (u32, u32)) {
        self.stream.begin(between(names::SHOW).number());
        self.stream.put(width);
        self.stream.put(height);
        self.stream.end_frame();
    }

    fn numbers(&mut self, f: &'static Function, numbers: &[u32]) {
        self.stream.begin(f.number());
        numbers.iter().for_each(|n| self.stream.put(*n));
        self.stream.end();
    }

    /// Calls a function. An error of the program waits for `glGetError`. A bad address is the only other failure.
    pub fn call(&mut self, f: &'static Function, a: &Args<'_>) -> Result<u64, Stop> {
        let done = match f.own {
            Some(own) => self.call_own(f, own, a),
            None => self.forward(f, a),
        };
        match done {
            Err(Stop::Error(error)) => {
                if self.error == 0 {
                    self.error = error;
                }
                self.notes.push(format!("{}: error {error:#x}", f.name));
                Ok(0)
            }
            other => other,
        }
    }

    /// Writes the call as it is.
    fn forward(&mut self, f: &'static Function, a: &Args<'_>) -> Gl<u64> {
        // First everything that can fail, because a call that has begun must end.
        let address = f.args.rfind('p');
        let data = match address {
            Some(i) if f.behind != Behind::Answer => self.data(f, i, a)?,
            _ => Data::None,
        };
        let mut waits = f.result != 'v' || f.behind == Behind::Answer;
        self.stream.begin(f.number());
        for (i, letter) in f.args.bytes().enumerate() {
            match letter {
                b'q' => {
                    self.stream.put(a.l(i) as u32);
                    self.stream.put((a.l(i) >> 32) as u32);
                }
                b'p' if f.behind == Behind::Answer => self.stream.put_address(a.address(i), a.room(i)),
                b'p' => match &data {
                    Data::None => self.stream.put_place(a.u(i)),
                    // The bytes of the app stay as they are while it waits.
                    Data::Bytes(bytes) if bytes.len() > LARGE => {
                        waits = true;
                        self.stream.put_address(bytes.as_ptr() as u64, bytes.len());
                    }
                    Data::Bytes(bytes) => self.stream.put_bytes(bytes),
                    Data::Text(text) => self.stream.put_bytes(text.as_bytes()),
                },
                _ => self.stream.put(a.u(i)),
            }
        }
        if waits {
            Ok(self.stream.end_and_wait())
        } else {
            self.stream.end();
            Ok(0)
        }
    }

    /// What lies behind the last address of a call.
    fn data<'a>(&self, f: &Function, i: usize, a: &Args<'a>) -> Gl<Data<'a>> {
        let from_buffer = self.unpack_buffer != 0 && f.name.contains("Tex");
        if from_buffer || (a.is_null(i) && f.behind != Behind::Text) {
            return Ok(Data::None);
        }
        let count = |v: i64| usize::try_from(v).map_err(|_| Stop::Error(gl::INVALID_VALUE));
        let len = match f.behind {
            Behind::Text => return Ok(Data::Text(a.text(i)?)),
            Behind::Nothing | Behind::Answer => return Ok(Data::None),
            Behind::Bytes(size) if f.args.as_bytes()[size] == b'l' => count(a.l(size))?,
            Behind::Bytes(size) => count(a.i(size).into())?,
            Behind::Words(number, each) => count(a.i(number).into())?.saturating_mul(4 * each),
            Behind::Fixed(number) => 4 * number,
            Behind::Color if a.u(0) == gl::COLOR => 16,
            Behind::Color => 4,
            Behind::Pixels { size, planes, format } => {
                let outside = Outside { format: a.u(format), ty: a.u(format + 1) };
                // A flat texture has no pictures to skip.
                let flat = Store { image_height: 0, skip_images: 0, ..self.unpack };
                let (store, planes) = planes.map_or((&flat, 1), |p| (&self.unpack, a.i(p)));
                pixels(store, outside, [a.i(size), a.i(size + 1), planes])?
            }
        };
        Ok(Data::Bytes(a.bytes(i, len)?))
    }

    fn call_own(&mut self, f: &'static Function, own: Own, a: &Args<'_>) -> Gl<u64> {
        match own {
            Own::BindBuffer => {
                match a.u(0) {
                    gl::ARRAY_BUFFER => self.array_buffer = a.u(1),
                    gl::ELEMENT_ARRAY_BUFFER => self.arrays.now().elements = a.u(1),
                    gl::PIXEL_PACK_BUFFER => self.pack_buffer = a.u(1),
                    gl::PIXEL_UNPACK_BUFFER => self.unpack_buffer = a.u(1),
                    _ => {}
                }
                self.forward(f, a)
            }
            Own::DeleteBuffers => {
                let count = usize::try_from(a.i(0)).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
                for name in a.list::<u32>(1, count)?.iter().filter(|n| **n != 0) {
                    let elements = &mut self.arrays.now().elements;
                    let bound =
                        [&mut self.array_buffer, &mut self.pack_buffer, &mut self.unpack_buffer, elements];
                    bound.into_iter().filter(|b| **b == *name).for_each(|b| *b = 0);
                }
                self.forward(f, a)
            }
            Own::BindVertexArray => {
                self.arrays.bind(a.u(0));
                self.forward(f, a)
            }
            Own::DeleteVertexArrays => {
                let count = usize::try_from(a.i(0)).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
                a.list::<u32>(1, count)?.iter().for_each(|name| self.arrays.delete(*name));
                self.forward(f, a)
            }
            Own::EnableVertexAttribArray | Own::DisableVertexAttribArray => {
                self.arrays.enable(a.u(0), own == Own::EnableVertexAttribArray);
                self.forward(f, a)
            }
            Own::VertexAttribPointer | Own::VertexAttribIPointer => {
                let is_place = self.array_buffer != 0 || a.is_null(f.args.len() - 1);
                if self.arrays.point(a, own == Own::VertexAttribIPointer, is_place)? {
                    return self.forward(f, a);
                }
                Ok(0)
            }
            Own::DrawArrays | Own::DrawArraysInstanced => {
                let end = i64::from(a.i(1)) + i64::from(a.i(2));
                self.arrays.send(&mut self.stream, u64::try_from(end).ok(), a.memory())?;
                self.forward(f, a)
            }
            Own::DrawElements => self.draw_elements(f, a, [0, 1, 2, 3], PLAIN),
            Own::DrawElementsInstanced => self.draw_elements(f, a, [0, 1, 2, 3], a.u(4)),
            Own::DrawRangeElements => self.draw_elements(f, a, [0, 3, 4, 5], PLAIN),
            Own::PixelStorei => {
                self.store(a.u(0), a.u(1));
                self.forward(f, a)
            }
            Own::ReadPixels => self.read_pixels(f, a),
            Own::ShaderSource => {
                let count = usize::try_from(a.i(1)).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
                let lengths = if a.is_null(3) { None } else { Some(a.list::<i32>(3, count)?) };
                let mut text = Vec::new();
                for i in 0..count {
                    let length = lengths.as_ref().and_then(|l| usize::try_from(l[i]).ok());
                    text.extend(a.text_of_pointer(2, i, length)?);
                }
                self.stream.begin(f.number());
                self.stream.put(a.u(0));
                self.stream.put_bytes(&text);
                self.stream.end();
                Ok(0)
            }
            Own::TransformFeedbackVaryings => {
                let names = texts(a, 2, a.i(1))?;
                self.stream.begin(f.number());
                [a.u(0), a.u(1)].into_iter().for_each(|n| self.stream.put(n));
                self.stream.put_bytes(names.as_bytes());
                self.stream.put(a.u(3));
                self.stream.end();
                Ok(0)
            }
            Own::GetUniformIndices => {
                let names = texts(a, 2, a.i(1))?;
                self.stream.begin(f.number());
                [a.u(0), a.u(1)].into_iter().for_each(|n| self.stream.put(n));
                self.stream.put_bytes(names.as_bytes());
                self.stream.put_address(a.address(3), a.room(3));
                Ok(self.stream.end_and_wait())
            }
            Own::GetActiveUniformsiv => {
                let count = usize::try_from(a.i(1)).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
                let indices = a.bytes(2, count.saturating_mul(4))?;
                self.stream.begin(f.number());
                [a.u(0), a.u(1)].into_iter().for_each(|n| self.stream.put(n));
                self.stream.put_bytes(indices);
                self.stream.put(a.u(3));
                self.stream.put_address(a.address(4), a.room(4));
                Ok(self.stream.end_and_wait())
            }
            Own::Flush => {
                self.forward(f, a)?;
                self.stream.send(false);
                Ok(0)
            }
            Own::GetError => match std::mem::take(&mut self.error) {
                0 => self.forward(f, a),
                own => Ok(own.into()),
            },
            Own::GetString => {
                let text = self.text(a.u(0))?;
                Ok(self.keep_text(text))
            }
            Own::GetStringi => {
                if a.u(0) != gl::EXTENSIONS {
                    return fail(gl::INVALID_ENUM);
                }
                let text = self.extensions().get(a.u(1) as usize).cloned();
                text.map(|t| self.keep_text(t)).ok_or(Stop::Error(gl::INVALID_VALUE))
            }
            Own::MapBuffer => {
                // Only the extension has it, and only for writing.
                let access = gl::MAP_WRITE_BIT | gl::MAP_INVALIDATE_BUFFER_BIT;
                let size = self.buffer_size(a.u(0));
                self.map(a.u(0), 0, size, access)
            }
            Own::MapBufferRange => self.map(a.u(0), a.l(1), a.l(2), a.u(3)),
            Own::FlushMappedBufferRange => self.flush_mapped(a.u(0), a.l(1), a.l(2)),
            Own::UnmapBuffer => self.unmap(a.u(0)),
        }
    }

    /// Draws with indices. `at` has the places of the mode, the count, the type and the indices in the arguments.
    fn draw_elements(
        &mut self,
        f: &'static Function,
        a: &Args<'_>,
        at: [usize; 4],
        instances: u32,
    ) -> Gl<u64> {
        let [mode, count, ty, place] = at;
        if self.arrays.now().elements != 0 {
            // Nobody here knows the largest index in a buffer, so all vertices travel.
            self.arrays.send(&mut self.stream, None, a.memory())?;
            return self.forward(f, a);
        }
        let number = usize::try_from(a.i(count)).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
        let each = index_bytes(a.u(ty)).ok_or(Stop::Error(gl::INVALID_ENUM))?;
        let indices = a.bytes(place, number.saturating_mul(each))?;
        let end = if self.arrays.has_own() { largest_index(indices, each) + 1 } else { 0 };
        self.arrays.send(&mut self.stream, Some(end), a.memory())?;
        self.stream.begin(between(names::ELEMENTS).number());
        [a.u(mode), a.u(count), a.u(ty), instances].into_iter().for_each(|n| self.stream.put(n));
        self.stream.put_bytes(indices);
        self.stream.end();
        Ok(0)
    }

    fn read_pixels(&mut self, f: &'static Function, a: &Args<'_>) -> Gl<u64> {
        self.stream.finish();
        let numbers: Vec<u32> = (0..6).map(|i| a.u(i)).collect();
        if self.pack_buffer != 0 {
            self.stream.begin(f.number());
            numbers.iter().for_each(|n| self.stream.put(*n));
            self.stream.put_place(a.u(6));
            self.stream.end();
            return Ok(0);
        }
        let outside = Outside { format: a.u(4), ty: a.u(5) };
        let needed = pixels(&self.pack, outside, [a.i(2), a.i(3), 1])?;
        if a.is_null(6) || needed > a.room(6) {
            return Err(Stop::Fault { argument: 6, needed });
        }
        self.stream.begin(f.number());
        numbers.iter().for_each(|n| self.stream.put(*n));
        self.stream.put_address(a.address(6), needed);
        self.stream.end_and_wait();
        Ok(0)
    }

    fn store(&mut self, what: u32, value: u32) {
        let (unpack, pack) = (&mut self.unpack, &mut self.pack);
        match what {
            gl::UNPACK_ALIGNMENT => unpack.alignment = value,
            gl::UNPACK_ROW_LENGTH => unpack.row_length = value,
            gl::UNPACK_IMAGE_HEIGHT => unpack.image_height = value,
            gl::UNPACK_SKIP_PIXELS => unpack.skip_pixels = value,
            gl::UNPACK_SKIP_ROWS => unpack.skip_rows = value,
            gl::UNPACK_SKIP_IMAGES => unpack.skip_images = value,
            gl::PACK_ALIGNMENT => pack.alignment = value,
            gl::PACK_ROW_LENGTH => pack.row_length = value,
            gl::PACK_SKIP_PIXELS => pack.skip_pixels = value,
            gl::PACK_SKIP_ROWS => pack.skip_rows = value,
            _ => {}
        }
    }

    fn text(&mut self, what: u32) -> Gl<String> {
        Ok(match what {
            gl::VENDOR => self.names.vendor().to_owned(),
            gl::RENDERER => {
                let names = self.names.clone();
                names.renderer(|| format!("BareAPK ({})", self.text_of_page(names::TEXT_RENDERER)))
            }
            gl::VERSION => self.names.version_text(VERSION),
            gl::SHADING_LANGUAGE_VERSION => "OpenGL ES GLSL ES 3.00".into(),
            gl::EXTENSIONS => self.extensions().join(" "),
            _ => return fail(gl::INVALID_ENUM),
        })
    }

    fn extensions(&mut self) -> &[String] {
        if self.extensions.is_none() {
            let text = self.text_of_page(names::TEXT_EXTENSIONS);
            let given = self.names.given_extensions();
            let is_shown = |name: &&str| given.is_none_or(|list| list.iter().any(|own| own == name));
            let own = text.split_whitespace().filter(is_shown).map(str::to_owned).collect();
            self.extensions = Some(own);
        }
        self.extensions.as_deref().unwrap_or_default()
    }

    fn text_of_page(&mut self, which: u32) -> String {
        let (mut room, mut length) = (vec![0u8; TEXT_ROOM], 0u32);
        self.stream.begin(between(names::TEXT).number());
        self.stream.put(which);
        self.stream.put(TEXT_ROOM as u32);
        self.stream.put_address(&raw mut length as u64, 4);
        self.stream.put_address(room.as_mut_ptr() as u64, TEXT_ROOM);
        self.stream.end_and_wait();
        room.truncate(length as usize);
        String::from_utf8_lossy(&room).into_owned()
    }

    /// The address of a text that stays as long as the context.
    fn keep_text(&mut self, text: String) -> u64 {
        let kept =
            self.texts.entry(text).or_insert_with_key(|t| CString::new(t.as_str()).unwrap_or_default());
        kept.as_ptr() as u64
    }

    pub(super) fn buffer_size(&mut self, target: u32) -> i64 {
        let mut size = 0i32;
        let get = super::functions::find("glGetBufferParameteriv").expect("the list has it");
        self.stream.begin(get.number());
        self.stream.put(target);
        self.stream.put(gl::BUFFER_SIZE);
        self.stream.put_address(&raw mut size as u64, 4);
        self.stream.end_and_wait();
        size.into()
    }
}

/// The texts behind a list of addresses, one in each line.
fn texts(a: &Args<'_>, list: usize, count: i32) -> Gl<String> {
    let count = usize::try_from(count).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
    let all: Gl<Vec<Vec<u8>>> = (0..count).map(|i| a.text_of_pointer(list, i, None)).collect();
    Ok(all?.iter().map(|t| String::from_utf8_lossy(t)).collect::<Vec<_>>().join("\n"))
}

/// What a call takes with it.
enum Data<'a> {
    /// Nothing, or a place in a buffer.
    None,
    Bytes(&'a [u8]),
    Text(String),
}

/// Bytes of a picture in the memory of the app, from its address to its last pixel.
fn pixels(store: &Store, outside: Outside, size: [i32; 3]) -> Gl<usize> {
    let [Ok(width), Ok(height), Ok(planes)] = size.map(u32::try_from) else {
        return fail(gl::INVALID_VALUE);
    };
    if width == 0 || height == 0 || planes == 0 {
        return Ok(0);
    }
    if outside.bytes() == 0 {
        return fail(gl::INVALID_ENUM);
    }
    let (row, picture) = strides(store, outside, width, height);
    let whole = (planes - 1 + store.skip_images) as usize;
    let rows = (height - 1 + store.skip_rows) as usize;
    let last = (store.skip_pixels + width) as usize * outside.bytes();
    let sum = whole.checked_mul(picture).zip(rows.checked_mul(row)).and_then(|(a, b)| a.checked_add(b));
    sum.and_then(|s| s.checked_add(last)).ok_or(Stop::Error(gl::OUT_OF_MEMORY))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_end_with_their_last_pixel() {
        let rgb = Outside { format: gl::RGB, ty: gl::UNSIGNED_BYTE };
        let plain = Store::default();
        assert_eq!(pixels(&plain, rgb, [3, 2, 1]), Ok(12 + 9));
        assert_eq!(pixels(&plain, rgb, [3, 0, 1]), Ok(0));
        let long = Store { row_length: 5, skip_rows: 1, skip_pixels: 2, ..plain };
        assert_eq!(pixels(&long, rgb, [3, 2, 1]), Ok(2 * 16 + 15));
        assert_eq!(pixels(&plain, rgb, [3, 2, 2]), Ok(24 + 12 + 9));
        assert_eq!(pixels(&plain, rgb, [-1, 2, 1]), Err(Stop::Error(gl::INVALID_VALUE)));
        assert_eq!(pixels(&plain, Outside { ty: 1, ..rgb }, [1, 1, 1]), Err(Stop::Error(gl::INVALID_ENUM)));
    }
}
