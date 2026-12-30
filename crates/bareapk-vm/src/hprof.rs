//! Heap dumps in the format that Android Studio and other tools read: HPROF, version 1.0.3 with names of 32 bits.
//!
//! A dump has all living objects with their fields, all classes with their static fields, and the places that keep objects
//! alive. The number of an object is its place in the memory range.

use std::collections::HashMap;
use std::io::{self, Write};
use std::sync::atomic::Ordering::*;

use crate::class::{Class, flag};
use crate::mem::collect::object_size;
use crate::object::{ARRAY_LENGTH, STRING_COUNT, STRING_DATA, array_data, shift_of};
use crate::{Env, Vm};

const STRING: u8 = 0x01;
const LOAD_CLASS: u8 = 0x02;
const STACK_TRACE: u8 = 0x05;
const HEAP_DUMP_SEGMENT: u8 = 0x1c;
const HEAP_DUMP_END: u8 = 0x2c;

const ROOT_GLOBAL: u8 = 0x01;
const ROOT_STICKY_CLASS: u8 = 0x05;
const ROOT_THREAD: u8 = 0x08;
const ROOT_UNKNOWN: u8 = 0xff;
const CLASS_DUMP: u8 = 0x20;
const INSTANCE_DUMP: u8 = 0x21;
const OBJECT_ARRAY_DUMP: u8 = 0x22;
const PRIMITIVE_ARRAY_DUMP: u8 = 0x23;
/// Names the heap that the next objects belong to. Only Android has it.
const HEAP_INFO: u8 = 0xfe;

/// Records of a segment are written when they have this many bytes.
const SEGMENT: usize = 1 << 20;
/// All stack traces are this empty one.
const NO_TRACE: u32 = 1;

/// The number that the format has for a type.
fn type_code(letter: u8) -> u8 {
    match letter {
        b'Z' => 4,
        b'C' => 5,
        b'F' => 6,
        b'D' => 7,
        b'B' => 8,
        b'S' => 9,
        b'I' => 10,
        b'J' => 11,
        _ => 2,
    }
}

struct Dump<'a, W: Write> {
    vm: &'a Vm,
    out: W,
    names: HashMap<String, u32>,
    /// Records that wait for the end of their segment.
    segment: Vec<u8>,
}

impl<W: Write> Dump<'_, W> {
    fn record(&mut self, tag: u8, body: &[u8]) -> io::Result<()> {
        self.out.write_all(&[tag])?;
        self.out.write_all(&0u32.to_be_bytes())?;
        self.out.write_all(&(body.len() as u32).to_be_bytes())?;
        self.out.write_all(body)
    }

    /// The number of a name. Its record comes in front of everything that uses it, because segments are written later.
    fn name(&mut self, text: &str) -> io::Result<u32> {
        if let Some(id) = self.names.get(text) {
            return Ok(*id);
        }
        let id = self.names.len() as u32 + 1;
        self.names.insert(text.to_owned(), id);
        self.record(STRING, &[&id.to_be_bytes()[..], text.as_bytes()].concat())?;
        Ok(id)
    }

    fn u8(&mut self, v: u8) {
        self.segment.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.segment.extend(v.to_be_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.segment.extend(v.to_be_bytes());
    }

    fn end_segment(&mut self) -> io::Result<()> {
        if !self.segment.is_empty() {
            let segment = std::mem::take(&mut self.segment);
            self.record(HEAP_DUMP_SEGMENT, &segment)?;
            self.segment = segment;
            self.segment.clear();
        }
        Ok(())
    }

    /// Copies values with `1 << shift` bytes each from the heap, and turns their bytes around.
    fn values(&mut self, at: u32, count: u32, shift: u32) {
        let (size, start) = (1usize << shift, self.vm.space().at(at).cast_const());
        for i in 0..count as usize {
            // SAFETY: the callers pass places inside of objects, and the world is stopped.
            let bytes = unsafe { std::slice::from_raw_parts(start.add(i * size), size) };
            self.segment.extend(bytes.iter().rev());
        }
    }

    fn root(&mut self, kind: u8, object: u32) {
        if object != 0 {
            self.u8(kind);
            self.u32(object);
        }
    }

    fn class_dump(&mut self, class: &'static Class) -> io::Result<()> {
        let statics = &class.fields()[..class.static_count as usize];
        let mut names = Vec::with_capacity(class.fields().len());
        for f in class.fields() {
            names.push(self.name(&f.name())?);
        }
        // Tools show a string by the array in its field `value`, which no string of Android has.
        let value = if class.is_string() { Some(self.name("value")?) } else { None };
        let parent = class.parent().map_or(0, |p| p.object().offset());
        let loader = self.vm.word(class.object().offset() + self.vm.mirror_fields().class_loader);
        self.u8(CLASS_DUMP);
        self.u32(class.object().offset());
        self.u32(NO_TRACE);
        // The last four are signers, domain, and two that the format keeps for later.
        for word in [parent, loader, 0, 0, 0, 0] {
            self.u32(word);
        }
        self.u32(class.object_size);
        self.u16(0);
        self.u16(statics.len() as u16);
        for (f, name) in statics.iter().zip(&names) {
            self.u32(*name);
            self.u8(type_code(f.letter()));
            self.values(class.object().offset() + f.offset(), 1, shift_of(f.letter()));
        }
        let fields = &class.fields()[statics.len()..];
        self.u16((fields.len() + usize::from(value.is_some())) as u16);
        for (f, name) in fields.iter().zip(&names[statics.len()..]) {
            self.u32(*name);
            self.u8(type_code(f.letter()));
        }
        if let Some(name) = value {
            self.u32(name);
            self.u8(type_code(b'L'));
        }
        Ok(())
    }

    fn array(&mut self, object: u32, class: &'static Class) {
        let (length, shift) = (self.vm.word(object + ARRAY_LENGTH), shift_of(class.letter));
        let is_object = class.letter == b'L';
        self.u8(if is_object { OBJECT_ARRAY_DUMP } else { PRIMITIVE_ARRAY_DUMP });
        self.u32(object);
        self.u32(NO_TRACE);
        self.u32(length);
        if is_object {
            self.u32(class.object().offset())
        } else {
            self.u8(type_code(class.letter))
        }
        self.values(object + array_data(shift), length, shift);
    }

    fn instance(&mut self, object: u32, class: &'static Class) {
        self.u8(INSTANCE_DUMP);
        self.u32(object);
        self.u32(NO_TRACE);
        self.u32(class.object().offset());
        let length_at = self.segment.len();
        self.u32(0);
        // The fields of the class itself come first, then those of each superclass.
        let mut up = Some(class);
        while let Some(c) = up {
            for f in &c.fields()[c.static_count as usize..] {
                self.values(object + f.offset(), 1, shift_of(f.letter()));
            }
            if c.is_string() {
                self.u32(text_of(object));
            }
            up = c.parent();
        }
        let length = (self.segment.len() - length_at - 4) as u32;
        self.segment[length_at..length_at + 4].copy_from_slice(&length.to_be_bytes());
        if class.is_string() {
            let count = self.vm.word(object + STRING_COUNT);
            let wide = count & 1;
            self.u8(PRIMITIVE_ARRAY_DUMP);
            self.u32(text_of(object));
            self.u32(NO_TRACE);
            self.u32(count >> 1);
            self.u8(type_code(if wide == 1 { b'C' } else { b'B' }));
            self.values(object + STRING_DATA, count >> 1, wide);
        }
    }
}

