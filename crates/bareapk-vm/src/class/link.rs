//! Makes a class out of its definition: field places, the table of virtual methods and the lists for interfaces.

use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU16, AtomicU32, Ordering::*};

use bareapk_dex::{ClassDef, MethodDef, access};

use super::at::{At, Later, Many};
use super::dexfile::DexFile;
use super::loader::Loader;
use super::resolve::proto_hash;
use super::{
    Class, DISPLAY, Draft, Field, Implements, Kind, Method, Status, VTABLE, dotted, flag, mflag, mirror,
};
use crate::hash;
use crate::mem::space::LEAVE;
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

fn blank(loader: &'static Loader, descriptor: &'static [u8]) -> Draft {
    Draft {
        access: 0,
        flags: 0,
        object_size: 0,
        fields_end: 8,
        letter: b'L',
        initialized: false,
        superclass: None,
        component: None,
        descriptor,
        loader,
        dex: None,
        def_index: u32::MAX,
        direct_count: 0,
        static_count: 0,
        fields: &[],
        interfaces: Vec::new(),
        implements: &[],
        ref_fields: &[],
        static_refs: (0, 0),
        mirror_size: 0,
        attached: None,
    }
}

/// Gives a class its place, with room for a table of `slots` methods that is still empty.
fn place(env: &Env, draft: Draft, methods: &'static [Method], slots: usize) -> NonNull<Class> {
    let vm = env.vm();
    let p = vm.space().alloc_head(VTABLE + slots * 4).cast::<Class>();
    let id = vm.space().offset_of(p);
    let mut display = [0; DISPLAY];
    let mut depth = 0;
    if let Some(s) = draft.superclass {
        depth = s.depth + 1;
        display = s.display;
    }
    if (depth as usize) < DISPLAY && draft.flags & (flag::PRIMITIVE | flag::ARRAY) == 0 {
        display[depth as usize] = id;
    }
    // Names from a DEX file lie outside of the range, so the class has a copy.
    let descriptor = vm.keep_slice(draft.descriptor);
    let interfaces: Vec<At<Class>> = draft.interfaces.iter().map(|i| At::of(Some(*i))).collect();
    let attached = draft.attached.map(|a| {
        let kept = std::ptr::from_ref(vm.keep(a)).cast_mut();
        &vm.keep_all(vec![AtomicPtr::new(kept)])[0]
    });
    let class = Class {
        id,
        mirror: AtomicU32::new(0),
        access: draft.access,
        flags: draft.flags,
        object_size: draft.object_size,
        quick_size: AtomicU32::new(0),
        fields_end: draft.fields_end,
        vtable_len: 0,
        depth,
        status: AtomicU8::new(if draft.initialized { Status::Initialized } else { Status::Linked } as u8),
        letter: draft.letter,
        loader: AtomicU16::new(draft.loader.id() as u16),
        display,
        superclass: At::of(draft.superclass),
        component: At::of(draft.component),
        array: Later::none(),
        file: draft.dex.map_or(0, DexFile::number),
        descriptor: Many::of(descriptor),
        def_index: draft.def_index,
        direct_count: draft.direct_count,
        static_count: draft.static_count,
        mirror_size: draft.mirror_size,
        methods: Many::of(methods),
        fields: Many::of(draft.fields),
        interfaces: Many::of(vm.keep_all(interfaces)),
        implements: Many::of(draft.implements),
        ref_fields: Many::of(draft.ref_fields),
        static_refs: draft.static_refs,
        init_thread: AtomicU32::new(0),
        by_hash: Later::none(),
        attached: At::of(attached),
    };
    // SAFETY: the memory is new, large enough and aligned to 8 bytes. A place in the range is never null.
    let place = unsafe {
        p.write(class);
        NonNull::new_unchecked(p)
    };
    // SAFETY: it was written above, and it lives as long as the runtime.
    let class: &'static Class = unsafe { place.as_ref() };
    methods.iter().for_each(|m| _ = m.class.set(class));
    draft.fields.iter().for_each(|f| _ = f.class.set(class));
    place
}

