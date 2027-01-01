//! What goes from one stage to the next.

use std::collections::HashMap;
use std::sync::Arc;

use super::uniforms::same_type;
use super::{Linked, Place, Wishes};
use crate::glsl::Stage;
use crate::glsl::builtin::Variable as Known;
use crate::glsl::tree::{Interpolation, Layout, Sampling, Shader, Storage, Variable};
use crate::glsl::types::{Scalar, Type};
use crate::limits;

/// The place of up to four numbers: a location, and the first component in it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Slot {
    pub location: u8,
    pub component: u8,
    pub count: u8,
    pub scalar: Scalar,
    pub interpolation: Interpolation,
    pub sampling: Sampling,
}

/// Where the numbers of an output that goes to a buffer come from.
#[derive(Clone, PartialEq, Debug)]
pub enum Source {
    Position,
    PointSize,
    Slots(Vec<Slot>),
}

/// An output that goes to a buffer.
#[derive(Clone, PartialEq, Debug)]
pub struct Captured {
    pub name: String,
    /// The type of one element.
    pub ty: Type,
    pub count: u32,
    pub source: Source,
}

impl Captured {
    pub fn components(&self) -> usize {
        self.ty.components() * self.count as usize
    }
}

/// A column that needs a slot.
struct Column {
    rows: u8,
    scalar: Scalar,
}

fn columns(ty: &Type, out: &mut Vec<Column>) {
    match ty {
        Type::Value(s) => (0..s.columns).for_each(|_| out.push(Column { rows: s.rows, scalar: s.scalar })),
        Type::Array(of, len) => (0..len.unwrap_or(0)).for_each(|_| columns(of, out)),
        Type::Struct(s) => s.members.iter().for_each(|m| columns(&m.ty, out)),
        _ => {}
    }
}

/// Locations that are partly full.
#[derive(Default)]
struct Shelf {
    /// What all numbers of the location have in common, and how many there are.
    locations: Vec<((Scalar, Interpolation, Sampling), u8)>,
}

impl Shelf {
    fn put(&mut self, column: &Column, interpolation: Interpolation, sampling: Sampling) -> Slot {
        let whole = column.scalar != Scalar::Float;
        // Whole numbers cannot be blended.
        let interpolation = if whole { Interpolation::Flat } else { interpolation };
        let kind = (column.scalar, interpolation, sampling);
        let fits = |l: &((Scalar, Interpolation, Sampling), u8)| l.0 == kind && l.1 + column.rows <= 4;
        let at = self.locations.iter().position(fits).unwrap_or_else(|| {
            self.locations.push((kind, 0));
            self.locations.len() - 1
        });
        let component = self.locations[at].1;
        self.locations[at].1 += column.rows;
        Slot {
            location: at as u8,
            component,
            count: column.rows,
            scalar: column.scalar,
            interpolation,
            sampling,
        }
    }
}

/// How two stages find the same variable.
pub fn key(v: &Variable) -> String {
    match (v.layout.location, &v.block) {
        (Some(at), _) => format!("{at}"),
        (None, Some(block)) => format!("block {block}"),
        (None, None) => v.name.to_string(),
    }
}

/// The type for one corner. Some stages have an array with one element for each.
pub fn for_one_corner(v: &Variable, stage: Stage) -> Type {
    let many = matches!(
        (stage, v.storage),
        (Stage::Geometry | Stage::TessControl | Stage::TessEvaluation, Storage::In)
            | (Stage::TessControl, Storage::Out)
    );
    match &v.ty {
        Type::Array(of, _) if many && !v.layout.patch => (**of).clone(),
        ty => ty.clone(),
    }
}

pub fn own(shader: &Shader, storage: Storage) -> impl Iterator<Item = (u32, &Variable)> {
    let all = shader.variables.iter().enumerate().map(|(i, v)| (i as u32, v));
    all.filter(move |(_, v)| v.storage == storage && v.known.is_none())
}

