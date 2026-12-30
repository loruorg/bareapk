//! Makes a class out of its definition: field places, the table of virtual methods and the lists for interfaces.

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering::*};

use bareapk_dex::{ClassDef, MethodDef, access};

use super::dexfile::DexFile;
use super::loader::Loader;
use super::resolve::proto_hash;
use super::{Class, DISPLAY, Field, Implements, Kind, Method, Status, VTABLE, dotted, flag, mflag, mirror};
use crate::hash;
use crate::object::shift_of;
use crate::vm::Vm;
use crate::{Env, Thrown};

/// Where fields go: references first, then by size. Small fields fill gaps in front of larger ones.
pub(crate) struct Layout {
    pub offsets: Vec<u32>,
    pub end: u32,
    /// Offset of the first reference and their number.
    pub refs: (u32, u32),
}

pub(crate) fn layout(start: u32, letters: &[u8]) -> Layout {
    let mut order: Vec<usize> = (0..letters.len()).collect();
    order.sort_by_key(|i| (letters[*i] != b'L', std::cmp::Reverse(shift_of(letters[*i]))));
    let mut offsets = vec![0; letters.len()];
    let mut gaps: Vec<(u32, u32)> = Vec::new();
    let mut end = start;
    let mut refs = (0, 0);
    for i in order {
        let size = 1 << shift_of(letters[i]);
        let is_ref = letters[i] == b'L';
        let fit = |g: &(u32, u32)| g.0.next_multiple_of(size) + size <= g.0 + g.1;
        if !is_ref && let Some(g) = gaps.iter().position(fit) {
            let (at, len) = gaps.swap_remove(g);
            let place = at.next_multiple_of(size);
            offsets[i] = place;
            if place > at {
                gaps.push((at, place - at));
            }
            if place + size < at + len {
                gaps.push((place + size, at + len - place - size));
            }
            continue;
        }
        let place = end.next_multiple_of(size);
        if place > end {
            gaps.push((end, place - end));
        }
        offsets[i] = place;
        end = place + size;
        if is_ref {
            if refs.1 == 0 {
                refs.0 = place;
            }
            refs.1 += 1;
        }
    }
    Layout { offsets, end, refs }
}

fn letter_of(descriptor: &[u8]) -> u8 {
    match descriptor.first() {
        Some(b'[') | None => b'L',
        Some(c) => *c,
    }
}

/// Index, access flags and letter of a field.
pub(crate) type FieldRow = (u32, u32, u8);

/// The fields of a definition, and how many of them are static. Those come first.
fn field_letters(file: &DexFile, def: &ClassDef) -> bareapk_dex::Result<(Vec<FieldRow>, usize)> {
    let data = file.dex.class_data(def)?;
    let mut fields = Vec::with_capacity((data.static_fields + data.instance_fields) as usize);
    for f in data.fields() {
        let f = f?;
        let ty = file.dex.field(f.index)?.ty;
        fields.push((f.index, f.access, letter_of(file.dex.type_name(ty)?.as_bytes())));
    }
    Ok((fields, data.static_fields as usize))
}

/// The end of the instance fields of `java.lang.Class`, which must be known before the first class is linked.
pub(crate) fn mirror_base(file: &DexFile, def: u32) -> bareapk_dex::Result<u32> {
    let (fields, statics) = field_letters(file, &file.dex.class_def(def)?)?;
    let letters: Vec<u8> = fields[statics..].iter().map(|f| f.2).collect();
    Ok(layout(8, &letters).end)
}

pub(crate) fn words_of(shorty: &[u8]) -> u32 {
    shorty.iter().map(|c| 1 + u32::from(matches!(c, b'J' | b'D'))).sum()
}