/// Fills in the table of a class, makes its `Class` object and lets others see it.
fn publish(env: &Env, mut class: NonNull<Class>, table: &[u32]) -> Result<&'static Class, Thrown> {
    // SAFETY: `place` made it, and nobody else has a reference to it yet.
    unsafe { class.as_mut() }.vtable_len = table.len() as u32;
    // SAFETY: from here on it only changes by atomics, and it lives as long as the runtime.
    let class: &'static Class = unsafe { class.as_ref() };
    // SAFETY: `place` made room for the table behind the class, and nobody reads it yet.
    unsafe {
        let to = std::ptr::from_ref(class).cast::<u8>().add(VTABLE).cast::<u32>().cast_mut();
        std::ptr::copy_nonoverlapping(table.as_ptr(), to, table.len());
    }
    mirror::create(env, class)?;
    env.vm().add_class(class);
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
    class.def_index = def_index;
    class.superclass = superclass;
    class.interfaces = interfaces;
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
        insns: AtomicU32::new(0),
        tables: AtomicU32::new(0),
        class: Later::none(),
        native: AtomicU32::new(0),
        letters: Many::of(shorty),
        index,
        hash,
        code_off: 0,
        is_overridden: AtomicBool::new(false),
        zeros: [0; 3],
        compiled: AtomicU32::new(LEAVE),
        unit: AtomicU32::new(0),
    }
}

/// Gives the fields their places.
pub(crate) fn set_fields(vm: &Vm, class: &mut Draft, rows: &[FieldRow], statics: usize) {
    let letters: Vec<u8> = rows.iter().map(|f| f.2).collect();
    let of_class = layout(vm.static_base(), &letters[..statics]);
    let of_object = layout(class.superclass.map_or(0, |s| s.fields_end), &letters[statics..]);
    let offsets = of_class.offsets.iter().chain(&of_object.offsets);
    let fields: Vec<Field> = rows
        .iter()
        .zip(offsets)
        .map(|((index, access, letter), offset)| Field::new(*offset, *access, *index, *letter))
        .collect();
    class.fields = vm.keep_all(fields);
    class.static_count = statics as u32;
    class.static_refs = of_class.refs;
    class.mirror_size = of_class.end;
    class.fields_end = of_object.end;
    let mut refs = class.superclass.map_or(Vec::new(), |s| s.ref_fields().to_vec());
    // The class word is no reference, so `java.lang.Object` has none.
    if of_object.refs.1 > 0 && class.superclass.is_some() {
        match refs.last_mut() {
            Some(last) if last.0 + last.1 * 4 == of_object.refs.0 => last.1 += of_object.refs.1,
            _ => refs.push(of_object.refs),
        }
    }
    class.ref_fields = vm.keep_slice(&refs);
}

/// True if the class that is being made may name another one.
fn may_touch(class: &Draft, other: &Class) -> bool {
    let package = |d: &'static [u8]| &d[..d.iter().rposition(|c| *c == b'/').unwrap_or(0)];
    let together =
        std::ptr::eq(class.loader, other.loader()) && package(class.descriptor) == package(other.desc());
    other.access & access::PUBLIC != 0 || together
}

fn check_parents(env: &Env, class: &Draft) -> Result<(), Thrown> {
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
        if !may_touch(class, s) {
            let text = format!("Superclass {} of {name} is inaccessible", s.name());
            return Err(env.throw("java/lang/IllegalAccessError", &text));
        }
    }
    for i in &class.interfaces {
        if !i.is_interface() {
            return change(format!("Class {name} implements non-interface class {}", i.name()));
        }
        if !may_touch(class, i) {
            let text = format!("Interface {} implemented by class {name} is inaccessible", i.name());
            return Err(env.throw("java/lang/IllegalAccessError", &text));
        }
    }
    Ok(())
}

