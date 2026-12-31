//! Reads files made by the writer in `support`, whole and damaged.

mod support;

use bareapk_dex::{Catch, Dex, Error, Insn, Payload, Value, Visibility, disassemble, parts};
use support::{Aligned, Class, Method, write};

fn sample() -> (Aligned, support::Index) {
    // 0: const/4 v0,#0  1: packed-switch v2,+9  4: div-int v0,v1,v2  6: return v0  7: move-exception v0
    // 8: const/4 v0,#-1  9: return v0  then the switch data at 10
    let code =
        vec![0x0012, 0x022b, 9, 0, 0x0093, 0x0201, 0x000f, 0x000d, 0xf012, 0x000f, 0x0100, 1, 5, 0, 5, 0];
    let method = Method {
        name: "divide",
        ret: "I",
        params: &["I", "I"],
        access: 0x9,
        registers: 3,
        ins: 2,
        code,
        tries: vec![(4, 2, vec![(Some("Ljava/lang/ArithmeticException;"), 7), (None, 7)])],
        // line 10, two parameters without names, then: +4 units and +1 line, +3 units and +2 lines, end
        debug: vec![10, 2, 0, 0, 0x0a + 4, 0x0a + 15 * 4 + 5, 0x0a + 15 * 3 + 6, 0],
    };
    let class = Class {
        name: "Lexample/Sample;",
        parent: "Ljava/lang/Object;",
        interfaces: &["Ljava/lang/Runnable;"],
        static_fields: vec![("A", "I"), ("B", "J"), ("C", "D"), ("D", "Z")],
        fields: vec![("value", "[B")],
        methods: vec![method],
        // -2 as int, 0x1234 as long, 1.0 as double (two high bytes), true
        static_values: vec![4, 0x04, 0xfe, 0x26, 0x34, 0x12, 0x31, 0xf0, 0x3f, 0x3f],
        annotation: Some(|ix| {
            let (ty, name, text) =
                (ix.ty("Lexample/Mark;"), ix.string("names"), ix.string("gr\u{fc}n \u{1f600}"));
            // names = { "...", { } }
            vec![1, ty as u8, 1, name as u8, 0x1c, 2, 0x17, text as u8, 0x1c, 0]
        }),
    };
    let (bytes, ix) = write(&[class], &["Lexample/Mark;", "names", "gr\u{fc}n \u{1f600}"]);
    (Aligned::new(&bytes), ix)
}

#[test]
fn code_moves_to_a_part_and_comes_back() {
    let (file, _) = sample();
    let whole = Dex::parse(file.bytes()).unwrap();
    let method = whole.class_data(&whole.class_def(0).unwrap()).unwrap().methods().unwrap().next().unwrap();
    let off = method.unwrap().code_off;

    let mut bytes = file.bytes().to_vec();
    assert!(parts::cut(&mut bytes, |o| o == off).unwrap().is_empty());
    assert_eq!(bytes, file.bytes(), "what is kept stays");
    let found = parts::cut(&mut bytes, |_| false).unwrap();
    assert_eq!(found.keys().copied().collect::<Vec<_>>(), [parts::part_of(off)]);
    let changed: Vec<usize> = (0..bytes.len()).filter(|&i| bytes[i] != file.bytes()[i]).collect();
    let part = Aligned::new(&found[&parts::part_of(off)]);
    let length = u32::from_le_bytes(part.bytes()[4..8].try_into().unwrap());
    assert!(changed.iter().all(|i| (off..off + length).contains(&(*i as u32))), "nothing else changes");

    let file_without = Aligned::new(&bytes);
    let without = Dex::parse(file_without.bytes()).unwrap().code(off).unwrap();
    assert!(without.insns.is_empty() && without.registers == 0);
    let (now, before) = (parts::code(part.bytes(), off).unwrap().unwrap(), whole.code(off).unwrap());
    assert_eq!((now.insns, now.registers, now.ins), (before.insns, before.registers, before.ins));
    assert_eq!(now.debug_info_off, before.debug_info_off);
    let handlers = |code: &bareapk_dex::Code<'_>| -> Vec<Vec<Catch>> {
        code.tries().map(|t| code.catches(&t).unwrap().map(|c| c.unwrap()).collect()).collect()
    };
    assert_eq!(handlers(&now), handlers(&before));
    assert_eq!(handlers(&now).concat().len(), 2);
}

