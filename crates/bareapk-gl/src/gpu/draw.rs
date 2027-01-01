//! Draws: finds the pipeline and the bindings, and gives them to the card.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::bind::{BoundSlot, Kinds, Sample, SlotKind, image_format};
use super::program::{CardProgram, Color, DepthStencil, Input, InputBuffer, Key};
use super::texture::{self, Aspect, CardTexture, Look, next_number, own};
use super::vertices::{Buffers, Order, Span, alone_topology, wide_format};
use super::work::{Deep, Place, Work};
use super::{Gpu, SamplerKey, formats};
use crate::device::driver::numbers;
use crate::device::{
    Attachment, Channel, Culled, Dispatch, Draw, Filter, Kind, Range, Raster, Resources, Sampled, StencilOp,
    StencilSide, Target, Topology, Vertices, Wrap,
};
use crate::glsl::Stage;
use crate::glsl::link::{SamplerSlot, Stages};
use crate::glsl::lower::{
    COUNTERS, Component, DEFAULT_BLOCK, DRIVER_BLOCK, FIRST_BLOCK, FIRST_IMAGE, Options, PASSED_PLACE,
    driver, format_of, has_middle, passed,
};
use crate::glsl::types::{Dim, Sampler, Scalar};
use crate::limits;
use crate::pixels::format::{Class, Format};
use crate::soft::Passed;

/// All bindings of a draw.
struct Bound {
    /// A shader reads the depth or the stencil of the target as a picture.
    reads_deep: bool,
    kinds: Kinds,
    options: Options,
    groups: [Option<(u64, wgpu::BindGroup)>; 3],
    offsets: [u32; 2],
}

fn dimension(s: &Sampler) -> wgpu::TextureViewDimension {
    let whole = s.scalar != Scalar::Float;
    match (s.dim, s.array) {
        (Dim::D2, false) | (Dim::Buffer, _) => wgpu::TextureViewDimension::D2,
        (Dim::D2, true) => wgpu::TextureViewDimension::D2Array,
        (Dim::D3, _) => wgpu::TextureViewDimension::D3,
        (Dim::Cube, _) if whole => wgpu::TextureViewDimension::D2Array,
        (Dim::Cube, false) => wgpu::TextureViewDimension::Cube,
        (Dim::Cube, true) => wgpu::TextureViewDimension::CubeArray,
    }
}

/// The dynamic part of a depth range: the lower end, the upper end, and whether they are swapped.
fn depth_range((near, far): (f32, f32)) -> (f32, f32, bool) {
    if near <= far { (near, far, false) } else { (far, near, true) }
}