fn blank(loader: &'static Loader, descriptor: &'static [u8]) -> Class {
    Class {
        id: 0,
        mirror: AtomicU32::new(0),
        access: 0,
        flags: 0,
        object_size: 0,
        quick_size: AtomicU32::new(0),
        fields_end: 8,
        vtable_len: 0,
        depth: 0,
        status: AtomicU8::new(Status::Linked as u8),
        letter: b'L',
        display: [0; DISPLAY],
        superclass: None,
        component: None,
        array: AtomicPtr::default(),
        descriptor,
        loader,
        dex: None,
        def: ClassDef::default(),
        def_index: u32::MAX,
        direct_count: 0,
        static_count: 0,
        methods: &[],
        fields: &[],
        interfaces: &[],
        implements: &[],
        ref_fields: &[],
        static_refs: (0, 0),
        mirror_size: 0,
        init_thread: AtomicU32::new(0),
        by_hash: AtomicPtr::default(),
        attached: std::sync::OnceLock::new(),
    }
}

/// Puts a finished class at its final place and makes its `Class` object.
fn publish(env: &Env, mut class: Class, vtable: &[u32]) -> Result<&'static Class, Thrown> {
    let vm = env.vm();
    let place = vm.space().alloc_meta(VTABLE + size_of_val(vtable));
    class.id = vm.space().offset_of(place);
    class.vtable_len = vtable.len() as u32;
    if let Some(s) = class.superclass {
        class.depth = s.depth + 1;
        class.display = s.display;
    }
    if (class.depth as usize) < DISPLAY && class.flags & (flag::PRIMITIVE | flag::ARRAY) == 0 {
        class.display[class.depth as usize] = class.id;
    }
    // SAFETY: the memory is new, large enough and aligned to 8 bytes.
    let class: &'static Class = unsafe {
        let p = place.cast::<Class>();
        p.write(class);
        std::ptr::copy_nonoverlapping(vtable.as_ptr(), place.add(VTABLE).cast(), vtable.len());
        &*p
    };
    let me = std::ptr::from_ref(class).cast_mut();
    class.methods.iter().for_each(|m| m.class.store(me, Relaxed));
    class.fields.iter().for_each(|f| f.class.store(me, Relaxed));
    mirror::create(env, class)?;
    vm.add_class(class);
    Ok(class)
}

pub(crate) fn define(
    env: &Env,
    loader: &'static Loader,
    file: &'static DexFile,
    def_index: u32,
) -> Result<&'static Class, Thrown> {
    let bad = |e: bareapk_dex::Error| env.throw("java/lang/ClassFormatError", &e.to_string());
    let dex = &file.dex;
    let def = dex.class_def(def_index).map_err(bad)?;
    let descriptor = dex.type_name(def.class).map_err(bad)?.as_bytes();
    let load = |ty: u32| -> Result<&'static Class, Thrown> {
        let name = dex.type_name(ty).map_err(bad)?.as_bytes();
        env.load(loader, name)?.ok_or_else(|| env.no_class(name, None))
    };
    let superclass = def.superclass.map(load).transpose()?;
    let interfaces: Vec<&'static Class> =
        dex.type_list(def.interfaces_off).map_err(bad)?.iter().map(load).collect::<Result<_, _>>()?;

    let mut class = blank(loader, descriptor);
    class.access = def.access;
    class.dex = Some(file);
    class.def = def;
    class.def_index = def_index;
    class.superclass = superclass;
    class.interfaces = env.vm().keep_slice(&interfaces);
    check_parents(env, &class)?;

    let (fields, statics) = field_letters(file, &def).map_err(bad)?;
    set_fields(env.vm(), &mut class, &fields, statics);

    let data = dex.class_data(&def).map_err(bad)?;
    let methods: Vec<MethodDef> = data.methods().map_err(bad)?.collect::<Result<_, _>>().map_err(bad)?;
    let mut made = Vec::with_capacity(methods.len());
    for m in &methods {
        let id = dex.method(m.index).map_err(bad)?;
        let name = dex.string(id.name).map_err(bad)?.as_bytes();
        let shorty = dex.proto(id.proto).and_then(|p| dex.string(p.shorty)).map_err(bad)?.as_bytes();
        if shorty.is_empty() {
            return Err(env.throw("java/lang/ClassFormatError", "a method has no types"));
        }
        let mut method =
            new_method(shorty, m.access, m.index, hash::method(name, proto_hash(file, id.proto)));
        method.code_off = m.code_off;
        made.push(method);
    }
    class.direct_count = data.direct_methods;
    finish(env, class, made)
}