pub(super) fn link(linked: &mut Linked, wishes: &Wishes) -> Result<(), String> {
    let stages = linked.shaders.clone();
    let last = linked.last_vertex_stage();
    for pair in stages.windows(2) {
        let captures = if Some(pair[0].stage) == last { &wishes.captured[..] } else { &[] };
        if wishes.borders.contains(&pair[1].stage) {
            match_exactly(&pair[0], &pair[1])?;
        }
        let slots = link_pair(linked, &pair[0], &pair[1], captures)?;
        if pair[1].stage == Stage::Fragment {
            linked.varyings = slots;
        }
    }
    let Some(shader) = stages.iter().find(|s| Some(s.stage) == last) else { return Ok(()) };
    for name in &wishes.captured {
        let captured = capture(linked, shader, name)?;
        if linked.captured.iter().any(|c| c.name == captured.name) {
            return Err(format!("the output '{name}' is captured twice"));
        }
        linked.captured.push(captured);
    }
    Ok(())
}

/// The way from the last stage to one that is not known yet. Only what goes to buffers gets a place.
pub(super) fn link_part(linked: &mut Linked, wishes: &Wishes) -> Result<(), String> {
    let stages = linked.shaders.clone();
    let Some(last) = linked.last_vertex_stage() else { return Ok(()) };
    for pair in stages.windows(2) {
        link_pair(linked, &pair[0], &pair[1], &[])?;
    }
    let Some(shader) = stages.iter().find(|s| s.stage == last) else { return Ok(()) };
    let mut shelf = Shelf::default();
    for name in &wishes.captured {
        let root = name.split(['.', '[']).next().unwrap_or(name);
        if let Some((id, v)) = own(shader, Storage::Out).find(|(_, v)| *v.name == *root) {
            let mut list = Vec::new();
            columns(&v.ty, &mut list);
            let slots =
                list.iter().map(|c| shelf.put(c, v.layout.interpolation, v.layout.sampling)).collect();
            linked.places.insert((shader.stage, id), Place::Slots(slots));
        }
        let captured = capture(linked, shader, name)?;
        linked.captured.push(captured);
    }
    Ok(())
}

/// Checks two stages that were linked alone, so no linker has seen both.
fn match_exactly(from: &Shader, to: &Shader) -> Result<(), String> {
    let outputs: HashMap<String, &Variable> = own(from, Storage::Out).map(|(_, v)| (key(v), v)).collect();
    let mut found = 0;
    for (_, input) in own(to, Storage::In) {
        let Some(output) = outputs.get(&key(input)) else {
            return Err(format!("the program before does not write the input '{}'", input.name));
        };
        found += 1;
        let (a, b) = (&input.layout, &output.layout);
        let flat = |l: &Layout| l.interpolation == Interpolation::Flat;
        let (own_type, other) = (input.ty.innermost().0, output.ty.innermost().0);
        if a.precision != b.precision || !own_type.same_precision(other) {
            return Err(format!("'{}' has another precision in the program before", input.name));
        }
        if to.stage == Stage::Fragment && flat(a) != flat(b) {
            return Err(format!("'{}' is flat in one program only", input.name));
        }
    }
    if found < outputs.len() {
        return Err("a program writes an output that the next one does not read".into());
    }
    Ok(())
}