impl Gpu {
    /// Finds pictures and samplers for all slots. The last result says whether one of them is the depth or the stencil of the
    /// target.
    fn slots(
        self: &Arc<Self>,
        work: &mut Work,
        r: &Resources<'_>,
        draw: Option<&Draw<'_>>,
    ) -> (Vec<BoundSlot>, Options, bool) {
        let target = draw.map(|d| d.target);
        let can_read = draw.is_some_and(|d| !changes_deep(d));
        let mut reads_deep = false;
        let mut options = Options { gpu: true, ..Options::default() };
        let mut out = Vec::with_capacity(r.samplers.len());
        let swizzles = self.card.features.contains(wgpu::Features::TEXTURE_COMPONENT_SWIZZLE);
        for (i, (slot, given)) in r.program.linked().samplers.iter().zip(r.samplers).enumerate() {
            let s = &slot.ty;
            let picture = given.texture.as_ref().and_then(own).filter(|t| {
                // A picture of another kind of numbers has no meaning, and the card refuses it.
                let class = if given.stencil { Class::Uint } else { t.description.format.class() };
                let fits = match s.scalar {
                    Scalar::Int => class == Class::Int,
                    Scalar::Uint => matches!(class, Class::Uint | Class::Stencil),
                    _ if s.shadow => class == Class::Depth,
                    _ => matches!(class, Class::Float | Class::Depth),
                };
                fits && (t.description.samples > 1) == s.multisample
            });
            let changes =
                picture.is_some_and(|t| match role_of(target, t, given.first_level, given.levels) {
                    Role::None => false,
                    Role::Deep => !can_read,
                    Role::Color => true,
                });
            // The card does not read what it writes. An app that does both gets what was there before the draw, as on a phone.
            let before = picture.filter(|_| changes);
            let before = before.and_then(|t| self.snapshot(work, t, given.first_level, given.levels));
            let picture = picture.filter(|_| !changes || before.is_some());
            let black;
            let (t, first_level, levels, order) = match picture {
                Some(t) if changes => {
                    (before.as_deref().unwrap_or(t), given.first_level, given.levels, given.order)
                }
                Some(t) => {
                    // An app can draw into a level that the shader could name, but that the sampler does not use.
                    let drawn = role_of(target, t, given.first_level, given.named_levels) != Role::None;
                    let levels = if drawn { given.levels } else { given.named_levels };
                    reads_deep |= role_of(target, t, given.first_level, levels) == Role::Deep;
                    (t, given.first_level, levels, given.order)
                }
                None => {
                    black = self.black(s);
                    let Some(t) = black.as_deref() else { continue };
                    (t, 0, 1, Channel::PLAIN)
                }
            };
            t.used.store(work.batch, Ordering::Relaxed);
            let stencil = given.stencil && picture.is_some();
            let depth = t.description.format.class() == Class::Depth && !stencil;
            if depth && !s.shadow {
                options.depth |= 1 << i;
            }
            let aspect = if depth {
                Aspect::Depth
            } else if t.description.format.has_stencil() && t.description.format != Format::Stencil8 {
                Aspect::Stencil
            } else {
                Aspect::All
            };
            let dimension = dimension(s);
            let cube = matches!(dimension, wgpu::TextureViewDimension::Cube);
            let layers = match dimension {
                wgpu::TextureViewDimension::D2 => Some(1),
                _ if cube => Some(6),
                wgpu::TextureViewDimension::D3 => Some(1),
                _ => None,
            };
            let order = if depth || stencil { Channel::PLAIN } else { order };
            let format = t.description.format;
            let format = (given.skip_srgb && format.is_srgb())
                .then(|| formats::texture(format.linear(), self.card.features));
            let look = Look {
                dimension,
                first_level,
                levels,
                first_layer: 0,
                layers,
                order: if swizzles { order } else { Channel::PLAIN },
                aspect,
                format,
            };
            if !swizzles && order != Channel::PLAIN {
                options.swizzles.push((i as u32, order.map(component)));
            }
            let smooth = t.description.format.is_filterable()
                || (t.description.format.class() == Class::Float
                    && self.card.features.contains(wgpu::Features::FLOAT32_FILTERABLE));
            let sample = match s.scalar {
                Scalar::Int => Sample::Int,
                Scalar::Uint => Sample::Uint,
                _ if depth => Sample::Depth,
                _ if smooth && !s.multisample => Sample::Smooth,
                _ => Sample::Rough,
            };
            if !s.multisample && lacks_border(given, order, self.card.features) {
                options.by_hand |= 1 << i;
            }
            let kind = SlotKind {
                dimension,
                sample,
                multi: s.multisample,
                sampler: if s.shadow {
                    wgpu::SamplerBindingType::Comparison
                } else if sample == Sample::Smooth {
                    wgpu::SamplerBindingType::Filtering
                } else {
                    wgpu::SamplerBindingType::NonFiltering
                },
            };
            let mut state = given.state;
            if kind.sampler == wgpu::SamplerBindingType::NonFiltering {
                (state.magnify, state.minify, state.anisotropy) = (Filter::Nearest, Filter::Nearest, 1);
                state.levels = state.levels.map(|_| Filter::Nearest);
            }
            let key = SamplerKey { state, shadow: s.shadow };
            out.push(BoundSlot { kind, view: t.view(look), sampler: self.sampler(key) });
        }
        (out, options, reads_deep)
    }

    /// Bytes of a block for shaders. A block without enough bytes gets zeros behind them. One at a place that the card does not
    /// take is copied.
    fn block(&self, work: &mut Work, range: &Range, size: u32) -> Option<Place> {
        if let Some(buffer) = &range.buffer
            && range.size >= u64::from(size)
            && range.offset.is_multiple_of(self.card.block_alignment)
        {
            let mut place = self.place(work, buffer, false)?;
            place.offset += range.offset;
            return Some(place);
        }
        let mut bytes = vec![0u8; size as usize];
        if let Some(buffer) = &range.buffer {
            let own = buffer.read();
            let start = (range.offset as usize).min(own.len());
            let part = &own.bytes()[start..(start + range.size as usize).min(own.len())];
            bytes[..part.len()].copy_from_slice(part);
        }
        Some(work.stream.put(self, &bytes, 256))
    }

    /// Bytes that shaders read and write.
    fn store(&self, work: &mut Work, range: &Range, write: bool) -> Option<(Place, u64)> {
        let Some(buffer) = &range.buffer else {
            let place = work.stream.put(self, &[0; 256], 256);
            return Some((place, 256));
        };
        let mut place = self.place(work, buffer, true)?;
        place.offset += range.offset;
        if write {
            buffer.write().stale = true;
        }
        Some((place, range.size.next_multiple_of(4).max(4)))
    }

