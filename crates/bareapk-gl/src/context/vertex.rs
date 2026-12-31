//! Attributes and vertex array objects.

use std::sync::Arc;

use parking_lot::Mutex;

use super::buffer::{Bound, BufferObject};
use super::names::Names;
use super::{Context, fail, positive};
use crate::api::{Args, Gl};
use crate::device::{Element, Number};
use crate::gl;
use crate::glsl::types::Scalar;
use crate::limits;

const COUNT: usize = limits::VERTEX_ATTRIBS;

#[derive(Clone)]
pub struct Attribute {
    pub enabled: bool,
    pub element: Element,
    /// The word of the program for the type.
    pub ty: u32,
    /// The stride that the program gave, which can be 0.
    pub stride: u32,
    /// An address, or a place in the buffer.
    pub pointer: u64,
    /// Bytes behind the address, as far as they are known.
    pub room: usize,
    pub binding: usize,
    pub relative_offset: u32,
}

#[derive(Clone)]
pub struct Binding {
    pub buffer: Bound<BufferObject>,
    pub offset: u64,
    pub stride: u32,
    pub divisor: u32,
}

pub struct VertexArray {
    pub attributes: Vec<Attribute>,
    pub bindings: Vec<Binding>,
    pub elements: Bound<BufferObject>,
}

impl Default for VertexArray {
    fn default() -> Self {
        let element = Element { number: Number::F32, count: 4, normalized: false, integer: false };
        let attribute = |i| Attribute {
            enabled: false,
            element,
            ty: gl::FLOAT,
            stride: 0,
            pointer: 0,
            room: usize::MAX,
            binding: i,
            relative_offset: 0,
        };
        let binding = Binding { buffer: Bound::default(), offset: 0, stride: 16, divisor: 0 };
        Self {
            attributes: (0..COUNT).map(attribute).collect(),
            bindings: vec![binding; COUNT],
            elements: Bound::default(),
        }
    }
}

/// The value of an attribute that has no array.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Constant {
    pub scalar: Scalar,
    pub bits: [u32; 4],
}

pub struct VertexState {
    pub names: Names<Mutex<()>>,
    /// The arrays by their numbers. Number 0 is always there.
    arrays: std::collections::HashMap<u32, Box<VertexArray>>,
    pub bound: u32,
    pub constants: [Constant; COUNT],
}

impl Default for VertexState {
    fn default() -> Self {
        let constant = Constant { scalar: Scalar::Float, bits: [0.0f32, 0.0, 0.0, 1.0].map(f32::to_bits) };
        Self {
            names: Names::default(),
            arrays: [(0, Box::default())].into(),
            bound: 0,
            constants: [constant; COUNT],
        }
    }
}

impl VertexState {
    pub fn current(&mut self) -> &mut VertexArray {
        self.arrays.entry(self.bound).or_default()
    }

    pub fn current_ref(&self) -> Option<&VertexArray> {
        self.arrays.get(&self.bound).map(|a| &**a)
    }

    pub fn drop_buffer(&mut self, name: u32) {
        let own = self.current();
        own.elements.drop_name(name);
        own.bindings.iter_mut().for_each(|b| b.buffer.drop_name(name));
    }
}

/// The type of the numbers of an attribute. `integer` is for `glVertexAttribIPointer`.
fn number_of(ty: u32, size: u32, integer: bool, version: u32) -> Gl<Number> {
    let number = match ty {
        gl::BYTE => Number::I8,
        gl::UNSIGNED_BYTE => Number::U8,
        gl::SHORT => Number::I16,
        gl::UNSIGNED_SHORT => Number::U16,
        gl::INT if version >= 30 => Number::I32,
        gl::UNSIGNED_INT if version >= 30 => Number::U32,
        gl::FLOAT if !integer => Number::F32,
        gl::FIXED if !integer => Number::Fixed,
        gl::HALF_FLOAT | gl::HALF_FLOAT_OES if !integer => Number::F16,
        gl::INT_2_10_10_10_REV if !integer && version >= 30 => Number::I2101010,
        gl::UNSIGNED_INT_2_10_10_10_REV if !integer && version >= 30 => Number::U2101010,
        _ => return fail(gl::INVALID_ENUM),
    };
    if matches!(number, Number::I2101010 | Number::U2101010) && size != 4 {
        return fail(gl::INVALID_OPERATION);
    }
    Ok(number)
}