/// The kind of reference that a class of the platform is.
fn reference_kind(class: &Class) -> u32 {
    if !class.loader().is_boot() {
        return 0;
    }
    match class.desc() {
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
    class.parent().is_some()
        && class.virtual_methods().iter().any(|m| {
            m.letters() == b"V"
                && m.name_bytes() == b"finalize"
                && m.code().is_none_or(|c| c.insns.first() != Some(&0x000e))
        })
}

/// Everything after the members are known: native code, slots and interfaces.
pub(crate) fn finish(env: &Env, mut draft: Draft, methods: Vec<Method>) -> Result<&'static Class, Thrown> {
    let vm = env.vm();
    let natives = if draft.loader.is_boot() { vm.registry().find(draft.descriptor) } else { None };
    // Strings and classes have their size in the object.
    if !(draft.loader.is_boot() && matches!(draft.descriptor, b"Ljava/lang/String;" | b"Ljava/lang/Class;")) {
        draft.object_size = draft.fields_end.next_multiple_of(8);
    }
    let methods: &'static [Method] = vm.space().keep_counted(methods);
    for m in methods {
        // SAFETY: nobody else has seen the methods yet, and `id` is only written here.
        unsafe { (&raw const m.id).cast_mut().write(vm.space().offset_of(m)) };
    }
    let is_interface = draft.access & access::INTERFACE != 0;
    let all = all_interfaces(&draft);
    let slots = if is_interface { 0 } else { most_slots(&draft, &all, methods) };
    let mut at = place(env, draft, methods, slots);
    // SAFETY: nobody else has a reference to the new class, and this one ends before `publish`.
    let class = unsafe { at.as_mut() };
    for m in methods {
        let entry = natives.into_iter().flatten().rev().find(|e| e.is_for(m));
        if let Some(e) = entry {
            let Some(at) = vm.space().add_native(e.code()) else {
                return Err(env.throw("java/lang/OutOfMemoryError", "too many native methods"));
            };
            m.native.store(at, Relaxed);
            if m.access & access::NATIVE == 0 {
                // SAFETY: as above, for the flags.
                unsafe { (&raw const m.access).cast_mut().write(m.access | mflag::REPLACED) };
            }
        }
    }
    let inherited = class.parent().map_or(0, |s| s.flags);
    class.flags |= inherited & (flag::REFERENCE | flag::FINALIZABLE) | reference_kind(class);
    if class.flags & flag::REFERENCE == 0 && overrides_finalize(class) {
        class.flags |= flag::FINALIZABLE;
    }
    let (rows, table) = if is_interface {
        for (i, m) in class.virtual_methods().iter().enumerate() {
            m.vindex.store(i as u32, Relaxed);
        }
        (all.iter().map(|i| Implements::new(i, &[])).collect(), Vec::new())
    } else {
        link_methods(env, class, &all)?
    };
    debug_assert!(table.len() <= slots || is_interface, "{class:?}");
    class.implements = Many::of(vm.keep_all(rows));
    publish(env, at, &table)
}

/// The length that the table of a class can have at most: what it inherits, its own methods, and one for each method of an
/// interface that its superclass does not have.
fn most_slots(draft: &Draft, all: &[&'static Class], methods: &[Method]) -> usize {
    let (inherited, known) = draft.superclass.map_or((0, 0), |s| (s.vtable_len as usize, s.rows().len()));
    let new: usize = all[known..].iter().map(|i| i.virtual_methods().len()).sum();
    inherited + methods.len() - draft.direct_count as usize + new
}

/// The interfaces of the superclass in their order, then new ones, each after those that it extends.
fn all_interfaces(class: &Draft) -> Vec<&'static Class> {
    let mut all: Vec<&'static Class> =
        class.superclass.map_or(Vec::new(), |s| s.rows().iter().map(Implements::interface).collect());
    let mut add = |c: &'static Class| {
        if !all.contains(&c) {
            all.push(c);
        }
    };
    for i in &class.interfaces {
        i.rows().iter().for_each(|x| add(x.interface()));
        add(i);
    }
    all
}