    fn bind(
        self: &Arc<Self>,
        work: &mut Work,
        program: &CardProgram,
        r: &Resources<'_>,
        draw: Option<&Draw<'_>>,
        instance: u32,
        tint: [f32; 4],
    ) -> Result<Bound, String> {
        let linked = r.program.linked();
        let (slots, mut options, reads_deep) = self.slots(work, r, draw);
        options.no_early_tests = !self.card.features.contains(wgpu::Features::SHADER_EARLY_DEPTH_TEST);
        options.each_sample = draw.is_some_and(|d| d.raster.each_sample && d.target.samples > 1);
        options.images = other_formats(r)?;
        let kinds = Kinds { slots: slots.iter().map(|s| s.kind).collect(), images: options.images.clone() };
        let layouts = program.layouts(&kinds);
        let device = &self.card.device;
        let none = || "the card has no memory for a buffer".to_owned();
        // Uniforms go into the stream once for each of their states.
        let mut uniforms = r.uniforms.to_vec();
        uniforms.resize(uniforms.len().next_multiple_of(16).max(16), 0);
        let own = work.stream.put(self, &uniforms, 256);
        let mut numbers = numbers(r, draw);
        numbers[driver::INSTANCE as usize..][..4].copy_from_slice(&instance.to_le_bytes());
        if !self.card.features.contains(wgpu::Features::TEXTURE_COMPONENT_SWIZZLE) {
            // The shader puts the components into their order, those of the border, too.
            for (i, s) in r.samplers.iter().enumerate() {
                let at = (driver::TEXTURES + driver::TEXTURE_SIZE * i as u32) as usize + 16;
                numbers[at..][..16].copy_from_slice(bytemuck::cast_slice(&s.state.border));
            }
        }
        numbers[driver::TINT as usize..][..16].copy_from_slice(bytemuck::cast_slice(&tint));
        numbers.resize(numbers.len().next_multiple_of(16), 0);
        let given = work.stream.put(self, &numbers, 256);
        let mut key = vec![0, own.number, uniforms.len() as u64, given.number, numbers.len() as u64];
        let mut blocks = Vec::new();
        for (b, range) in linked.blocks.iter().zip(r.blocks) {
            let place = self.block(work, range, b.size).ok_or_else(none)?;
            key.extend([place.number, place.offset, b.size.into()]);
            blocks.push((place, u64::from(b.size)));
        }
        let mut groups: [Option<(u64, wgpu::BindGroup)>; 3] = [None, None, None];
        let binding = |buffer, offset, size| {
            wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer,
                offset,
                size: std::num::NonZeroU64::new(size),
            })
        };
        let batch = work.batch;
        if let Some(layout) = &layouts.groups[0] {
            // A layout with the same entries is the same for the card, and these have the stages that see them.
            let compute = u64::from(linked.shader(Stage::Compute).is_some());
            key.push(linked.blocks.iter().fold(compute, |k, b| k << 4 | u64::from(b.stages.0)));
            groups[0] = Some(work.groups.get(key, batch, || {
                let mut entries = vec![
                    wgpu::BindGroupEntry {
                        binding: DEFAULT_BLOCK,
                        resource: binding(&own.buffer, 0, uniforms.len() as u64),
                    },
                    wgpu::BindGroupEntry {
                        binding: DRIVER_BLOCK,
                        resource: binding(&given.buffer, 0, numbers.len() as u64),
                    },
                ];
                entries.extend(blocks.iter().enumerate().map(|(i, (place, size))| wgpu::BindGroupEntry {
                    binding: FIRST_BLOCK + i as u32,
                    resource: binding(&place.buffer, place.offset, *size),
                }));
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout,
                    entries: &entries,
                })
            }));
        }
        if let Some(layout) = &layouts.groups[1] {
            let mut key = vec![1, linked.samplers.iter().fold(0, |k, s| k << 2 ^ u64::from(s.stages.0))];
            key.extend(slots.iter().flat_map(|s| [s.view.number, s.sampler.0]));
            groups[1] = Some(work.groups.get(key, batch, || {
                let entries: Vec<_> = slots
                    .iter()
                    .enumerate()
                    .flat_map(|(i, s)| {
                        let at = i as u32 * 2;
                        [
                            wgpu::BindGroupEntry {
                                binding: at,
                                resource: wgpu::BindingResource::TextureView(&s.view.view),
                            },
                            wgpu::BindGroupEntry {
                                binding: at + 1,
                                resource: wgpu::BindingResource::Sampler(&s.sampler.1),
                            },
                        ]
                    })
                    .collect();
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout,
                    entries: &entries,
                })
            }));
        }
        if let Some(layout) = &layouts.groups[2] {
            groups[2] = Some((next_number(), self.bind_storage(work, r, layout)?));
        }
        Ok(Bound { reads_deep, kinds, options, groups, offsets: [own.offset as u32, given.offset as u32] })
    }

    fn bind_storage(
        self: &Arc<Self>,
        work: &mut Work,
        r: &Resources<'_>,
        layout: &wgpu::BindGroupLayout,
    ) -> Result<wgpu::BindGroup, String> {
        let linked = r.program.linked();
        let none = || "the card has no memory for a buffer".to_owned();
        let mut stores = Vec::new();
        for (i, (b, range)) in linked.storage.iter().zip(r.storage).enumerate() {
            stores.push((i as u32, self.store(work, range, !b.readonly).ok_or_else(none)?));
        }
        if let (Some(first), Some(range)) = (linked.counters.first(), r.counters.first()) {
            stores.push((COUNTERS + first.binding, self.store(work, range, true).ok_or_else(none)?));
        }
        let mut views = Vec::new();
        let images = linked.images.iter().zip(r.images).enumerate();
        for (i, (slot, image)) in images.filter(|(_, (slot, _))| slot.block.is_none()) {
            let t = image.texture.as_ref().and_then(own).ok_or("an image unit has no texture")?;
            if !t.texture().usage().contains(wgpu::TextureUsages::STORAGE_BINDING) {
                return Err("a texture cannot be an image on this card".into());
            }
            t.used.store(work.batch, Ordering::Relaxed);
            let is_3d = t.description.kind == Kind::D3;
            let array = slot.ty.array || slot.ty.dim == Dim::Cube;
            let look = Look {
                dimension: if is_3d && image.layer.is_none() {
                    wgpu::TextureViewDimension::D3
                } else if array {
                    wgpu::TextureViewDimension::D2Array
                } else {
                    wgpu::TextureViewDimension::D2
                },
                first_level: image.level,
                levels: 1,
                first_layer: if is_3d { 0 } else { image.layer.unwrap_or(0) },
                layers: (!array).then_some(1),
                order: Channel::PLAIN,
                aspect: Aspect::All,
                format: None,
            };
            views.push((FIRST_IMAGE + i as u32, t.view(look)));
        }
        let mut entries: Vec<_> = stores
            .iter()
            .map(|(at, (place, size))| wgpu::BindGroupEntry {
                binding: *at,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &place.buffer,
                    offset: place.offset,
                    size: std::num::NonZeroU64::new((*size).min(place.buffer.size() - place.offset)),
                }),
            })
            .collect();
        entries.extend(views.iter().map(|(at, v)| wgpu::BindGroupEntry {
            binding: *at,
            resource: wgpu::BindingResource::TextureView(&v.view),
        }));
        let descriptor = wgpu::BindGroupDescriptor { label: None, layout, entries: &entries };
        Ok(self.card.device.create_bind_group(&descriptor))
    }

    /// Brings all that the vertex shader reads to the processor.
    fn fetch_sources(self: &Arc<Self>, d: &Draw<'_>) {
        let ranges = d.resources.blocks.iter().chain(d.resources.storage);
        let mut buffers: Vec<_> = ranges.filter_map(|r| r.buffer.as_ref()).collect();
        for a in d.attributes.iter().flatten() {
            if let crate::device::Source::Buffer(buffer, _) = &a.source {
                buffers.push(buffer);
            }
        }
        for buffer in buffers {
            if buffer.read().stale {
                crate::device::Device::fetch(self, buffer);
            }
        }
    }

    /// Textures for the shaders that run on the processor, with the texels of the card. The other slots stay as they are.
    fn fetch_textures(d: &Draw<'_>, seen: impl Fn(Stages) -> bool) -> Vec<Sampled> {
        let slots = &d.resources.program.linked().samplers;
        let bring = |(slot, given): (&SamplerSlot, &Sampled)| {
            let mut out = given.clone();
            if let Some(texture) = given.texture.as_ref().filter(|t| seen(slot.stages) && own(t).is_some()) {
                // One without memory is black, as a texture that is not complete.
                out.texture = crate::soft::copy_of(&**texture, given.first_level, given.named_levels).ok();
            }
            out
        };
        slots.iter().zip(d.resources.samplers).map(bring).collect()
    }

    /// Draws triangles that the processor has made.
    fn draw_passed(
        self: &Arc<Self>,
        work: &mut Work,
        program: &CardProgram,
        d: &Draw<'_>,
        bound: &Bound,
        made: &Passed,
    ) -> Result<(), String> {
        let slots = passed(d.resources.program.linked());
        let stride = (slots.len() as u32 + 1) * 16;
        let place = Input { location: PASSED_PLACE, format: wgpu::VertexFormat::Float32x4, offset: 0 };
        let rest = slots.iter().zip(1..).map(|(s, i)| Input {
            location: s.location.into(),
            format: wide_format(s.scalar),
            offset: i * 16,
        });
        let inputs = [place].into_iter().chain(rest).collect();
        let layout = vec![InputBuffer { stride, per_instance: false, inputs }];
        let bytes = bytemuck::cast_slice(&made.numbers);
        let count = bytes.len() as u32 / stride;
        if count == 0 {
            return Ok(());
        }
        let places = vec![work.stream.put(self, bytes, 16)];
        let inputs = Buffers { layout, places, scaled: Vec::new(), passed: true };
        let offset = d.raster.offset.filter(|_| made.are_shapes);
        let raster = Raster { offset, ..d.raster.clone() };
        let d = Draw { topology: Topology::Triangles, instances: 1, raster: &raster, ..d.clone() };
        let order = Order::Plain { first: 0, count };
        self.draw_sides(work, program, &d, bound, &inputs, &order, false, true, made.are_shapes)
    }

    pub fn run_draw(self: &Arc<Self>, d: &Draw<'_>) -> Result<(), String> {
        let program =
            super::program::own(d.resources.program).ok_or("the program belongs to another device")?;
        if d.capture.is_some() {
            // No card has a command to keep the outputs of vertices, so the processor makes them.
            self.fetch_sources(d);
            let samplers = Self::fetch_textures(d, |s| s != Stages::of(Stage::Fragment));
            let resources = Resources { samplers: &samplers, ..d.resources.clone() };
            program.captures()?.run(&Draw { resources, ..d.clone() })?;
        }
        let scissor = d.scissor;
        if d.raster.discard || scissor.is_empty() || d.viewport.is_empty() || d.vertices.count() == 0 {
            return Ok(());
        }
        let staged = has_middle(d.resources.program.linked());
        let points = d.topology == Topology::Points;
        let shapes = d.topology.corners() == 3;
        if shapes && !staged && d.raster.cull == Some(Culled::Both) {
            return Ok(());
        }
        if matches!(d.topology, Topology::Patches(_)) && !staged {
            return Err("patches need a program with tessellation".into());
        }
        let linked = d.resources.program.linked().clone();
        let width = d.line_width.round().clamp(1.0, limits::LINE_WIDTH);
        let made = if staged || (d.topology.corners() == 2 && width > 1.0) {
            self.fetch_sources(d);
            // A run for the buffers of the app has counted the primitives already.
            let samplers = Self::fetch_textures(d, |s| s != Stages::of(Stage::Fragment));
            let resources = Resources { samplers: &samplers, ..d.resources.clone() };
            let counted = Draw { made: d.made.filter(|_| d.capture.is_none()), resources, ..d.clone() };
            let made = program.captures()?.pass(&counted, width, depth_range(d.depth_range).2)?;
            if made.are_shapes && d.raster.cull == Some(Culled::Both) {
                return Ok(());
            }
            Some(made)
        } else {
            None
        };
        let mut work = self.work.lock();
        let work = &mut *work;
        work.part(self);
        let tint = d.raster.blend.iter().flatten().find_map(formats::one_constant);
        let tint = tint.map_or([1.0; 4], |(_, factor)| formats::tint(factor, d.blend_color));
        let mut bound = self.bind(work, program, &d.resources, Some(d), 0, tint)?;
        // The state of the card that depends on the vertices.
        let strip = matches!(d.topology, Topology::LineStrip | Topology::TriangleStrip);
        let indexed = matches!(d.vertices, Vertices::Indexed { .. });
        let last_first = program.has_flat && !points;
        let apart = !points
            && (formats::topology(d.topology).is_none() || last_first || (d.restart && indexed && !strip));
        let instances = match &made {
            Some(made) => {
                self.draw_passed(work, program, d, &bound, made)?;
                0
            }
            None if points => d.instances,
            None => 1,
        };
        for instance in 0..instances {
            if instance > 0 {
                // The number of the instance is among the numbers of the driver.
                bound = self.bind(work, program, &d.resources, Some(d), instance, tint)?;
            }
            let span = self.span(d, points, instance);
            let Some(inputs) = self.inputs(work, &linked, d.attributes, &span) else {
                return Err("the card has no memory for vertices".into());
            };
            let order = if points {
                let count = d.vertices.count();
                Some(match (&span.gather, &span.numbers) {
                    (Some(list), _) => Order::Plain { first: 0, count: list.len() as u32 },
                    (_, Some(list)) => Order::Numbers(list.clone()),
                    _ => Order::Plain { first: span.count - count, count },
                })
            } else {
                self.order(work, d.topology, &d.vertices, d.restart, apart, last_first, span.shift)
            };
            let Some(order) = order else { continue };
            self.draw_sides(work, program, d, &bound, &inputs, &order, points, apart, shapes)?;
        }
        if bound.groups[2].is_some() {
            // The next draw can read what this one has written.
            work.end_pass();
        }
        work.weight += 1;
        if work.weight > 20_000 {
            work.send(self);
        }
        work.part(self);
        Ok(())
    }

    /// Which vertices the attributes cover.
    fn span(&self, d: &Draw<'_>, points: bool, instance: u32) -> Span {
        let memory = d.attributes.iter().flatten().find_map(|a| match a.source {
            crate::device::Source::Memory(_, low) if a.divisor == 0 => Some(low),
            _ => None,
        });
        let instances = d.instances;
        // `gl_VertexID` has no place. A shader that reads it needs the numbers as they are.
        let counts = d.resources.program.linked().attributes.iter().any(|a| a.location.is_none());
        let reads_memory = memory.is_some();
        let memory = memory.filter(|_| !counts);
        let mut numbers = None;
        let (shift, count, gather) = match &d.vertices {
            Vertices::Plain { first, count } if points && counts => (0, first + count, None),
            Vertices::Plain { first, count } if points => (*first, *count, None),
            Vertices::Plain { first, count } => {
                let shift = memory.unwrap_or(0);
                (shift, first + count - shift, None)
            }
            Vertices::Indexed { kind, base, .. } => {
                let shift = memory.unwrap_or(0);
                // Most draws have all vertices in a buffer of the card, and then nobody has to look at the indices.
                let (mut highest, mut gather) = (0, None);
                if points || reads_memory || self.converts(d) {
                    let list = d.vertices.list();
                    let stop = d.restart.then(|| kind.restart());
                    let used = || list.iter().copied().filter(|i| Some(*i) != stop);
                    highest = used().max().unwrap_or(0).saturating_add_signed(*base);
                    let order = points.then(|| used().map(|i| i.saturating_add_signed(*base)).collect());
                    *if counts { &mut numbers } else { &mut gather } = order;
                }
                (shift, highest.saturating_sub(shift).saturating_add(1), gather)
            }
        };
        Span { shift, count, instances, gather, numbers, points, instance }
    }

    /// Whether an attribute must be read by the processor, so that the number of vertices matters.
    fn converts(&self, d: &Draw<'_>) -> bool {
        let blocks = d.resources.program.linked().buffers(Stage::Vertex);
        // More buffers than the card has places for become few, and that is work for the processor.
        let shares = d.attributes.iter().flatten().count() + blocks > limits::STAGE_BUFFERS;
        shares
            || d.attributes.iter().flatten().any(|a| match &a.source {
                crate::device::Source::Buffer(_, offset) => {
                    formats::vertex(a.element).is_none()
                        || !a.stride.is_multiple_of(4)
                        || !offset.is_multiple_of(4)
                        || a.stride == 0
                }
                _ => false,
            })
    }

    /// The stencil of the front and the back can differ in ways that the card does not know. Then each side is a draw.
    #[allow(clippy::too_many_arguments)] // They are the parts of one draw.
    fn draw_sides(
        self: &Arc<Self>,
        work: &mut Work,
        program: &CardProgram,
        d: &Draw<'_>,
        bound: &Bound,
        inputs: &Buffers,
        order: &Order,
        points: bool,
        apart: bool,
        shapes: bool,
    ) -> Result<(), String> {
        let cull = d.raster.cull.filter(|_| shapes);
        let differs = d.raster.stencil.is_some_and(|[f, b]| {
            (f.read_mask, f.write_mask, d.stencil_reference[0])
                != (b.read_mask, b.write_mask, d.stencil_reference[1])
        });
        let front = Some(wgpu::Face::Front);
        let back = Some(wgpu::Face::Back);
        let sides: Vec<(usize, Option<wgpu::Face>)> = match cull {
            Some(Culled::Front) => vec![(1, front)],
            Some(Culled::Back) => vec![(0, back)],
            _ if differs && shapes => vec![(0, back), (1, front)],
            _ => vec![(0, None)],
        };
        let deep = match (needs_depth(d), bound.reads_deep) {
            (false, _) => Deep::Apart,
            (true, true) => Deep::Read,
            _ if changes_deep(d) => Deep::Change,
            _ => Deep::Test,
        };
        for (side, face) in sides {
            let key = self.key(d, bound, inputs, points, apart, order, face, side, deep != Deep::Apart);
            let pipeline = program.pipeline(&key)?;
            self.emit(work, d, bound, inputs, order, points, &pipeline, side, deep)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)] // They are the parts of one draw.
    fn key(
        &self,
        d: &Draw<'_>,
        bound: &Bound,
        inputs: &Buffers,
        points: bool,
        apart: bool,
        order: &Order,
        cull: Option<wgpu::Face>,
        side: usize,
        is_deep: bool,
    ) -> Key {
        let features = self.card.features;
        let linked = d.resources.program.linked();
        let (mut dropped, mut tinted) = (0u8, 0u8);
        let last = d.target.colors.iter().rposition(Option::is_some).map_or(0, |i| i + 1);
        let colors = (0..last)
            .map(|i| {
                let a = d.target.colors[i].as_ref()?;
                let format = texture::own(&a.texture)?.texture().format();
                let own = a.texture.description().format;
                let written = linked.outputs.iter().find(|o| {
                    (o.location as usize..o.location as usize + o.ty.innermost().1 as usize).contains(&i)
                });
                let fits = written.is_some_and(|o| {
                    let scalar = o.ty.innermost().0.shape().map(|s| s.scalar);
                    match own.class() {
                        Class::Int => scalar == Some(Scalar::Int),
                        Class::Uint => scalar == Some(Scalar::Uint),
                        _ => scalar == Some(Scalar::Float),
                    }
                });
                if !fits {
                    dropped |= 1 << i;
                }
                let mixes = own.is_filterable()
                    || (own.class() == Class::Float && features.contains(wgpu::Features::FLOAT32_BLENDABLE));
                let mut blend = d.raster.blend[i].filter(|_| mixes && fits);
                if let Some((other, _)) =
                    blend.as_ref().filter(|_| formats::has_limit(own)).and_then(formats::one_constant)
                {
                    (blend, tinted) = (Some(other), tinted | 1 << i);
                }
                Some(Color {
                    format,
                    mask: if fits { d.raster.color_mask[i] } else { 0 },
                    blend,
                    no_alpha: a.base == crate::pixels::format::Base::Rgb,
                })
            })
            .collect();
        // Colors that the target lacks have no place in the pipeline.
        for o in &linked.outputs {
            let first = o.location as usize;
            for i in first..first + o.ty.innermost().1 as usize {
                if d.target.colors.get(i).is_none_or(Option::is_none) {
                    dropped |= 1 << (i & 7);
                }
            }
        }
        let topology = if points {
            wgpu::PrimitiveTopology::TriangleList
        } else if apart {
            alone_topology(d.topology)
        } else {
            formats::topology(d.topology).unwrap_or(wgpu::PrimitiveTopology::TriangleList)
        };
        // The offset is one of triangles, and an app can leave it on for lines and points.
        let is_flat = matches!(
            topology,
            wgpu::PrimitiveTopology::TriangleList | wgpu::PrimitiveTopology::TriangleStrip
        );
        let depth = d.target.deep().filter(|_| is_deep).map(|a| {
            let own = a.texture.description().format;
            let stencil = d.raster.stencil.filter(|_| d.target.stencil.is_some()).map(|s| [s[side], s[side]]);
            let both = d.raster.stencil.filter(|_| d.target.stencil.is_some() && cull.is_none());
            let test = d.raster.depth.filter(|_| d.target.depth.is_some());
            DepthStencil {
                format: formats::texture(own, features),
                compare: test.unwrap_or(crate::device::Compare::Always),
                write: test.is_some() && d.raster.depth_write,
                stencil: both.or(stencil),
                offset: d.raster.offset.filter(|_| is_flat && !points && test.is_some()),
            }
        });
        let reversed = depth_range(d.depth_range).2;
        let vertex = if inputs.passed {
            Options { gpu: true, passed: true, ..Options::default() }
        } else {
            Options {
                points,
                scaled: inputs.scaled.clone(),
                reversed,
                ..self.stage_options(&bound.options, linked, Stage::Vertex)
            }
        };
        let fragment = Options {
            points,
            dropped,
            tinted,
            ..self.stage_options(&bound.options, linked, Stage::Fragment)
        };
        let strip = match order {
            Order::Indexed { wide, .. } if topology.is_strip() => {
                Some(if *wide { wgpu::IndexFormat::Uint32 } else { wgpu::IndexFormat::Uint16 })
            }
            _ => None,
        };
        let samples = d.target.samples.max(1);
        let mask = d.raster.sample_mask;
        Key {
            vertex,
            fragment,
            kinds: bound.kinds.clone(),
            inputs: inputs.layout.clone(),
            topology,
            strip,
            clockwise: d.raster.clockwise,
            cull,
            colors,
            depth,
            samples,
            sample_mask: if samples > 1 { mask } else { u32::MAX },
            alpha_to_coverage: d.raster.alpha_to_coverage && samples > 1 && dropped & 1 == 0,
        }
    }

    /// Options that matter to a stage, so that a change for another one makes no new shader.
    fn stage_options(&self, all: &Options, linked: &crate::glsl::link::Linked, stage: Stage) -> Options {
        let has = |i: usize| linked.samplers.get(i).is_some_and(|s| s.stages.has(stage));
        let mut own = all.clone();
        for i in 0..linked.samplers.len() {
            if !has(i) {
                own.depth &= !(1 << i);
            }
        }
        own.swizzles.retain(|(i, _)| has(*i as usize));
        own.images.retain(|(i, _)| linked.images.get(*i as usize).is_some_and(|s| s.stages.has(stage)));
        own
    }

    #[allow(clippy::too_many_arguments)] // They are the parts of one draw.
    fn emit(
        &self,
        work: &mut Work,
        d: &Draw<'_>,
        bound: &Bound,
        inputs: &Buffers,
        order: &Order,
        points: bool,
        pipeline: &(u64, wgpu::RenderPipeline),
        side: usize,
        deep: Deep,
    ) -> Result<(), String> {
        let pass = work.pass(self, d.target, None, d.counter, deep);
        let pass = pass.ok_or("the card cannot draw into this target")?;
        let set = &mut pass.set;
        let p = &mut pass.pass;
        if set.pipeline != pipeline.0 {
            p.set_pipeline(&pipeline.1);
            set.pipeline = pipeline.0;
        }
        for (i, group) in bound.groups.iter().enumerate() {
            let Some((number, group)) = group else { continue };
            let offsets = if i == 0 { &bound.offsets[..] } else { &[] };
            if set.groups[i] != *number || (i == 0 && set.offsets != bound.offsets) {
                p.set_bind_group(i as u32, group, offsets);
                set.groups[i] = *number;
            }
        }
        set.offsets = bound.offsets;
        for (i, place) in inputs.places.iter().enumerate() {
            let own = (place.number, place.offset);
            if set.vertices.get(i) != Some(&own) {
                p.set_vertex_buffer(i as u32, place.buffer.slice(place.offset..));
                if let Some(slot) = set.vertices.get_mut(i) {
                    *slot = own;
                }
            }
        }
        let (low, high, _) = depth_range(d.depth_range);
        let v = d.viewport;
        let view = ([v.x, v.y, v.width, v.height], [low.to_bits(), high.to_bits()]);
        if set.viewport != Some(view) {
            p.set_viewport(v.x as f32, v.y as f32, v.width as f32, v.height as f32, low, high);
            set.viewport = Some(view);
        }
        if set.scissor != Some(d.scissor) {
            let s = d.scissor;
            p.set_scissor_rect(s.x as u32, s.y as u32, s.width as u32, s.height as u32);
            set.scissor = Some(s);
        }
        if d.raster.blend.iter().any(Option::is_some) {
            // The constant is a color here. Factors that want its alpha get it in all places.
            let alpha = d.raster.blend.iter().flatten().any(|b| {
                let b = formats::one_constant(b).map_or(*b, |(b, _)| b);
                b.source[0].is_constant_alpha() || b.target[0].is_constant_alpha()
            });
            let c = if alpha { [d.blend_color[3]; 4] } else { d.blend_color };
            let bits = c.map(f32::to_bits);
            if set.blend != Some(bits) {
                let [r, g, b, a] = c.map(f64::from);
                p.set_blend_constant(wgpu::Color { r, g, b, a });
                set.blend = Some(bits);
            }
        }
        if d.raster.stencil.is_some() {
            let reference = d.stencil_reference[side].into();
            if set.stencil != Some(reference) {
                p.set_stencil_reference(reference);
                set.stencil = Some(reference);
            }
        }
        match order {
            Order::Plain { first, count } if points => p.draw(0..6, *first..first + count),
            Order::Plain { first, count } => p.draw(*first..first + count, 0..d.instances),
            Order::Numbers(list) => {
                // Most lists are in order, and then one draw is enough.
                for run in list.chunk_by(|a, b| a.checked_add(1) == Some(*b)) {
                    p.draw(0..6, run[0]..run[0].saturating_add(run.len() as u32));
                }
            }
            Order::Indexed { place, wide, count, base } => {
                let own = (place.number, place.offset, *wide);
                if set.indices != own {
                    let format = if *wide { wgpu::IndexFormat::Uint32 } else { wgpu::IndexFormat::Uint16 };
                    p.set_index_buffer(place.buffer.slice(place.offset..), format);
                    set.indices = own;
                }
                p.draw_indexed(0..*count, *base, 0..d.instances);
            }
        }
        Ok(())
    }

    pub fn run_dispatch(self: &Arc<Self>, d: &Dispatch<'_>) -> Result<(), String> {
        let program =
            super::program::own(d.resources.program).ok_or("the program belongs to another device")?;
        let mut work = self.work.lock();
        let work = &mut *work;
        work.part(self);
        let bound = self.bind(work, program, &d.resources, None, 0, [1.0; 4])?;
        let pipeline = program.compute(&bound.options, &bound.kinds)?;
        let encoder = work.encoder(self);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        pass.set_pipeline(&pipeline.1);
        for (i, group) in bound.groups.iter().enumerate() {
            if let Some((_, group)) = group {
                pass.set_bind_group(i as u32, group, if i == 0 { &bound.offsets } else { &[] });
            }
        }
        let [x, y, z] = d.groups;
        pass.dispatch_workgroups(x, y, z);
        drop(pass);
        work.weight += 8;
        work.part(self);
        Ok(())
    }
}