pub(crate) fn new_method(shorty: &'static [u8], access: u32, index: u32, hash: u32) -> Method {
    let this = u32::from(access & access::STATIC == 0);
    Method {
        id: 0,
        kind: AtomicU8::new(Kind::Slow as u8),
        ins: (words_of(&shorty[1..]) + this) as u8,
        registers: AtomicU16::new(0),
        vindex: AtomicU32::new(u32::MAX),
        access: access & 0xff_ffff,
        insns: AtomicPtr::default(),
        tables: AtomicPtr::default(),
        class: AtomicPtr::default(),
        native: AtomicPtr::default(),
        shorty,
        index,
        hash,
        code_off: 0,
        heat: AtomicU32::new(0),
        is_overridden: AtomicBool::new(false),
        compiled: AtomicU64::new(0),
        code: AtomicPtr::default(),
    }
}

/// Gives the fields their places.
pub(crate) fn set_fields(vm: &Vm, class: &mut Class, rows: &[FieldRow], statics: usize) {
    let letters: Vec<u8> = rows.iter().map(|f| f.2).collect();
    let of_class = layout(vm.static_base(), &letters[..statics]);
    let of_object = layout(class.superclass.map_or(0, |s| s.fields_end), &letters[statics..]);
    let offsets = of_class.offsets.iter().chain(&of_object.offsets);
    let fields: Vec<Field> = rows
        .iter()
        .zip(offsets)
        .map(|((index, access, letter), offset)| Field {
            class: AtomicPtr::default(),
            offset: *offset,
            access: *access,
            index: *index,
            letter: *letter,
        })
        .collect();
    class.fields = vm.keep_all(fields);
    class.static_count = statics as u32;
    class.static_refs = of_class.refs;
    class.mirror_size = of_class.end;
    class.fields_end = of_object.end;
    let mut refs = class.superclass.map_or(Vec::new(), |s| s.ref_fields.to_vec());
    // The class word is no reference, so `java.lang.Object` has none.
    if of_object.refs.1 > 0 && class.superclass.is_some() {
        match refs.last_mut() {
            Some(last) if last.0 + last.1 * 4 == of_object.refs.0 => last.1 += of_object.refs.1,
            _ => refs.push(of_object.refs),
        }
    }
    class.ref_fields = vm.keep_slice(&refs);
}

fn check_parents(env: &Env, class: &Class) -> Result<(), Thrown> {
    let name = dotted(class.descriptor);
    let change = |text: String| Err(env.throw("java/lang/IncompatibleClassChangeError", &text));
    if let Some(s) = class.superclass {
        if s.is_interface() {
            return change(format!("Superclass {} of {name} is an interface", s.name()));
        }
        if s.access & access::FINAL != 0 {
            let text = format!("Superclass {} of {name} is declared final", s.name());
            return Err(env.throw("java/lang/VerifyError", &text));
        }
        if !class.may_touch(s) {
            let text = format!("Superclass {} of {name} is inaccessible", s.name());
            return Err(env.throw("java/lang/IllegalAccessError", &text));
        }
    }
    for i in class.interfaces {
        if !i.is_interface() {
            return change(format!("Class {name} implements non-interface class {}", i.name()));
        }
        if !class.may_touch(i) {
            let text = format!("Interface {} implemented by class {name} is inaccessible", i.name());
            return Err(env.throw("java/lang/IllegalAccessError", &text));
        }
    }
    Ok(())
}

/// The kind of reference that a class of the platform is.
fn reference_kind(class: &Class) -> u32 {
    if !class.loader.is_boot() {
        return 0;
    }
    match class.descriptor {
        b"Ljava/lang/ref/SoftReference;" => flag::SOFT,
        b"Ljava/lang/ref/WeakReference;" => flag::WEAK,
        b"Ljava/lang/ref/PhantomReference;" => flag::PHANTOM,
        b"Ljava/lang/ref/FinalizerReference;" => flag::FINALIZER,
        b"Ljava/lang/String;" => flag::STRING,
        b"Ljava/lang/Class;" => flag::CLASS,
        _ => 0,
    }
}