fn attribute_index(index: u32) -> Gl<usize> {
    if (index as usize) < COUNT { Ok(index as usize) } else { fail(gl::INVALID_VALUE) }
}

impl Context {
    /// `glVertexAttribPointer`: the address is argument `at`.
    #[allow(clippy::too_many_arguments)] // They are those of OpenGL.
    pub(crate) fn attribute_pointer(
        &mut self,
        a: &Args<'_>,
        at: usize,
        index: u32,
        size: i32,
        ty: u32,
        normalized: bool,
        integer: bool,
        stride: i32,
    ) -> Gl<()> {
        let i = attribute_index(index)?;
        let stride = positive(stride)?;
        if !(1..=4).contains(&size) || (self.version >= 31 && stride as usize > limits::VERTEX_ATTRIB_STRIDE)
        {
            return fail(gl::INVALID_VALUE);
        }
        let number = number_of(ty, size as u32, integer, self.version)?;
        let buffer = self.buffers.array.clone();
        let pointer = a.address(at);
        if self.vertices.bound != 0 && buffer.object.is_none() && pointer != 0 {
            return fail(gl::INVALID_OPERATION);
        }
        let element = Element { number, count: size as u8, normalized, integer };
        self.set_pointer(i, element, ty, stride, buffer, pointer, a.room(at));
        Ok(())
    }

    #[allow(clippy::too_many_arguments)] // All of them are parts of one attribute.
    pub(crate) fn set_pointer(
        &mut self,
        i: usize,
        element: Element,
        ty: u32,
        stride: u32,
        buffer: Bound<BufferObject>,
        pointer: u64,
        room: usize,
    ) {
        let own = self.vertices.current();
        let packed = element.number.bytes(element.count.into());
        let old = &mut own.attributes[i];
        (old.element, old.ty, old.stride, old.pointer, old.room) = (element, ty, stride, pointer, room);
        (old.binding, old.relative_offset) = (i, 0);
        let binding = &mut own.bindings[i];
        binding.offset = if buffer.object.is_some() { pointer } else { 0 };
        (binding.buffer, binding.stride) = (buffer, if stride == 0 { packed } else { stride });
    }

    pub(crate) fn enable_attribute(&mut self, index: u32, on: bool) -> Gl<()> {
        let i = attribute_index(index)?;
        self.vertices.current().attributes[i].enabled = on;
        Ok(())
    }

    pub(crate) fn attribute_value(&mut self, index: u32, scalar: Scalar, given: &[u32]) -> Gl<()> {
        let i = attribute_index(index)?;
        let one = if scalar == Scalar::Float { 1.0f32.to_bits() } else { 1 };
        let mut bits = [0, 0, 0, one];
        bits[..given.len()].copy_from_slice(given);
        self.vertices.constants[i] = Constant { scalar, bits };
        Ok(())
    }

    /// `glVertexAttribDivisor` also moves the attribute back to the binding of its own number.
    pub(crate) fn attribute_divisor(&mut self, index: u32, divisor: u32) -> Gl<()> {
        let i = attribute_index(index)?;
        let own = self.vertices.current();
        own.attributes[i].binding = i;
        own.bindings[i].divisor = divisor;
        Ok(())
    }

    fn separate(&self) -> Gl<()> {
        if self.vertices.bound == 0 { fail(gl::INVALID_OPERATION) } else { Ok(()) }
    }

    pub(crate) fn attribute_format(
        &mut self,
        index: u32,
        size: i32,
        ty: u32,
        normalized: bool,
        integer: bool,
        offset: u32,
    ) -> Gl<()> {
        let i = attribute_index(index)?;
        if !(1..=4).contains(&size) || offset > 2047 {
            return fail(gl::INVALID_VALUE);
        }
        let number = number_of(ty, size as u32, integer, self.version)?;
        self.separate()?;
        let own = &mut self.vertices.current().attributes[i];
        own.element = Element { number, count: size as u8, normalized, integer };
        (own.ty, own.relative_offset) = (ty, offset);
        Ok(())
    }

