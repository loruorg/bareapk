//! Uniforms: their names for the program, locations, and places in memory.

use std::collections::HashMap;
use std::sync::Arc;

use super::resources::Counter;
use super::{ImageSlot, Linked, Place, SamplerSlot, Stages};
use crate::glsl::Stage;
use crate::glsl::layout::Rules;
use crate::glsl::rewrite::color_of;
use crate::glsl::tree::{Shader, Storage, Variable};
use crate::glsl::types::Type;
use crate::limits;

/// One uniform as the program sees it: a number, vector, matrix or sampler, or an array of them.
#[derive(Clone, Debug)]
pub struct Uniform {
    /// Arrays have `[0]` at the end.
    pub name: String,
    /// The type of one element.
    pub ty: Type,
    pub is_array: bool,
    pub count: u32,
    /// The block or the storage buffer that has it.
    pub block: Option<u32>,
    pub offset: u32,
    pub array_stride: u32,
    pub matrix_stride: u32,
    pub row_major: bool,
    pub location: Option<u32>,
    /// The number of the first sampler, image or counter.
    pub slot: u32,
    pub stages: Stages,
    /// Number of elements of the outermost array of structures or arrays in a storage buffer, and the bytes between two of
    /// them.
    pub outer: (u32, u32),
}

impl Uniform {
    /// The name without `[0]`.
    pub fn plain_name(&self) -> &str {
        self.name.strip_suffix("[0]").unwrap_or(&self.name)
    }
}

/// Whether two shaders mean the same type.
pub fn same_type(a: &Type, b: &Type) -> bool {
    match (a, b) {
        (Type::Struct(a), Type::Struct(b)) => {
            a.name == b.name
                && a.members.len() == b.members.len()
                && a.members
                    .iter()
                    .zip(&b.members)
                    .all(|(a, b)| a.name == b.name && a.row_major == b.row_major && same_type(&a.ty, &b.ty))
        }
        (Type::Array(a, m), Type::Array(b, n)) => m == n && same_type(a, b),
        _ => a == b,
    }
}

/// A walk through a type down to what the program can set.
pub(super) struct Walk<'a> {
    pub rules: Rules,
    pub out: &'a mut Vec<Uniform>,
    pub template: Uniform,
    /// The number for the next sampler, image or counter.
    pub slot: u32,
}

impl Walk<'_> {
    pub fn add(&mut self, name: String, ty: &Type, offset: u32, row_major: bool) {
        match ty {
            Type::Struct(s) => {
                let (offsets, _) = self.rules.offsets(s, row_major);
                for (m, at) in s.members.iter().zip(offsets) {
                    let name =
                        if name.is_empty() { m.name.to_string() } else { format!("{name}.{}", m.name) };
                    self.add(name, &m.ty, offset + at, row_major || m.row_major);
                }
            }
            Type::Array(of, len) if matches!(**of, Type::Struct(_) | Type::Array(..)) => {
                let stride = self.rules.array_stride(of, row_major);
                // Of an array without a size, the program sees the first element.
                for i in 0..len.unwrap_or(1) {
                    self.add(format!("{name}[{i}]"), of, offset + i * stride, row_major);
                }
            }
            Type::Array(of, len) => {
                let stride = self.rules.array_stride(of, row_major);
                self.leaf(format!("{name}[0]"), of, offset, row_major, Some((len.unwrap_or(0), stride)));
            }
            _ => self.leaf(name, ty, offset, row_major, None),
        }
    }

    fn leaf(&mut self, name: String, ty: &Type, offset: u32, row_major: bool, array: Option<(u32, u32)>) {
        let (count, array_stride) = array.unwrap_or((1, 0));
        let matrix = ty.shape().filter(|s| s.is_matrix());
        let slot = self.slot;
        if ty.is_opaque() {
            self.slot += count;
        }
        self.out.push(Uniform {
            name,
            ty: ty.clone(),
            is_array: array.is_some(),
            count,
            offset,
            array_stride,
            matrix_stride: matrix.map_or(0, |s| self.rules.matrix_stride(s, row_major)),
            row_major: row_major && matrix.is_some(),
            slot,
            ..self.template.clone()
        });
    }
}

pub(super) fn template(stages: Stages, block: Option<u32>) -> Uniform {
    Uniform {
        name: String::new(),
        ty: Type::Void,
        is_array: false,
        count: 1,
        block,
        offset: 0,
        array_stride: 0,
        matrix_stride: 0,
        row_major: false,
        location: None,
        slot: 0,
        stages,
        outer: (1, 0),
    }
}