/// True if `finalize` does more than return.
fn overrides_finalize(class: &Class) -> bool {
    class.superclass.is_some()
        && class.methods[class.direct_count as usize..].iter().any(|m| {
            m.shorty == b"V"
                && m.name_bytes() == b"finalize"
                && m.code().is_none_or(|c| c.insns.first() != Some(&0x000e))
        })
}

/// Everything after the members are known: native code, slots and interfaces.
pub(crate) fn finish(env: &Env, mut class: Class, methods: Vec<Method>) -> Result<&'static Class, Thrown> {
    let vm = env.vm();
    let mut methods = methods;
    let natives = if class.loader.is_boot() { vm.registry().find(class.descriptor) } else { None };
    // Until the class has its place, its methods point to this one.
    let me = std::ptr::from_mut(&mut class);
    for m in &mut methods {
        m.class.store(me, Relaxed);
        let entry = natives.into_iter().flatten().find(|e| {
            e.name.as_bytes() == m.name_bytes()
                && m.hash == hash::method(e.name.as_bytes(), hash::add(hash::START, e.descriptor.as_bytes()))
        });
        if let Some(e) = entry {
            m.native.store(std::ptr::from_ref(e.code).cast_mut(), Relaxed);
            if m.access & access::NATIVE == 0 {
                m.access |= mflag::REPLACED;
            }
        }
    }
    let methods: &'static [Method] = vm.keep_all(methods);
    for m in methods {
        // SAFETY: nobody else has seen the methods yet, and `id` is only written here.
        unsafe { (&raw const m.id).cast_mut().write(vm.space().offset_of(m)) };
    }
    class.methods = methods;
    let inherited = class.superclass.map_or(0, |s| s.flags);
    class.flags |= inherited & (flag::REFERENCE | flag::FINALIZABLE) | reference_kind(&class);
    if class.flags & flag::REFERENCE == 0 && overrides_finalize(&class) {
        class.flags |= flag::FINALIZABLE;
    }
    if class.flags & (flag::STRING | flag::CLASS) == 0 {
        class.object_size = class.fields_end.next_multiple_of(8);
    }
    let vtable = if class.is_interface() {
        for (i, m) in methods[class.direct_count as usize..].iter().enumerate() {
            m.vindex.store(i as u32, Relaxed);
        }
        let all = all_interfaces(&class);
        let rows: Vec<_> = all.iter().map(|i| Implements { interface: i, methods: &[] }).collect();
        class.implements = vm.keep_slice(&rows);
        Vec::new()
    } else {
        link_methods(env, &mut class)?
    };
    publish(env, class, &vtable)
}

/// The interfaces of the superclass in their order, then new ones, each after those that it extends.
fn all_interfaces(class: &Class) -> Vec<&'static Class> {
    let mut all: Vec<&'static Class> =
        class.superclass.map_or(Vec::new(), |s| s.implements.iter().map(|i| i.interface).collect());
    let mut add = |c: &'static Class| {
        if !all.contains(&c) {
            all.push(c);
        }
    };
    for i in class.interfaces {
        i.implements.iter().for_each(|x| add(x.interface));
        add(i);
    }
    all
}