/// The rows for the interfaces in `all`, and the table of virtual methods.
fn link_methods(
    env: &Env,
    class: &Class,
    all: &[&'static Class],
) -> Result<(Vec<Implements>, Vec<u32>), Thrown> {
    let vm = env.vm();
    let mut table: Vec<&'static Method> = match class.parent() {
        Some(s) => (0..s.vtable_len).map(|i| s.vtable_method(i)).collect(),
        None => Vec::new(),
    };
    let inherited = table.len();
    // The hashes of the methods behind the inherited ones. A service has hundreds, and each is looked for once.
    let mut hashes: Vec<u32> = Vec::new();
    for m in class.virtual_methods() {
        let mut slot = None;
        if let Some(s) = class.parent() {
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
                old.note_overridden();
                table[i as usize] = m;
                slot = Some(i);
            }
        }
        let slot = slot.unwrap_or_else(|| {
            table.push(m);
            hashes.push(m.hash);
            table.len() as u32 - 1
        });
        m.vindex.store(slot, Relaxed);
    }
    let old_rows = class.parent().map_or(&[][..], |s| s.rows());
    let is_new = all.len() > old_rows.len();
    let mut rows: Vec<(&'static Class, &'static [u32])> = Vec::with_capacity(all.len());
    for (k, interface) in all.iter().enumerate() {
        let wanted = interface.virtual_methods();
        let old = old_rows.get(k).map(|r| r.methods());
        let mut row = Vec::with_capacity(wanted.len());
        for (j, want) in wanted.iter().enumerate() {
            let slot = match old {
                Some(old) => {
                    Some(class.parent().map_or(0, |s| s.at_offset::<Method>(old[j]).vindex.load(Relaxed)))
                }
                None => find_slot(class.parent(), &table, &hashes, want),
            };
            let now = slot.map(|s| table[s as usize]);
            let own = now.filter(|m| m.access & mflag::COPIED == 0);
            let keep = own.or(now.filter(|_| old.is_some() && !is_new));
            let method = match keep {
                Some(m) => m,
                None => {
                    let (best, conflict) = best_default(all, want);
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
                                hashes.push(copy.hash);
                                table.push(copy)
                            } else {
                                table[slot as usize].note_overridden();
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
        rows.push((*interface, methods));
    }
    // A slot can change after a row was made, when a later interface has a better default method.
    if is_new {
        for (interface, row) in &mut rows {
            let fresh: Vec<u32> = row
                .iter()
                .map(|id| table[interface.at_offset::<Method>(*id).vindex.load(Relaxed) as usize].id)
                .collect();
            if fresh != *row {
                *row = vm.keep_slice(&fresh);
            }
        }
    }
    let rows = rows.into_iter().map(|(i, methods)| Implements::new(i, methods)).collect();
    Ok((rows, table.iter().map(|m| m.id).collect()))
}

fn method_text(class: &Class, m: &Method) -> String {
    format!("{} of {}", m.name(), dotted(class.desc()))
}

/// The slot of the method that implements `want`, if the class has one. `hashes` has those of the last methods in the table,
/// which are not inherited.
fn find_slot(
    superclass: Option<&'static Class>,
    table: &[&'static Method],
    hashes: &[u32],
    want: &Method,
) -> Option<u32> {
    let fits = |m: &Method| m.access & access::PUBLIC != 0 && m.same_signature(want);
    // Newer slots win over inherited ones with the same name that this class cannot override.
    let own = &table[table.len() - hashes.len()..];
    let mut newest = hashes.iter().enumerate().rev().filter(|(_, hash)| **hash == want.hash);
    if let Some((i, _)) = newest.find(|(i, _)| fits(own[*i])) {
        return Some((table.len() - hashes.len() + i) as u32);
    }
    superclass?.slots_with(want.hash).find(|i| fits(table[*i as usize]))
}

/// The method of the most specific interface, and whether several of them have code.
fn best_default(all: &[&'static Class], want: &'static Method) -> (&'static Method, bool) {
    let mut found: Vec<&'static Method> = Vec::new();
    for i in all {
        let own = i.virtual_methods().iter().find(|m| m.same_signature(want));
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
    let mut copy = new_method(m.letters(), m.access, m.index, m.hash);
    copy.access |= mflag::COPIED | m.access & mflag::REPLACED | if conflict { mflag::CONFLICT } else { 0 };
    copy.vindex = AtomicU32::new(slot);
    copy.native = AtomicU32::new(m.native.load(Relaxed));
    copy.code_off = m.code_off;
    let copy = &vm.keep_all(vec![copy])[0];
    copy.class.set(m.class_static());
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
    let mut class = blank(component.loader(), vm.keep_slice(descriptor));
    let visible = access::PUBLIC | access::PRIVATE | access::PROTECTED;
    class.access = component.access & visible | access::FINAL | access::ABSTRACT;
    class.flags = flag::ARRAY;
    class.letter = if component.is_primitive() { component.letter } else { b'L' };
    class.component = Some(component);
    class.superclass = Some(known.object);
    class.interfaces = known.interfaces.to_vec();
    class.implements = known.implements;
    class.mirror_size = vm.static_base();
    class.initialized = true;
    let vtable = known.object.vtable().to_vec();
    publish(env, place(env, class, &[], vtable.len()), &vtable)
}

pub(crate) fn primitive(env: &Env, loader: &'static Loader, letter: u8) -> Result<&'static Class, Thrown> {
    let vm = env.vm();
    let mut class = blank(loader, vm.keep_slice(&[letter]));
    class.access = access::PUBLIC | access::FINAL | access::ABSTRACT;
    class.flags = flag::PRIMITIVE;
    class.letter = letter;
    class.mirror_size = vm.static_base();
    class.initialized = true;
    publish(env, place(env, class, &[], 0), &[])
}

/// What all array types share.
#[derive(Clone, Copy)]
pub(crate) struct ArrayParents {
    pub object: &'static Class,
    /// Not in the memory for class data, where an address would get into the start image.
    pub interfaces: [&'static Class; 2],
    pub implements: &'static [Implements],
}

/// A class that is not in a DEX file. The caller fills in the members.
pub(crate) fn made_class(
    env: &Env,
    loader: &'static Loader,
    descriptor: &[u8],
    superclass: &'static Class,
    interfaces: &[&'static Class],
) -> Result<Draft, Thrown> {
    let vm = env.vm();
    let mut class = blank(loader, vm.keep_slice(descriptor));
    class.access = access::PUBLIC | access::FINAL | access::SYNTHETIC;
    class.flags = flag::SYNTHETIC;
    class.superclass = Some(superclass);
    class.interfaces = interfaces.to_vec();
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