#[test]
fn reads_all_parts() {
    let (file, ix) = sample();
    let dex = Dex::parse(file.bytes()).unwrap();
    assert_eq!(dex.version(), 39);
    for (i, s) in ix.strings.iter().enumerate() {
        assert_eq!(dex.string(i as u32).unwrap(), s.as_str());
        let bytes = bareapk_dex::mutf8::encode(s.encode_utf16());
        assert_eq!(dex.find_string(&bytes), Some(i as u32));
    }
    assert_eq!(dex.find_type(b"Lexample/None;"), None);
    let class = dex.class_def(0).unwrap();
    assert_eq!(dex.type_name(class.class).unwrap(), "Lexample/Sample;");
    let interfaces = dex.type_list(class.interfaces_off).unwrap();
    assert_eq!(interfaces.iter().collect::<Vec<_>>(), [u32::from(ix.ty("Ljava/lang/Runnable;"))]);

    let data = dex.class_data(&class).unwrap();
    let names: Vec<_> = data.fields().map(|f| dex.field_name(f.unwrap().index).unwrap()).collect();
    assert_eq!(names[4], "Lexample/Sample;->value:[B");
    assert_eq!((data.static_fields, names.len()), (4, 5));

    let values: Vec<_> = dex.static_values(&class).unwrap().iter().map(|v| v.unwrap()).collect();
    assert!(matches!(values[0], Value::Int(-2)));
    assert!(matches!(values[1], Value::Long(0x1234)));
    assert!(matches!(values[2], Value::Double(1.0)));
    assert!(matches!(values[3], Value::Boolean(true)));

    let set = dex.annotations(&class).unwrap().class().unwrap();
    let annotation = set.iter().next().unwrap().unwrap();
    assert_eq!(annotation.visibility, Visibility::Runtime);
    let (name, value) = annotation.value.elements().next().unwrap().unwrap();
    assert_eq!(dex.string(name).unwrap(), "names");
    let Value::Array(array) = value else { panic!("expected an array, got {value:?}") };
    let parts: Vec<_> = array.iter().map(|v| v.unwrap()).collect();
    assert!(matches!(parts[0], Value::String(s) if dex.string(s).unwrap().to_str() == "gr\u{fc}n \u{1f600}"));
    assert!(matches!(parts[1], Value::Array(a) if a.is_empty()));
}

#[test]
fn reads_code() {
    let (file, ix) = sample();
    let dex = Dex::parse(file.bytes()).unwrap();
    let data = dex.class_data(&dex.class_def(0).unwrap()).unwrap();
    let method = data.methods().unwrap().next().unwrap().unwrap();
    assert_eq!(dex.method_name(method.index).unwrap(), "Lexample/Sample;->divide(II)I");
    let code = dex.code(method.code_off).unwrap();
    code.check(&dex).unwrap();
    let catches: Vec<_> = code.catches_at(5).unwrap().unwrap().map(|c| c.unwrap()).collect();
    let ty = Some(u32::from(ix.ty("Ljava/lang/ArithmeticException;")));
    assert_eq!(catches, [Catch { ty, address: 7 }, Catch { ty: None, address: 7 }]);
    assert!(code.catches_at(6).unwrap().is_none());
    let debug = dex.debug_info(code.debug_info_off).unwrap().unwrap();
    let lines: Vec<_> = [0, 3, 4, 6, 7, 9].map(|pc| debug.line_at(pc).unwrap().unwrap()).into();
    assert_eq!(lines, [10, 10, 11, 11, 13, 13]);
    assert_eq!(debug.parameter_names().unwrap(), [None, None]);
    assert_eq!(Payload::decode(code.insns, 10).unwrap().cases(), [(5, 5)]);
    let text = disassemble(&dex, &code);
    assert!(text.contains("0004: div-int v0, v1, v2"), "{text}");
    assert!(text.contains("Ljava/lang/ArithmeticException; -> 0007 * -> 0007"), "{text}");
}