fn link_methods(env: &Env, class: &mut Class) -> Result<Vec<u32>, Thrown> {
    let vm = env.vm();
    let mut table: Vec<&'static Method> = match class.superclass {
        Some(s) => (0..s.vtable_len).map(|i| s.vtable_method(i)).collect(),
        None => Vec::new(),
    };
    let inherited = table.len();
    for m in &class.methods[class.direct_count as usize..] {
        let mut slot = None;
        if let Some(s) = class.superclass {
            for i in s.slots_with(m.hash) {
                let old = s.vtable_method(i);
                let visible =
                    old.access & (access::PUBLIC | access::PROTECTED) != 0 || class.same_package(old.class());
                if !visible || !old.same_signature(m) {
                    continue;
                }
                if old.access & access::FINAL != 0 {
                    let text = format!(
                        "Method {} overrides final method in class {}",
                        method_text(class, m),
                        old.class().name()
                    );
                    return Err(env.throw("java/lang/LinkageError", &text));
                }
                old.is_overridden.store(true, Relaxed);
                table[i as usize] = m;
                slot = Some(i);
            }
        }
        let slot = slot.unwrap_or_else(|| {
            table.push(m);
            table.len() as u32 - 1
        });
        m.vindex.store(slot, Relaxed);
    }
    let all = all_interfaces(class);
    let old_rows = class.superclass.map_or(&[][..], |s| s.implements);
    let is_new = all.len() > old_rows.len();
    let mut rows: Vec<Implements> = Vec::with_capacity(all.len());
    for (k, interface) in all.iter().enumerate() {
        let wanted = &interface.methods[interface.direct_count as usize..];
        let old = old_rows.get(k).map(|r| r.methods);
        let mut row = Vec::with_capacity(wanted.len());
        for (j, want) in wanted.iter().enumerate() {
            let slot = match old {
                Some(old) => {
                    Some(class.superclass.map_or(0, |s| s.at_offset::<Method>(old[j]).vindex.load(Relaxed)))
                }
                None => find_slot(class.superclass, &table, inherited, want),
            };
            let now = slot.map(|s| table[s as usize]);
            let own = now.filter(|m| m.access & mflag::COPIED == 0);
            let keep = own.or(now.filter(|_| old.is_some() && !is_new));
            let method = match keep {
                Some(m) => m,
                None => {
                    let (best, conflict) = best_default(&all, want);
                    let same = now.filter(|m| {
                        m.index == best.index
                            && m.class() == best.class()
                            && (m.access & mflag::CONFLICT != 0) == conflict
                    });
                    match same {
                        Some(m) => m,
                        None => {
                            let slot = slot.unwrap_or(table.len() as u32);
                            let copy = copy_method(vm, best, slot, conflict);
                            if slot as usize == table.len() {
                                table.push(copy)
                            } else {
                                table[slot as usize].is_overridden.store(true, Relaxed);
                                table[slot as usize] = copy
                            }
                            copy
                        }
                    }
                }
            };
            row.push(method.id);
        }
        let methods = match old {
            Some(old) if *old == row => old,
            _ => vm.keep_slice(&row),
        };
        rows.push(Implements { interface, methods });
    }
    // A slot can change after a row was made, when a later interface has a better default method.
    if is_new {
        for (row, interface) in rows.iter_mut().zip(&all) {
            let fresh: Vec<u32> = row
                .methods
                .iter()
                .map(|id| table[interface.at_offset::<Method>(*id).vindex.load(Relaxed) as usize].id)
                .collect();
            if fresh != row.methods {
                row.methods = vm.keep_slice(&fresh);
            }
        }
    }
    class.implements = vm.keep_slice(&rows);
    Ok(table.iter().map(|m| m.id).collect())
}

fn method_text(class: &Class, m: &Method) -> String {
    format!("{} of {}", m.name(), dotted(class.descriptor))
}

