//! Blocks, attributes and colors.

use std::collections::HashMap;
use std::sync::Arc;

use super::uniforms::{Walk, same_type, template};
use super::{Linked, Place, Stages, Wishes};
use crate::glsl::builtin::Variable as Known;
use crate::glsl::layout::Rules;
use crate::glsl::tree::{ExprKind, FunctionId, Packing, Shader, Storage, Variable, VariableId};
use crate::glsl::types::Type;
use crate::glsl::{Code, Stage};
use crate::limits;

/// Bytes in front of the texels of an image that is a buffer: its width, its height, and the number of its layers.
pub const IMAGE_HEAD: u32 = 16;

/// A block of uniforms or a storage buffer. Each element of an array of blocks is one of its own.
#[derive(Clone, Debug)]
pub struct Block {
    /// With the index, if it is an array.
    pub name: String,
    /// From the text of the shader, or 0.
    pub binding: u32,
    pub size: u32,
    /// Bytes of one element of an array at the end without a size, or 0.
    pub tail: u32,
    pub stages: Stages,
    /// Places in the list of uniforms, or in that of buffer variables.
    pub members: Vec<u32>,
    pub readonly: bool,
    /// The image whose texels these are. The app does not know this block. Such blocks are the last ones.
    pub image: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Counter {
    pub binding: u32,
    pub offset: u32,
    pub stages: Stages,
}

#[derive(Clone, Debug)]
pub struct Attribute {
    pub name: String,
    pub ty: Type,
    /// None for `gl_VertexID` and `gl_InstanceID`.
    pub location: Option<u32>,
}

/// A color of the fragment shader.
#[derive(Clone, Debug)]
pub struct Output {
    pub name: String,
    pub ty: Type,
    pub location: u32,
}

pub(super) fn link_blocks(linked: &mut Linked) -> Result<(), String> {
    // The first variable for each block, the number that it got, and its kind.
    let mut known: Vec<(Variable, u32)> = Vec::new();
    // Members that a shader names without their block, each with its block.
    let mut open: HashMap<Arc<str>, Arc<str>> = HashMap::new();
    for shader in linked.shaders.clone() {
        let mut counts = [0, 0];
        for (id, v) in shader.variables.iter().enumerate() {
            // Only a packed block can be left out when nobody reads it.
            let stays = v.used || v.layout.packing != Packing::Packed;
            let Some(name) = v.block.as_ref().filter(|_| stays) else { continue };
            if !matches!(v.storage, Storage::Uniform | Storage::Buffer) || v.known.is_some() {
                continue;
            }
            if let (true, Type::Struct(s)) = (v.name.is_empty(), &v.ty) {
                for m in &s.members {
                    if open.insert(m.name.clone(), name.clone()).is_some_and(|other| other != *name) {
                        return Err(format!("'{}' is a member of two blocks without a name", m.name));
                    }
                }
            }
            counts[usize::from(v.storage == Storage::Buffer)] += v.ty.innermost().1 as usize;
            let mut stages = Stages::default();
            if v.used {
                stages.add(shader.stage);
            }
            let old = known.iter().find(|(o, _)| o.block.as_ref() == Some(name) && o.storage == v.storage);
            let first = if let Some((old, first)) = old {
                let packing = |v: &Variable| Rules::from(v.layout.packing);
                if old.name.is_empty() != v.name.is_empty()
                    || !same_type(&old.ty, &v.ty)
                    || packing(old) != packing(v)
                    || old.layout.packing != v.layout.packing
                    || old.layout.binding != v.layout.binding
                {
                    return Err(format!("the block '{name}' differs between two shaders"));
                }
                let (_, count) = v.ty.innermost();
                let own = &mut list(linked, v.storage)[*first as usize..][..count as usize];
                own.iter_mut().for_each(|b| b.stages.join(stages));
                // All elements have the same members.
                let members = own.first().map(|b| b.members.clone()).unwrap_or_default();
                let variables = variables(linked, v.storage);
                members.iter().for_each(|m| variables[*m as usize].stages.join(stages));
                *first
            } else {
                let first = add_block(linked, v, name, stages)?;
                known.push((v.clone(), first));
                first
            };
            linked.places.insert((shader.stage, id as u32), Place::Block(first));
        }
        let limits = [("uniform", limits::UNIFORM_BLOCKS), ("storage", limits::STORAGE_BLOCKS)];
        for ((kind, most), count) in limits.into_iter().zip(counts) {
            if count > most {
                let stage = format!("{:?}", shader.stage).to_lowercase();
                return Err(format!("the {stage} shader has {count} {kind} blocks, and {most} are possible"));
            }
        }
    }
    let all = [
        ("uniform", linked.blocks.len(), limits::COMBINED_UNIFORM_BLOCKS),
        ("storage", linked.storage.len(), limits::COMBINED_STORAGE_BLOCKS),
    ];
    if let Some((kind, count, most)) = all.into_iter().find(|(_, count, most)| count > most) {
        return Err(format!("the program has {count} {kind} blocks, and {most} are possible"));
    }
    for i in 0..linked.images.len() {
        let slot = &mut linked.images[i];
        if slot.block.is_none() {
            continue;
        }
        slot.block = Some(linked.storage.len() as u32);
        linked.storage.push(Block {
            name: "image".into(),
            binding: 0,
            size: IMAGE_HEAD + 4,
            tail: 4,
            stages: slot.stages,
            members: Vec::new(),
            readonly: false,
            image: Some(i as u32),
        });
    }
    for stage in linked.shaders.iter().map(|s| s.stage) {
        let kept = if stage == Stage::Vertex { limits::LEAST_VERTEX_BUFFERS } else { 0 };
        let (count, most) = (linked.buffers(stage), limits::STAGE_BUFFERS - kept);
        if count > most {
            let stage = format!("{stage:?}").to_lowercase();
            return Err(format!("the {stage} shader needs {count} buffers, and {most} are possible"));
        }
    }
    Ok(())
}

fn list(linked: &mut Linked, storage: Storage) -> &mut Vec<Block> {
    if storage == Storage::Buffer { &mut linked.storage } else { &mut linked.blocks }
}

fn variables(linked: &mut Linked, storage: Storage) -> &mut Vec<super::Uniform> {
    if storage == Storage::Buffer { &mut linked.buffer_variables } else { &mut linked.uniforms }
}

fn add_block(linked: &mut Linked, v: &Variable, name: &str, stages: Stages) -> Result<u32, String> {
    let (Type::Struct(s), count) = v.ty.innermost() else { return Err(format!("'{name}' is no block")) };
    let rules = Rules::from(v.layout.packing);
    let (offsets, extent) = rules.offsets(s, false);
    let most =
        if v.storage == Storage::Buffer { limits::STORAGE_BLOCK_SIZE } else { limits::UNIFORM_BLOCK_SIZE };
    if extent.size as usize > most {
        return Err(format!("the block '{name}' is too large"));
    }
    let tail = match s.members.last() {
        Some(m) => match &m.ty {
            Type::Array(of, None) => rules.array_stride(of, m.row_major),
            _ => 0,
        },
        None => 0,
    };
    // An array without a size counts as one element.
    let whole = extent.size.max(if tail > 0 { offsets.last().map_or(0, |at| at + tail) } else { 0 });
    let first = list(linked, v.storage).len() as u32;
    // All elements have the same members, which the program sees once.
    let start = variables(linked, v.storage).len();
    let prefix = if v.name.is_empty() { String::new() } else { format!("{name}.") };
    for (m, at) in s.members.iter().zip(offsets) {
        let from = variables(linked, v.storage).len();
        let out = variables(linked, v.storage);
        let mut walk = Walk { rules, out, template: template(stages, Some(first)), slot: 0 };
        // Of an array of structures or arrays in a storage buffer, only the first element has names.
        let (ty, outer) = match &m.ty {
            Type::Array(of, len)
                if v.storage == Storage::Buffer && matches!(**of, Type::Struct(_) | Type::Array(..)) =>
            {
                let stride = rules.array_stride(of, m.row_major);
                (Type::Array(of.clone(), Some(1)), (len.unwrap_or(0), stride))
            }
            ty => (ty.clone(), (1, 0)),
        };
        walk.add(format!("{prefix}{}", m.name), &ty, at, m.row_major);
        variables(linked, v.storage)[from..].iter_mut().for_each(|u| u.outer = outer);
    }
    let members: Vec<u32> = (start as u32..variables(linked, v.storage).len() as u32).collect();
    let is_array = v.ty.is_array();
    for i in 0..count {
        let block = Block {
            name: if is_array { format!("{name}[{i}]") } else { name.to_owned() },
            binding: v.layout.binding.map_or(0, |b| b + i),
            size: whole.next_multiple_of(if v.storage == Storage::Buffer { 4 } else { 16 }),
            tail,
            stages,
            members: members.clone(),
            readonly: v.layout.readonly,
            image: None,
        };
        let bindings = if v.storage == Storage::Buffer {
            limits::STORAGE_BUFFER_BINDINGS
        } else {
            limits::MOST_UNIFORM_BUFFER_BINDINGS
        };
        if block.binding as usize >= bindings {
            return Err(format!("the binding of the block '{name}' is too large"));
        }
        list(linked, v.storage).push(block);
    }
    Ok(first)
}

/// All variables that `main` and its functions use, in the order of their first use.
fn first_uses(shader: &Shader) -> Vec<VariableId> {
    fn walk(code: &Code, function: FunctionId, seen: &mut Vec<FunctionId>, out: &mut Vec<VariableId>) {
        // A second call uses nothing new.
        if seen.contains(&function) {
            return;
        }
        seen.push(function);
        let mut found = Vec::new();
        for s in code.functions[function as usize].body.iter().flatten() {
            s.visit(&mut |e| match &e.kind {
                ExprKind::Variable(id) => found.push(Ok(*id)),
                ExprKind::Call(id, _) => found.push(Err(*id)),
                _ => {}
            });
        }
        for one in found {
            match one {
                Ok(id) if out.contains(&id) => {}
                Ok(id) => out.push(id),
                Err(function) => walk(code, function, seen, out),
            }
        }
    }
    let mut out = Vec::new();
    if let Ok(code) = shader.code.get(shader.stage) {
        walk(&code, shader.main, &mut Vec::new(), &mut out);
    }
    out
}

pub(super) fn link_attributes(linked: &mut Linked, wishes: &Wishes) -> Result<(), String> {
    let Some(shader) = linked.shader(Stage::Vertex).cloned() else { return Ok(()) };
    let mut taken = 0u32;
    let mut late = Vec::new();
    // Version 1.00 lets two attributes share a location, if no run reads both.
    let shares = shader.version < 300;
    let size = |v: &Variable| v.ty.shape().map_or(1, |s| u32::from(s.columns));
    for (id, v) in shader.variables.iter().enumerate() {
        if v.storage != Storage::In || !v.used {
            continue;
        }
        let (name, ty) = (v.name.to_string(), v.ty.clone());
        if matches!(v.known, Some(Known::VertexId | Known::InstanceId)) {
            linked.attributes.push(Attribute { name, ty, location: None });
            continue;
        }
        let Some(at) = v.layout.location.or_else(|| wishes.attributes.get(&name).copied()) else {
            late.push((id as u32, name, ty, size(v)));
            continue;
        };
        if at as usize + size(v) as usize > limits::VERTEX_ATTRIBS {
            return Err(format!("the location of the attribute '{name}' is too large"));
        }
        let bits = ((1u32 << size(v)) - 1) << at;
        if taken & bits != 0 && !shares {
            return Err(format!("the location of the attribute '{name}' is taken"));
        }
        taken |= bits;
        linked.attributes.push(Attribute { name, ty, location: Some(at) });
        linked.places.insert((Stage::Vertex, id as u32), Place::Location(at));
    }
    // Large ones first, because they need locations side by side. The rest is free, but some apps never ask for the locations.
    // They work on phones where the attribute that `main` uses first has the first one.
    let uses = if late.len() > 1 { first_uses(&shader) } else { Vec::new() };
    late.sort_by_key(|l| (std::cmp::Reverse(l.3), uses.iter().position(|u| *u == l.0)));
    for (id, name, ty, size) in late {
        let bits = (1u32 << size) - 1;
        let at = (0..limits::VERTEX_ATTRIBS as u32 + 1 - size).find(|at| taken & bits << at == 0);
        let Some(at) = at else { return Err("the vertex shader has too many attributes".into()) };
        taken |= bits << at;
        linked.attributes.push(Attribute { name, ty, location: Some(at) });
        linked.places.insert((Stage::Vertex, id), Place::Location(at));
    }
    Ok(())
}

pub(super) fn link_outputs(linked: &mut Linked) -> Result<(), String> {
    let Some(shader) = linked.shader(Stage::Fragment).cloned() else { return Ok(()) };
    for (id, v) in shader.variables.iter().enumerate() {
        if v.storage != Storage::Out || !v.used {
            continue;
        }
        if v.known.is_some_and(|k| !matches!(k, Known::FragColor | Known::FragData)) {
            continue;
        }
        let location = v.layout.location.unwrap_or(0);
        linked.outputs.push(Output { name: v.name.to_string(), ty: v.ty.clone(), location });
        linked.places.insert((Stage::Fragment, id as u32), Place::Location(location));
    }
    Ok(())
}