#[test]
fn knows_which_registers_are_read_later() {
    let (file, _) = sample();
    let dex = Dex::parse(file.bytes()).unwrap();
    let data = dex.class_data(&dex.class_def(0).unwrap()).unwrap();
    let mut code = dex.code(data.methods().unwrap().next().unwrap().unwrap().code_off).unwrap();
    let live = |code: &bareapk_dex::Code<'_>, pc| {
        let l = code.live_at(pc, true).unwrap();
        (0..3).filter(|r| l.has(*r)).collect::<Vec<_>>()
    };
    // Before the division both arguments are read. After it only the result is.
    assert_eq!(live(&code, 0), [1, 2]);
    assert_eq!(live(&code, 4), [1, 2]);
    assert_eq!(live(&code, 6), [0]);
    assert_eq!(live(&code, 7), [0; 0]);
    // 0: invoke-static {v1, v2}  3: move-result v0  4: if-eqz v0, +4  6: return v1  7: nop  8: return v2
    code.insns = &[0x2071, 0, 0x0021, 0x000a, 0x0038, 4, 0x010f, 0, 0x020f];
    assert_eq!(live(&code, 0), [1, 2]);
    assert_eq!(live(&code, 4), [0, 1, 2]);
    // The same, but the arguments are not read after the call.
    code.insns = &[0x2071, 0, 0x0021, 0x000a, 0x0038, 4, 0x000f, 0, 0x000f];
    assert_eq!(live(&code, 0), [0; 0]);
    // Until the called method runs, only the caller has them.
    let early = code.live_at(0, false).unwrap();
    assert!(!early.has(0) && early.has(1) && early.has(2));
}

#[test]
fn refuses_bad_code() {
    let (file, _) = sample();
    let dex = Dex::parse(file.bytes()).unwrap();
    let data = dex.class_data(&dex.class_def(0).unwrap()).unwrap();
    let good = dex.code(data.methods().unwrap().next().unwrap().unwrap().code_off).unwrap();
    let check = |insns: &[u16]| {
        let mut code = good;
        code.insns = bytemuck::cast_slice(Vec::leak(insns.to_vec()));
        code.check(&dex)
    };
    let mut insns = good.insns.to_vec();
    assert!(check(&insns).is_ok());
    insns[5] = 0x0301; // v3 does not exist
    assert!(check(&insns).is_err());
    let mut insns = good.insns.to_vec();
    insns[14] = 4; // a case that jumps into the middle of div-int
    assert!(check(&insns).is_err());
    let mut insns = good.insns.to_vec();
    insns[9] = 0; // runs into the switch data
    assert!(check(&insns).is_err());
    assert!(check(&[0x0000]).is_err());
    assert!(matches!(check(&[0x011a, 0xffff, 0x000e]), Err(Error::Index { .. })));
}

/// Reads everything that can be reached. Only a panic is a failure here.
fn walk(bytes: &[u8]) -> bareapk_dex::Result<()> {
    for dex in Dex::parse_all(bytes)? {
        for i in 0..dex.string_count().min(1000) {
            let _ = dex.string(i).map(|s| s.to_str().len());
        }
        for i in 0..dex.call_site_count().min(100) {
            let _ = dex.call_site(i).map(|s| s.iter().count());
        }
        for i in 0..dex.method_handle_count().min(100) {
            let _ = dex.method_handle(i);
        }
        for class in dex.class_defs().take(100) {
            let _ = dex.type_list(class.interfaces_off).map(|l| l.iter().count());
            let _ = dex.static_values(&class).map(|v| v.iter().take(1000).count());
            if let Ok(a) = dex.annotations(&class) {
                for set in [a.class(), a.field(0), a.method(0)].into_iter().flatten() {
                    for one in set.iter().take(100).flatten() {
                        one.value.elements().take(1000).count();
                    }
                }
                let _ = a.parameters(0);
            }
            let Ok(data) = dex.class_data(&class) else { continue };
            data.fields().take(1000).for_each(drop);
            for m in data.methods().into_iter().flatten().take(1000).flatten() {
                let Ok(code) = dex.code(m.code_off) else { continue };
                let _ = code.check(&dex);
                disassemble(&dex, &code);
                if let Ok(Some(d)) = dex.debug_info(code.debug_info_off) {
                    let _ = (d.positions(), d.locals(), d.parameter_names());
                }
                for pc in 0..code.insns.len().min(100) {
                    let _ = Insn::decode(code.insns, pc).map(|i| i.args().count());
                }
            }
        }
    }
    Ok(())
}

