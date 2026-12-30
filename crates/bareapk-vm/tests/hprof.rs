//! Reads a heap dump again and compares it with what the program made.

use std::collections::HashMap;
use std::path::PathBuf;

use bareapk_vm::{Options, Ref, Vm};

mod common;
use common::{Printed, registry, session};

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> &'a [u8] {
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        a
    }
    fn u8(&mut self) -> u8 {
        self.take(1)[0]
    }
    fn u16(&mut self) -> usize {
        u16::from_be_bytes(self.take(2).try_into().unwrap()).into()
    }
    fn u32(&mut self) -> u32 {
        u32::from_be_bytes(self.take(4).try_into().unwrap())
    }
}

fn size_of(kind: u8) -> usize {
    match kind {
        4 | 8 => 1,
        5 | 9 => 2,
        2 | 6 | 10 => 4,
        7 | 11 => 8,
        other => panic!("type {other}"),
    }
}

#[derive(Default)]
struct Seen {
    names: HashMap<u32, String>,
    /// Name of each class by its object.
    classes: HashMap<u32, String>,
    /// Superclass, and names and types of the fields of each class.
    shapes: HashMap<u32, (u32, Vec<(u32, u8)>)>,
    /// Class and bytes of each object.
    objects: HashMap<u32, (u32, Vec<u8>)>,
    /// Type and bytes of each array of numbers.
    numbers: HashMap<u32, (u8, Vec<u8>)>,
    arrays: HashMap<u32, Vec<u32>>,
    roots: usize,
    ended: bool,
}

fn read(dump: &[u8]) -> Seen {
    let mut r = Reader(dump);
    assert_eq!(r.take(19), b"JAVA PROFILE 1.0.3\0");
    assert_eq!(r.u32(), 4);
    r.take(8);
    let mut seen = Seen::default();
    while !r.0.is_empty() {
        let (tag, _, len) = (r.u8(), r.u32(), r.u32());
        let mut body = Reader(r.take(len as usize));
        match tag {
            0x01 => {
                let id = body.u32();
                seen.names.insert(id, String::from_utf8(body.0.to_vec()).unwrap());
            }
            0x02 => {
                let words = [body.u32(), body.u32(), body.u32(), body.u32()];
                seen.classes.insert(words[1], seen.names[&words[3]].clone());
            }
            0x05 => {}
            0x1c => {
                while !body.0.is_empty() {
                    segment(&mut body, &mut seen);
                }
            }
            0x2c => seen.ended = true,
            other => panic!("record {other:#x}"),
        }
    }
    seen
}

fn segment(r: &mut Reader<'_>, seen: &mut Seen) {
    let kind = r.u8();
    match kind {
        0xfe => _ = (r.u32(), r.u32()),
        0x05 | 0xff => {
            r.u32();
            seen.roots += 1;
        }
        0x01 => {
            r.take(8);
            seen.roots += 1;
        }
        0x08 => {
            r.take(12);
            seen.roots += 1;
        }
        0x20 => {
            let id = r.u32();
            r.u32();
            let parent = r.u32();
            r.take(5 * 4 + 4);
            assert_eq!(r.u16(), 0);
            for _ in 0..r.u16() {
                assert!(seen.names.contains_key(&r.u32()));
                let size = size_of(r.u8());
                r.take(size);
            }
            let fields = (0..r.u16()).map(|_| (r.u32(), r.u8())).collect();
            seen.shapes.insert(id, (parent, fields));
        }
        0x21 => {
            let (id, _, class, len) = (r.u32(), r.u32(), r.u32(), r.u32());
            let bytes = r.take(len as usize).to_vec();
            seen.objects.insert(id, (class, bytes));
        }
        0x22 => {
            let (id, _, len, _class) = (r.u32(), r.u32(), r.u32(), r.u32());
            seen.arrays.insert(id, (0..len).map(|_| r.u32()).collect());
        }
        0x23 => {
            let (id, _, len, kind) = (r.u32(), r.u32(), r.u32(), r.u8());
            let bytes = r.take(len as usize * size_of(kind)).to_vec();
            seen.numbers.insert(id, (kind, bytes));
        }
        other => panic!("part {other:#x} of a segment"),
    }
}

impl Seen {
    /// The value of a field, looked up as a tool does it.
    fn field(&self, object: u32, name: &str) -> &[u8] {
        let (mut class, bytes) = (self.objects[&object].0, &self.objects[&object].1);
        let mut at = 0;
        while class != 0 {
            let (parent, fields) = &self.shapes[&class];
            for (id, kind) in fields {
                let size = size_of(*kind);
                if self.names[id] == name {
                    return &bytes[at..at + size];
                }
                at += size;
            }
            class = *parent;
        }
        panic!("no field {name}")
    }

    fn reference(&self, object: u32, name: &str) -> u32 {
        u32::from_be_bytes(self.field(object, name).try_into().unwrap())
    }
}

#[test]
fn a_dump_has_all_objects() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let os = session(&image, &std::env::temp_dir(), &Printed::default()).unwrap();
    let env = Vm::start(Options::new(&image, os), registry()).unwrap_or_else(|e| panic!("{e}"));
    let list = env.new_object("java/util/ArrayList", "()V", ()).unwrap();
    let kept = env.global(list);
    for text in ["narrow text", "wide \u{e4}\u{4e16}"] {
        let text = env.new_string(text).unwrap();
        env.call::<bool>(kept.get(&env), "add", "(Ljava/lang/Object;)Z", (text,)).unwrap();
    }
    let numbers = env.new_array_from(&[1i64, -2, i64::MAX]).unwrap();
    env.call::<bool>(kept.get(&env), "add", "(Ljava/lang/Object;)Z", (numbers,)).unwrap();

    let mut dump = Vec::new();
    env.dump_heap(1, &mut dump).unwrap();
    let seen = read(&dump);
    assert!(seen.ended && seen.roots > 100);
    let list: Ref = kept.get(&env);
    let id = list.offset();
    assert_eq!(seen.classes[&seen.objects[&id].0], "java.util.ArrayList");
    assert_eq!(seen.reference(id, "size"), 3);
    let elements = &seen.arrays[&seen.reference(id, "elementData")];
    let text = |object: u32| {
        assert_eq!(seen.classes[&seen.objects[&object].0], "java.lang.String");
        let (kind, bytes) = &seen.numbers[&seen.reference(object, "value")];
        match kind {
            8 => String::from_utf8(bytes.clone()).unwrap(),
            5 => {
                let (units, _) = bytes.as_chunks::<2>();
                String::from_utf16(&units.iter().map(|u| u16::from_be_bytes(*u)).collect::<Vec<_>>()).unwrap()
            }
            other => panic!("a text of type {other}"),
        }
    };
    assert_eq!((text(elements[0]), text(elements[1])), ("narrow text".into(), "wide \u{e4}\u{4e16}".into()));
    let wide: Vec<u8> = [1i64, -2, i64::MAX].iter().flat_map(|v| v.to_be_bytes()).collect();
    assert_eq!(seen.numbers[&elements[2]], (11, wide));
    // Each reference leads to something in the dump.
    let known = |id: &u32| {
        *id == 0
            || seen.objects.contains_key(id)
            || seen.arrays.contains_key(id)
            || seen.numbers.contains_key(id)
            || seen.classes.contains_key(id)
    };
    assert!(seen.arrays.values().flatten().all(known));
}