/// A uniform of one or more stages, before it is taken apart.
struct Whole {
    variable: Variable,
    stages: Stages,
    users: Vec<(Stage, u32)>,
}

pub(super) fn link(linked: &mut Linked) -> Result<(), String> {
    let mut wholes: Vec<Whole> = Vec::new();
    check_locations(&linked.shaders)?;
    for shader in &linked.shaders {
        collect(shader, &mut wholes)?;
    }
    // A shader that only names a uniform can still say its location.
    for whole in wholes.iter_mut().filter(|w| w.variable.layout.location.is_none()) {
        let mut all = linked.shaders.iter().flat_map(|s| &s.variables);
        let same = |v: &&Variable| v.storage == Storage::Uniform && v.block.is_none();
        let found = all.find(|v| same(v) && v.name == whole.variable.name && v.layout.location.is_some());
        whole.variable.layout.location = found.and_then(|v| v.layout.location);
    }
    let mut taken = vec![];
    // Locations that the text gives come first.
    wholes.sort_by_key(|w| (color_of(&w.variable.name).is_some(), w.variable.layout.location.is_none()));
    let mut late = Vec::new();
    for whole in wholes {
        let v = &whole.variable;
        let extent = Rules::Std140.extent(&v.ty, false);
        let offset = linked.uniform_size.next_multiple_of(16);
        linked.uniform_size = offset + extent.size;
        let first = add_slots(linked, v, whole.stages)?;
        let start = linked.uniforms.len();
        let mut walk = Walk {
            rules: Rules::Std140,
            out: &mut linked.uniforms,
            template: template(whole.stages, None),
            slot: first,
        };
        walk.add(v.name.to_string(), &v.ty, offset, false);
        linked.hidden += usize::from(color_of(&v.name).is_some());
        for (stage, id) in whole.users {
            linked.places.insert((stage, id), Place::Uniform { offset, first });
        }
        let mut next = v.layout.location;
        for i in start..linked.uniforms.len() {
            let u = &mut linked.uniforms[i];
            if u.ty == Type::AtomicCounter {
                continue;
            }
            match &mut next {
                Some(at) => {
                    u.location = Some(*at);
                    let count = u.count;
                    place(&mut taken, i as u32, *at, count)
                        .ok_or_else(|| format!("the location of the uniform '{}' is taken", u.name))?;
                    *at += count;
                }
                None => late.push(i),
            }
        }
    }
    for i in late {
        let u = &mut linked.uniforms[i];
        let free = |at: usize| (at..at + u.count as usize).all(|i| taken.get(i).is_none_or(Option::is_none));
        let at = (0..).find(|at| free(*at)).unwrap_or(0) as u32;
        u.location = Some(at);
        let _ = place(&mut taken, i as u32, at, u.count);
    }
    linked.locations = taken;
    if linked.uniform_size as usize > 2 * 16 * limits::VERTEX_UNIFORM_VECTORS {
        return Err("the program has too many uniforms".into());
    }
    let used = |stage| linked.samplers.iter().filter(|s| s.stages.has(stage)).count();
    if Stage::ALL.into_iter().any(|s| used(s) > limits::TEXTURE_UNITS) {
        return Err("a shader uses too many samplers".into());
    }
    Ok(())
}

/// Two uniforms cannot share a location that the text gives, also when no shader uses them.
fn check_locations(shaders: &[Arc<Shader>]) -> Result<(), String> {
    let mut owners: HashMap<u32, &str> = HashMap::new();
    let all = shaders.iter().flat_map(|s| &s.variables);
    for v in all.filter(|v| v.storage == Storage::Uniform && v.block.is_none()) {
        let Some(first) = v.layout.location else { continue };
        for at in first..first.saturating_add(v.ty.locations()).min(1 << 16) {
            let owner = *owners.entry(at).or_insert(&v.name);
            if owner != &*v.name {
                return Err(format!("the uniforms '{owner}' and '{}' have the same location", v.name));
            }
        }
    }
    Ok(())
}