    pub(crate) fn attribute_binding(&mut self, index: u32, binding: u32) -> Gl<()> {
        let (i, binding) = (attribute_index(index)?, attribute_index(binding)?);
        self.separate()?;
        self.vertices.current().attributes[i].binding = binding;
        Ok(())
    }

    pub(crate) fn binding_divisor(&mut self, binding: u32, divisor: u32) -> Gl<()> {
        let i = attribute_index(binding)?;
        self.separate()?;
        self.vertices.current().bindings[i].divisor = divisor;
        Ok(())
    }

    pub(crate) fn bind_vertex_buffer(&mut self, binding: u32, name: u32, offset: i64, stride: i32) -> Gl<()> {
        let i = attribute_index(binding)?;
        if offset < 0 || stride < 0 || stride as usize > limits::VERTEX_ATTRIB_STRIDE {
            return fail(gl::INVALID_VALUE);
        }
        self.separate()?;
        if name != 0 && !self.shared.buffers.lock().is_taken(name) {
            return fail(gl::INVALID_OPERATION);
        }
        let buffer = self.find_buffer(name);
        let own = &mut self.vertices.current().bindings[i];
        (own.buffer, own.offset, own.stride) = (buffer, offset as u64, stride as u32);
        Ok(())
    }

    pub(crate) fn bind_vertex_array(&mut self, name: u32) -> Gl<()> {
        if name != 0 && !self.vertices.names.is_taken(name) {
            return fail(gl::INVALID_OPERATION);
        }
        if name != 0 {
            self.vertices.names.get_or_make(name, Mutex::default);
        }
        self.vertices.bound = name;
        self.vertices.current();
        Ok(())
    }

    pub(crate) fn delete_vertex_arrays(&mut self, names: &[u32]) {
        for name in names.iter().filter(|n| **n != 0) {
            self.vertices.names.remove(*name);
            self.vertices.arrays.remove(name);
            if self.vertices.bound == *name {
                self.vertices.bound = 0;
            }
        }
    }

    /// A setting of an attribute as whole numbers. None for the current value, which is not one.
    pub(crate) fn attribute_parameter(&mut self, index: u32, what: u32) -> Gl<Option<i64>> {
        let i = attribute_index(index)?;
        let version = self.version;
        let own = self.vertices.current();
        let a = &own.attributes[i];
        let b = &own.bindings[a.binding];
        Ok(Some(match what {
            gl::VERTEX_ATTRIB_ARRAY_BUFFER_BINDING => b.buffer.name.into(),
            gl::VERTEX_ATTRIB_ARRAY_ENABLED => a.enabled.into(),
            gl::VERTEX_ATTRIB_ARRAY_SIZE => a.element.count.into(),
            gl::VERTEX_ATTRIB_ARRAY_STRIDE => a.stride.into(),
            gl::VERTEX_ATTRIB_ARRAY_TYPE => a.ty.into(),
            gl::VERTEX_ATTRIB_ARRAY_NORMALIZED => a.element.normalized.into(),
            gl::VERTEX_ATTRIB_ARRAY_INTEGER if version >= 30 => a.element.integer.into(),
            gl::VERTEX_ATTRIB_ARRAY_DIVISOR if version >= 30 => b.divisor.into(),
            gl::VERTEX_ATTRIB_BINDING if version >= 31 => a.binding as i64,
            gl::VERTEX_ATTRIB_RELATIVE_OFFSET if version >= 31 => a.relative_offset.into(),
            gl::CURRENT_VERTEX_ATTRIB => return Ok(None),
            _ => return fail(gl::INVALID_ENUM),
        }))
    }

    pub(crate) fn attribute_address(&mut self, index: u32, what: u32) -> Gl<u64> {
        let i = attribute_index(index)?;
        if what != gl::VERTEX_ATTRIB_ARRAY_POINTER {
            return fail(gl::INVALID_ENUM);
        }
        Ok(self.vertices.current().attributes[i].pointer)
    }

    pub(crate) fn elements(&mut self) -> Option<Arc<BufferObject>> {
        self.vertices.current().elements.object.clone()
    }
}