/// The images whose texture has another format than the shader says, with that of the texture. An error for one with another kind
/// of numbers, which no card can take.
fn other_formats(r: &Resources<'_>) -> Result<Vec<(u32, naga::StorageFormat)>, String> {
    let mut out = Vec::new();
    for (i, (slot, image)) in r.program.linked().images.iter().zip(r.images).enumerate() {
        let texture = image.texture.as_ref().and_then(own).filter(|_| slot.block.is_none());
        let has = texture.and_then(|t| image_format(t.description.format));
        let (Some(has), Some(wanted)) = (has, format_of(slot)) else { continue };
        if has == wanted {
            continue;
        }
        if naga::Scalar::from(has).kind != naga::Scalar::from(wanted).kind {
            return Err(format!("a shader uses an image as {wanted:?}, and its texture is {has:?}"));
        }
        out.push((i as u32, has));
    }
    Ok(out)
}

/// Whether the pass of a draw has the depth and the stencil of the target. They stay without memory until a draw looks at them.
fn needs_depth(d: &Draw<'_>) -> bool {
    let tests = d.raster.depth.is_some() && d.target.depth.is_some();
    let counts = d.raster.stencil.is_some() && d.target.stencil.is_some();
    // A pass has to have something.
    let is_alone = d.target.colors.iter().all(Option::is_none);
    let deep = d.target.deep().and_then(|a| own(&a.texture));
    deep.is_some_and(|t| tests || counts || is_alone || t.is_made())
}