fn link_pair(
    linked: &mut Linked,
    from: &Arc<Shader>,
    to: &Arc<Shader>,
    captures: &[String],
) -> Result<Vec<Slot>, String> {
    let outputs: HashMap<String, (u32, &Variable)> =
        own(from, Storage::Out).map(|(id, v)| (key(v), (id, v))).collect();
    let mut shelf = Shelf::default();
    let mut all = Vec::new();
    let mut wanted: Vec<(String, Variable, Option<u32>)> = Vec::new();
    for (id, input) in own(to, Storage::In) {
        let output = outputs.get(&key(input));
        let ty = for_one_corner(input, to.stage);
        let Some((_, output)) = output else {
            if input.used {
                return Err(format!("the stage before does not write the input '{}'", input.name));
            }
            continue;
        };
        if !same_type(&ty, &for_one_corner(output, from.stage)) {
            return Err(format!("the types of '{}' differ between two shaders", input.name));
        }
        let differs = output.layout.interpolation != input.layout.interpolation;
        if differs && to.version == 300 {
            return Err(format!("'{}' is flat in one shader only", input.name));
        }
        if input.used {
            wanted.push((key(input), Variable { ty, ..input.clone() }, Some(id)));
        }
    }
    // What goes to a buffer needs a slot, too.
    for name in captures {
        let root = name.split(['.', '[']).next().unwrap_or(name);
        let output = own(from, Storage::Out)
            .find(|(_, v)| v.name.as_ref() == root || v.block.as_ref().is_some_and(|b| b.as_ref() == root));
        if let Some((_, v)) = output
            && !wanted.iter().any(|w| w.0 == key(v))
        {
            wanted.push((key(v), v.clone(), None));
        }
    }
    // Large ones first, so that small ones fill the gaps.
    let largest = |v: &Variable| {
        let mut list = Vec::new();
        columns(&v.ty, &mut list);
        list.iter().map(|c| c.rows).max().unwrap_or(0)
    };
    wanted.sort_by_key(|(_, v, _)| std::cmp::Reverse(largest(v)));
    for (key, v, input) in wanted {
        let mut list = Vec::new();
        columns(&v.ty, &mut list);
        let slots: Vec<Slot> =
            list.iter().map(|c| shelf.put(c, v.layout.interpolation, v.layout.sampling)).collect();
        all.extend(slots.iter().copied());
        if let Some((id, _)) = outputs.get(&key) {
            linked.places.insert((from.stage, *id), Place::Slots(slots.clone()));
        }
        if let Some(id) = input {
            linked.places.insert((to.stage, id), Place::Slots(slots));
        }
    }
    let most = if to.stage == Stage::Fragment { limits::MOST_VARYING_VECTORS } else { 32 };
    if shelf.locations.len() > most {
        return Err("too many numbers go from one shader to the next".into());
    }
    Ok(all)
}

/// Finds an output by its name for the program, such as `colors[2]`.
fn capture(linked: &Linked, shader: &Shader, name: &str) -> Result<Captured, String> {
    let known = shader.variables.iter().find(|v| *v.name == *name).and_then(|v| v.known);
    let source = match (known, name) {
        (Some(Known::Position), _) | (None, "gl_Position") => Some((Source::Position, 4)),
        (Some(Known::PointSize), _) | (None, "gl_PointSize") => Some((Source::PointSize, 1)),
        _ => None,
    };
    if let Some((source, rows)) = source {
        return Ok(Captured { name: name.into(), ty: Type::vector(Scalar::Float, rows), count: 1, source });
    }
    let missing = || format!("the shader has no output '{name}'");
    let (root, mut rest) = name.find(['.', '[']).map_or((name, ""), |at| name.split_at(at));
    let (id, v) = own(shader, Storage::Out)
        .find(|(_, v)| *v.name == *root || v.block.as_ref().is_some_and(|b| **b == *root))
        .ok_or_else(missing)?;
    let Some(Place::Slots(slots)) = linked.place(shader.stage, id) else { return Err(missing()) };
    let (mut ty, mut slots) = (v.ty.clone(), &slots[..]);
    let count_of = |ty: &Type| {
        let mut list = Vec::new();
        columns(ty, &mut list);
        list.len()
    };
    while !rest.is_empty() {
        let (next, skip, tail) = if let Some(text) = rest.strip_prefix('[') {
            let (index, tail) = text.split_once(']').ok_or_else(missing)?;
            let index: u32 = index.parse().map_err(|_| missing())?;
            let Type::Array(of, Some(len)) = &ty else { return Err(missing()) };
            if index >= *len {
                return Err(missing());
            }
            ((**of).clone(), index as usize * count_of(of), tail)
        } else {
            let text = &rest[1..];
            let (member, tail) = text.find(['.', '[']).map_or((text, ""), |at| text.split_at(at));
            let Type::Struct(s) = &ty else { return Err(missing()) };
            let i = s.members.iter().position(|m| *m.name == *member).ok_or_else(missing)?;
            (s.members[i].ty.clone(), s.members[..i].iter().map(|m| count_of(&m.ty)).sum(), tail)
        };
        slots = &slots[skip..];
        (ty, rest) = (next, tail);
    }
    let slots = slots[..count_of(&ty)].to_vec();
    let (element, count) = match &ty {
        Type::Array(of, Some(len)) => ((**of).clone(), *len),
        ty => (ty.clone(), 1),
    };
    if element.shape().is_none() {
        return Err(format!("the output '{name}' has parts, which must be named one by one"));
    }
    Ok(Captured { name: name.into(), ty: element, count, source: Source::Slots(slots) })
}