#[test]
fn damaged_files_give_errors() {
    let (file, _) = sample();
    let good = file.bytes().to_vec();
    walk(&good).unwrap();
    for len in 0..good.len() {
        let _ = walk(Aligned::new(&good[..len]).bytes());
    }
    for at in 0..good.len() {
        for value in [0, 1, 0x7f, 0x80, 0xff, good[at] ^ 1, good[at] ^ 0x10] {
            let mut bad = good.clone();
            bad[at] = value;
            let _ = walk(Aligned::new(&bad).bytes());
        }
    }
    // Several places at once, from a fixed sequence of numbers.
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    for _ in 0..20_000 {
        let mut bad = good.clone();
        for _ in 0..next() % 8 + 1 {
            let at = 8 + next() % (bad.len() - 8);
            bad[at] = next() as u8;
        }
        let _ = walk(Aligned::new(&bad).bytes());
    }
}

#[test]
fn deep_values_do_not_use_up_the_stack() {
    let mut values = vec![1];
    values.extend(std::iter::repeat_n([0x1c, 1], 100_000).flatten());
    values.push(0x1e);
    let class = Class {
        name: "LDeep;",
        parent: "Ljava/lang/Object;",
        interfaces: &[],
        static_fields: vec![],
        fields: vec![],
        methods: vec![],
        static_values: values,
        annotation: None,
    };
    let file = Aligned::new(&write(&[class], &[]).0);
    let dex = Dex::parse(file.bytes()).unwrap();
    let array = dex.static_values(&dex.class_def(0).unwrap()).unwrap();
    assert!(array.iter().next().unwrap().is_err());
}

#[test]
fn names_what_is_wrong() {
    assert_eq!(Dex::parse(b"PK\x03\x04 and so on").unwrap_err(), Error::NotDex);
    let (file, _) = sample();
    let mut old = file.bytes().to_vec();
    old[6] = b'4';
    assert_eq!(Dex::parse(Aligned::new(&old).bytes()).unwrap_err(), Error::Version(*b"034"));
    let short = &file.bytes()[..file.bytes().len() - 4];
    assert!(matches!(Dex::parse(short), Err(Error::Truncated { what: "file", .. })));
}

/// Every method of the platform, if there is an image.
#[test]
fn platform_files() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE") else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let folder = std::path::Path::new(&image).join("framework");
    let files: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "dex"))
        .collect();
    assert!(!files.is_empty());
    // One thread for each file: they do not depend on each other.
    std::thread::scope(|s| {
        for path in &files {
            s.spawn(move || {
                let bytes = std::fs::read(path).unwrap();
                let file = Aligned::new(&bytes);
                for dex in Dex::parse_all(file.bytes()).unwrap() {
                    assert_eq!(dex.compute_checksum(), dex.checksum(), "{}", path.display());
                    for class in dex.class_defs() {
                        let data = dex.class_data(&class).unwrap();
                        for m in data.methods().unwrap() {
                            let m = m.unwrap();
                            if m.code_off == 0 {
                                continue;
                            }
                            let code = dex.code(m.code_off).unwrap();
                            let name = || dex.method_name(m.index).unwrap();
                            code.check(&dex).unwrap_or_else(|e| panic!("{}: {e}", name()));
                            code.live_at(0, false).unwrap_or_else(|e| panic!("{}: {e}", name()));
                            if let Some(d) = dex.debug_info(code.debug_info_off).unwrap() {
                                d.positions().unwrap_or_else(|e| panic!("{}: {e}", name()));
                                d.locals().unwrap_or_else(|e| panic!("{}: {e}", name()));
                            }
                        }
                    }
                }
            });
        }
    });
}