/// Whether the color of the border is none of those that a card has.
fn lacks_border(s: &Sampled, order: [Channel; 4], features: wgpu::Features) -> bool {
    let known = [[0.0; 4], [0.0, 0.0, 0.0, 1.0], [1.0; 4]].map(|c: [f32; 4]| c.map(f32::to_bits));
    s.state.wrap.contains(&Wrap::Border)
        && !(features.contains(wgpu::Features::ADDRESS_MODE_CLAMP_TO_BORDER)
            && order == Channel::PLAIN
            && known.contains(&s.state.border))
}

/// What a draw does with a picture besides reading it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    None,
    /// It is the depth or the stencil of the target. A draw that only tests them can read them too.
    Deep,
    /// The draw writes its colors there.
    Color,
}

fn role_of(target: Option<&Target>, t: &CardTexture, first: u32, levels: u32) -> Role {
    let Some(target) = target else { return Role::None };
    let is_it = |a: &Attachment| {
        own(&a.texture).is_some_and(|o| std::ptr::eq(o, t)) && (first..first + levels).contains(&a.level)
    };
    if target.colors.iter().flatten().any(is_it) {
        Role::Color
    } else if target.depth.iter().chain(&target.stencil).any(is_it) {
        Role::Deep
    } else {
        Role::None
    }
}

/// Whether a draw can write into the depth or the stencil of its target.
fn changes_deep(d: &Draw<'_>) -> bool {
    let depth = d.raster.depth_write && d.raster.depth.is_some() && d.target.depth.is_some();
    let changes =
        |s: &StencilSide| s.write_mask != 0 && [s.fail, s.depth_fail, s.pass] != [StencilOp::Keep; 3];
    depth || d.target.stencil.is_some() && d.raster.stencil.is_some_and(|sides| sides.iter().any(changes))
}

fn component(c: Channel) -> Component {
    match c {
        Channel::R => Component::X,
        Channel::G => Component::Y,
        Channel::B => Component::Z,
        Channel::A => Component::W,
        Channel::Zero => Component::Zero,
        Channel::One => Component::One,
    }
}