/// The slot of the method that implements `want`, if the class has one.
fn find_slot(
    superclass: Option<&'static Class>,
    table: &[&'static Method],
    inherited: usize,
    want: &Method,
) -> Option<u32> {
    let fits = |m: &Method| m.access & access::PUBLIC != 0 && m.same_signature(want);
    // Newer slots win over inherited ones with the same name that this class cannot override.
    if let Some(i) = table[inherited..].iter().rposition(|m| fits(m)) {
        return Some((inherited + i) as u32);
    }
    superclass?.slots_with(want.hash).find(|i| fits(table[*i as usize]))
}

/// The method of the most specific interface, and whether several of them have code.
fn best_default(all: &[&'static Class], want: &'static Method) -> (&'static Method, bool) {
    let mut found: Vec<&'static Method> = Vec::new();
    for i in all {
        let own = i.methods[i.direct_count as usize..].iter().find(|m| m.same_signature(want));
        found.extend(own);
    }
    let is_best = |m: &&&'static Method| {
        !found.iter().any(|o| o.class() != m.class() && o.class().is_subclass_of(m.class()))
    };
    let best: Vec<&'static Method> = found.iter().filter(is_best).copied().collect();
    let with_code: Vec<&'static Method> = best.iter().filter(|m| !m.is_abstract()).copied().collect();
    match with_code[..] {
        [] => (best.first().copied().unwrap_or(want), false),
        [one] => (one, false),
        [first, ..] => (first, true),
    }
}

fn copy_method(vm: &Vm, m: &'static Method, slot: u32, conflict: bool) -> &'static Method {
    let mut copy = new_method(m.shorty, m.access, m.index, m.hash);
    copy.access |= mflag::COPIED | m.access & mflag::REPLACED | if conflict { mflag::CONFLICT } else { 0 };
    copy.vindex = AtomicU32::new(slot);
    copy.class = AtomicPtr::new(m.class.load(Relaxed));
    copy.native = AtomicPtr::new(m.native.load(Relaxed));
    copy.code_off = m.code_off;
    let copy = &vm.keep_all(vec![copy])[0];
    // SAFETY: nobody else has seen the method yet.
    unsafe { (&raw const copy.id).cast_mut().write(vm.space().offset_of(copy)) };
    copy
}

/// The type of arrays with elements of `component`.
pub(crate) fn array(
    env: &Env,
    component: &'static Class,
    descriptor: &[u8],
) -> Result<&'static Class, Thrown> {
    let vm = env.vm();
    let known = vm.array_parents(env)?;
    let mut class = blank(component.loader, vm.keep_slice(descriptor));
    let visible = access::PUBLIC | access::PRIVATE | access::PROTECTED;
    class.access = component.access & visible | access::FINAL | access::ABSTRACT;
    class.flags = flag::ARRAY;
    class.letter = if component.is_primitive() { component.letter } else { b'L' };
    class.component = Some(component);
    class.superclass = Some(known.object);
    class.interfaces = known.interfaces;
    class.implements = known.implements;
    class.mirror_size = vm.static_base();
    class.status = AtomicU8::new(Status::Initialized as u8);
    let vtable = known.object.vtable().to_vec();
    publish(env, class, &vtable)
}

pub(crate) fn primitive(env: &Env, loader: &'static Loader, letter: u8) -> Result<&'static Class, Thrown> {
    let vm = env.vm();
    let mut class = blank(loader, vm.keep_slice(&[letter]));
    class.access = access::PUBLIC | access::FINAL | access::ABSTRACT;
    class.flags = flag::PRIMITIVE;
    class.letter = letter;
    class.mirror_size = vm.static_base();
    class.status = AtomicU8::new(Status::Initialized as u8);
    publish(env, class, &[])
}

/// What all array types share.
#[derive(Clone, Copy)]
pub(crate) struct ArrayParents {
    pub object: &'static Class,
    pub interfaces: &'static [&'static Class],
    pub implements: &'static [Implements],
}

/// A class that is not in a DEX file. The caller fills in the members.
pub(crate) fn made_class(
    env: &Env,
    loader: &'static Loader,
    descriptor: &[u8],
    superclass: &'static Class,
    interfaces: &[&'static Class],
) -> Result<Class, Thrown> {
    let vm = env.vm();
    let mut class = blank(loader, vm.keep_slice(descriptor));
    class.access = access::PUBLIC | access::FINAL | access::SYNTHETIC;
    class.flags = flag::SYNTHETIC;
    class.superclass = Some(superclass);
    class.interfaces = vm.keep_slice(interfaces);
    for i in interfaces {
        if !i.is_interface() {
            return Err(
                env.throw("java/lang/IllegalArgumentException", &format!("{} is not an interface", i.name()))
            );
        }
    }
    Ok(class)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_fields_fill_gaps() {
        // An int after the header leaves four bytes in front of a long.
        let l = layout(8, b"IJZL");
        assert_eq!(l.offsets, [12, 16, 24, 8]);
        assert_eq!((l.end, l.refs), (25, (8, 1)));
        let l = layout(25, b"LBSJ");
        assert_eq!(l.refs, (28, 1));
        assert_eq!(l.offsets, [28, 25, 26, 32]);
        assert_eq!(l.end, 40);
    }

    #[test]
    fn counts_words() {
        assert_eq!(words_of(b"IJLD"), 6);
    }
}