/// Writes a uniform into the list of locations. None when one of them is taken.
fn place(taken: &mut Vec<Option<(u32, u32)>>, uniform: u32, at: u32, count: u32) -> Option<()> {
    let end = (at + count) as usize;
    if end > 1 << 16 {
        return None;
    }
    if taken.len() < end {
        taken.resize(end, None);
    }
    for i in 0..count {
        let own = &mut taken[(at + i) as usize];
        if own.is_some() {
            return None;
        }
        *own = Some((uniform, i));
    }
    Some(())
}

fn collect(shader: &Shader, wholes: &mut Vec<Whole>) -> Result<(), String> {
    for (id, v) in shader.variables.iter().enumerate() {
        if v.storage != Storage::Uniform || v.block.is_some() || v.known.is_some() || !v.used {
            continue;
        }
        let user = (shader.stage, id as u32);
        if let Some(known) = wholes.iter_mut().find(|w| w.variable.name == v.name) {
            let (a, b) = (&known.variable.layout, &v.layout);
            let differs = |a: Option<u32>, b: Option<u32>| a.is_some() && b.is_some() && a != b;
            // Phones disagree about shaders of version 1.00, so apps with those get what works.
            let same_precision = a.precision == b.precision && known.variable.ty.same_precision(&v.ty);
            if !same_type(&known.variable.ty, &v.ty)
                || differs(a.location, b.location)
                || differs(a.binding, b.binding)
                || a.format != b.format
                || !(shader.version < 300 || same_precision)
            {
                return Err(format!("the uniform '{}' differs between two shaders", v.name));
            }
            known.variable.layout.location = a.location.or(b.location);
            known.variable.layout.binding = known.variable.layout.binding.or(b.binding);
            known.variable.layout.counted |= v.layout.counted;
            known.stages.add(shader.stage);
            known.users.push(user);
            continue;
        }
        let mut stages = Stages::default();
        stages.add(shader.stage);
        wholes.push(Whole { variable: v.clone(), stages, users: vec![user] });
    }
    Ok(())
}

/// Gives numbers to the samplers, images and counters of a uniform. A uniform has only one kind of them, unless it is a
/// structure, which cannot have images or counters.
fn add_slots(linked: &mut Linked, v: &Variable, stages: Stages) -> Result<u32, String> {
    let (inner, count) = v.ty.innermost();
    match inner {
        Type::Image(ty) => {
            let first = linked.images.len() as u32;
            let l = &v.layout;
            let slot = ImageSlot {
                ty: *ty,
                format: l.format.unwrap_or(0),
                readonly: l.readonly,
                writeonly: l.writeonly,
                // The number comes later.
                block: l.counted.then_some(0),
                stages,
            };
            linked.images.extend(std::iter::repeat_n(slot, count as usize));
            if linked.images.len() > limits::IMAGE_UNIFORMS {
                return Err("the program uses too many images".into());
            }
            Ok(first)
        }
        Type::AtomicCounter => {
            let first = linked.counters.len() as u32;
            let binding = v.layout.binding.unwrap_or(0);
            if binding as usize >= limits::ATOMIC_BUFFER_BINDINGS {
                return Err(format!("the binding of the counter '{}' is too large", v.name));
            }
            // Counters without an offset follow the one before.
            let next = linked
                .counters
                .iter()
                .filter(|c| c.binding == binding)
                .map(|c| c.offset + 4)
                .max()
                .unwrap_or(0);
            let offset = v.layout.offset.unwrap_or(next);
            for i in 0..count {
                let own = Counter { binding, offset: offset + 4 * i, stages };
                if own.offset % 4 != 0
                    || linked.counters.iter().any(|c| (c.binding, c.offset) == (binding, own.offset))
                {
                    return Err(format!("the offset of the counter '{}' is taken", v.name));
                }
                linked.counters.push(own);
            }
            Ok(first)
        }
        _ => {
            let first = linked.samplers.len() as u32;
            add_samplers(&v.ty, stages, color_of(&v.name), &mut linked.samplers);
            Ok(first)
        }
    }
}

fn add_samplers(ty: &Type, stages: Stages, last: Option<u8>, out: &mut Vec<SamplerSlot>) {
    match ty {
        Type::Sampler(ty) => out.push(SamplerSlot { ty: *ty, stages, last }),
        Type::Array(of, len) => (0..len.unwrap_or(0)).for_each(|_| add_samplers(of, stages, last, out)),
        Type::Struct(s) => s.members.iter().for_each(|m| add_samplers(&m.ty, stages, last, out)),
        _ => {}
    }
}