/// The number for the text of a string. No object has an odd one.
fn text_of(string: u32) -> u32 {
    string | 1
}

impl Env {
    /// Writes a dump of the heap. All other threads wait until it is done. `time_ms` counts from 1970.
    pub fn dump_heap(&self, time_ms: u64, out: impl Write) -> io::Result<()> {
        self.collect_garbage();
        let vm = self.vm().clone();
        let world = self.blocking(|| vm.threads.world.lock().unwrap_or_else(|e| e.into_inner()));
        let stopped = vm.stop_world(Some(self), world);
        let mut d = Dump { vm: &vm, out, names: HashMap::new(), segment: Vec::with_capacity(SEGMENT * 2) };
        d.out.write_all(b"JAVA PROFILE 1.0.3\0")?;
        d.out.write_all(&4u32.to_be_bytes())?;
        d.out.write_all(&time_ms.to_be_bytes())?;
        let classes = vm.classes().clone();
        for (i, class) in classes.iter().enumerate() {
            let name = d.name(&class.name())?;
            let words = [i as u32 + 1, class.object().offset(), NO_TRACE, name];
            d.record(LOAD_CLASS, &words.map(u32::to_be_bytes).concat())?;
        }
        d.record(STACK_TRACE, &[NO_TRACE, 0, 0].map(u32::to_be_bytes).concat())?;
        let heap = d.name("app")?;
        d.u8(HEAP_INFO);
        d.u32(u32::from(b'A'));
        d.u32(heap);

        classes.iter().for_each(|c| d.root(ROOT_STICKY_CLASS, c.object().offset()));
        vm.globals.update(|r| {
            // The second number is that of the handle, which the format wants and nobody reads.
            d.root(ROOT_GLOBAL, r.offset());
            d.u32(r.offset());
            r
        });
        for env in stopped.others.iter().copied().chain([self]) {
            let peer = env.peer.get().offset();
            if peer != 0 {
                d.root(ROOT_THREAD, peer);
                d.u32(env.tid());
                d.u32(NO_TRACE);
            }
            env.each_rooted(|r| d.root(ROOT_UNKNOWN, r.offset()));
        }
        let mut result = Ok(());
        vm.heap().each_object(|o| {
            if result.is_err() {
                return;
            }
            let class = vm.class_at(o);
            if class.flags & flag::CLASS != 0 {
                result = d.class_dump(vm.class_of_mirror(o));
            } else if class.is_array() {
                d.array(o, class);
            } else {
                d.instance(o, class);
            }
            debug_assert!(object_size(&vm, o) > 0);
            if result.is_ok() && d.segment.len() >= SEGMENT {
                result = d.end_segment();
            }
        });
        result?;
        d.end_segment()?;
        d.record(HEAP_DUMP_END, &[])?;
        d.out.flush()
    }
}

/// Writes to a descriptor of the session.
pub(crate) struct ToDescriptor<'a> {
    pub os: &'a bareapk_os::Os,
    pub fd: bareapk_os::Fd,
}

impl Write for ToDescriptor<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.os.write(self.fd, bytes).map_err(|e| io::Error::other(e.message()))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
