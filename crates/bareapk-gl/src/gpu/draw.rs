//! Draws: finds the pipeline and the bindings, and gives them to the card.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::bind::{BoundSlot, Sample, SlotKind};
use super::program::{CardProgram, Color, DepthStencil, Key};
use super::texture::{Aspect, CardTexture, Look, next_number, own};
use super::vertices::{Buffers, Order, Span, alone_topology};
use super::work::{Place, Work};
use super::{Gpu, SamplerKey, formats};
use crate::context::get::MOST_POINT;
use crate::device::{
    BlendFactor, Channel, Culled, Dispatch, Draw, Filter, Kind, Range, Resources, Target, Topology, Vertices,
};
use crate::glsl::Stage;
use crate::glsl::lower::{
    COUNTERS, Component, DEFAULT_BLOCK, DRIVER_BLOCK, FIRST_BLOCK, FIRST_IMAGE, Options, driver,
};
use crate::glsl::types::{Dim, Sampler, Scalar};
use crate::pixels::format::{Class, Format};

/// All bindings of a draw.
struct Bound {
    slots: Vec<BoundSlot>,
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
    /// Finds pictures and samplers for all slots.
    fn slots(
        self: &Arc<Self>,
        work: &mut Work,
        r: &Resources<'_>,
        target: Option<&Target>,
    ) -> (Vec<BoundSlot>, Options) {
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
                    && !is_target(target, t, given.first_level, given.levels)
            });
            let black;
            let (t, first_level, levels, order) = match picture {
                Some(t) => (t, given.first_level, given.levels, given.order),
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
            let format = (given.skip_srgb && t.description.format == Format::Srgba8)
                .then_some(wgpu::TextureFormat::Rgba8Unorm);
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
                state.levels = Some(Filter::Nearest);
            }
            let key = SamplerKey { state, shadow: s.shadow };
            out.push(BoundSlot { kind, view: t.view(look), sampler: self.sampler(key) });
        }
        (out, options)
    }

    /// The numbers that shaders get from us.
    fn driver_numbers(
        &self,
        r: &Resources<'_>,
        target: Option<(&Target, crate::device::Rect, (f32, f32))>,
    ) -> Vec<u8> {
        let mut out = vec![0u8; driver::size(r.samplers.len())];
        let mut put = |at: u32, words: &[u32]| {
            for (i, w) in words.iter().enumerate() {
                out[at as usize + 4 * i..][..4].copy_from_slice(&w.to_le_bytes());
            }
        };
        if let Some((target, view, (near, far))) = target {
            let samples = target.samples.max(1);
            put(driver::DEPTH_RANGE, &[near.to_bits(), far.to_bits(), (far - near).to_bits(), samples]);
            let two = |v: i32| (2.0 / v.max(1) as f32).to_bits();
            put(driver::POINT, &[two(view.width), two(view.height), MOST_POINT.to_bits()]);
        }
        for (i, s) in r.samplers.iter().enumerate() {
            let wrap = s.state.wrap.iter().enumerate().fold(0, |all, (n, w)| {
                let v = match w {
                    crate::device::Wrap::Repeat => 0,
                    crate::device::Wrap::Mirror => 2,
                    _ => 1,
                };
                all | v << (4 * n)
            });
            let levels = u32::from(s.state.levels.is_some()) << 12;
            let at = driver::TEXTURES + driver::TEXTURE_SIZE * i as u32;
            put(at, &[wrap | levels, s.state.lod[0], s.state.lod[1], s.texels]);
        }
        out
    }

    /// Bytes of a block for shaders. A block without enough bytes gets zeros behind them.
    fn block(&self, work: &mut Work, range: &Range, size: u32) -> Option<Place> {
        if let Some(buffer) = &range.buffer
            && range.size >= u64::from(size)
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
        target: Option<(&Target, crate::device::Rect, (f32, f32))>,
    ) -> Result<Bound, String> {
        let linked = r.program.linked();
        let (slots, options) = self.slots(work, r, target.map(|t| t.0));
        let kinds: Vec<SlotKind> = slots.iter().map(|s| s.kind).collect();
        let layouts = program.layouts(&kinds);
        let device = &self.card.device;
        let none = || "the card has no memory for a buffer".to_owned();
        // Uniforms go into the stream once for each of their states.
        let mut uniforms = r.uniforms.to_vec();
        uniforms.resize(uniforms.len().next_multiple_of(16).max(16), 0);
        let own = work.stream.put(self, &uniforms, 256);
        let mut numbers = self.driver_numbers(r, target);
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
            // A layout with the same entries is the same for the card, so the number of its blocks is enough.
            key.push(linked.blocks.iter().fold(0, |k, b| k << 4 | u64::from(b.stages.0)));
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
        Ok(Bound { slots, options, groups, offsets: [own.offset as u32, given.offset as u32] })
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
        for (i, (slot, image)) in linked.images.iter().zip(r.images).enumerate() {
            let t = image.texture.as_ref().and_then(own).ok_or("an image unit has no texture")?;
            if !t.texture.usage().contains(wgpu::TextureUsages::STORAGE_BINDING) {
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

    pub fn run_draw(self: &Arc<Self>, d: &Draw<'_>) -> Result<(), String> {
        let program =
            super::program::own(d.resources.program).ok_or("the program belongs to another device")?;
        let scissor = d.scissor;
        if d.raster.discard || scissor.is_empty() || d.viewport.is_empty() || d.vertices.count() == 0 {
            return Ok(());
        }
        let points = d.topology == Topology::Points;
        let shapes = !matches!(
            d.topology,
            Topology::Points | Topology::Lines | Topology::LineLoop | Topology::LineStrip
        );
        if shapes && d.raster.cull == Some(Culled::Both) {
            return Ok(());
        }
        if matches!(
            d.topology,
            Topology::Patches(_)
                | Topology::LinesAdjacency
                | Topology::LineStripAdjacency
                | Topology::TrianglesAdjacency
                | Topology::TriangleStripAdjacency
        ) {
            return Err(format!("the card cannot draw {:?}", d.topology));
        }
        let linked = d.resources.program.linked().clone();
        let mut work = self.work.lock();
        let work = &mut *work;
        let bound = self.bind(work, program, &d.resources, Some((d.target, d.viewport, d.depth_range)))?;
        // The state of the card that depends on the vertices.
        let strip = matches!(d.topology, Topology::LineStrip | Topology::TriangleStrip);
        let indexed = matches!(d.vertices, Vertices::Indexed { .. });
        let last_first = program.has_flat && !points;
        let apart = !points
            && (formats::topology(d.topology).is_none() || last_first || (d.restart && indexed && !strip));
        let instances = if points { d.instances } else { 1 };
        for instance in 0..instances {
            let span = self.span(d, points, instance);
            let Some(inputs) = self.inputs(work, &linked, d.attributes, &span) else {
                return Err("the card has no memory for vertices".into());
            };
            let order = if points {
                let count = span.gather.as_ref().map_or(span.count, |g| g.len() as u32);
                Some(Order::Plain { first: 0, count })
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
        Ok(())
    }

    /// Which vertices the attributes cover.
    fn span(&self, d: &Draw<'_>, points: bool, instance: u32) -> Span {
        let memory = d.attributes.iter().flatten().find_map(|a| match a.source {
            crate::device::Source::Memory(_, low) if a.divisor == 0 => Some(low),
            _ => None,
        });
        let instances = d.instances;
        let (shift, count, gather) = match &d.vertices {
            Vertices::Plain { first, count } if points => (*first, *count, None),
            Vertices::Plain { first, count } => {
                let shift = memory.unwrap_or(0);
                (shift, first + count - shift, None)
            }
            Vertices::Indexed { kind, base, .. } => {
                let list = d.vertices.list();
                let stop = d.restart.then(|| kind.restart());
                let used = || list.iter().copied().filter(|i| Some(*i) != stop);
                let highest = if points || memory.is_some() || self.converts(d) {
                    used().max().unwrap_or(0).saturating_add_signed(*base)
                } else {
                    0
                };
                let shift = memory.unwrap_or(0);
                let gather = points.then(|| used().map(|i| i.saturating_add_signed(*base)).collect());
                (shift, highest.saturating_sub(shift) + 1, gather)
            }
        };
        Span { shift, count, instances, gather, points, instance }
    }

    /// Whether an attribute must be read by the processor, so that the number of vertices matters.
    fn converts(&self, d: &Draw<'_>) -> bool {
        d.attributes.iter().flatten().any(|a| match &a.source {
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
        for (side, face) in sides {
            let key = self.key(d, bound, inputs, points, apart, order, face, side);
            let pipeline = program.pipeline(&key)?;
            self.emit(work, d, bound, inputs, order, points, &pipeline, side)?;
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
    ) -> Key {
        let features = self.card.features;
        let linked = d.resources.program.linked();
        let mut dropped = 0u8;
        let last = d.target.colors.iter().rposition(Option::is_some).map_or(0, |i| i + 1);
        let colors = (0..last)
            .map(|i| {
                let a = d.target.colors[i].as_ref()?;
                let own = a.texture.description().format;
                let format = formats::texture(own, features);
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
                Some(Color {
                    format,
                    mask: if fits { d.raster.color_mask[i] } else { 0 },
                    blend: d.raster.blend[i].filter(|_| mixes && fits),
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
        let depth = d.target.depth.as_ref().or(d.target.stencil.as_ref()).map(|a| {
            let own = a.texture.description().format;
            let stencil = d.raster.stencil.filter(|_| d.target.stencil.is_some()).map(|s| [s[side], s[side]]);
            let both = d.raster.stencil.filter(|_| d.target.stencil.is_some() && cull.is_none());
            let test = d.raster.depth.filter(|_| d.target.depth.is_some());
            DepthStencil {
                format: formats::texture(own, features),
                compare: test.unwrap_or(crate::device::Compare::Always),
                write: test.is_some() && d.raster.depth_write,
                stencil: both.or(stencil),
                offset: d.raster.offset.filter(|_| !points && test.is_some()),
            }
        });
        let reversed = depth_range(d.depth_range).2;
        let vertex = Options {
            points,
            scaled: inputs.scaled.clone(),
            reversed,
            ..self.stage_options(&bound.options, linked, Stage::Vertex)
        };
        let fragment =
            Options { points, dropped, ..self.stage_options(&bound.options, linked, Stage::Fragment) };
        let topology = if points {
            wgpu::PrimitiveTopology::TriangleList
        } else if apart {
            alone_topology(d.topology)
        } else {
            formats::topology(d.topology).unwrap_or(wgpu::PrimitiveTopology::TriangleList)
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
            slots: bound.slots.iter().map(|s| s.kind).collect(),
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
    ) -> Result<(), String> {
        let pass = work.pass(self, d.target, None).ok_or("the card cannot draw into this target")?;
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
                [b.source[0], b.target[0]]
                    .iter()
                    .any(|f| matches!(f, BlendFactor::ConstantAlpha | BlendFactor::OneMinusConstantAlpha))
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
            Order::Plain { count, .. } if points => p.draw(0..6, 0..*count),
            Order::Plain { first, count } => p.draw(*first..first + count, 0..d.instances),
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
        let bound = self.bind(work, program, &d.resources, None)?;
        let kinds: Vec<SlotKind> = bound.slots.iter().map(|s| s.kind).collect();
        let pipeline = program.compute(&bound.options, &kinds)?;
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
        Ok(())
    }
}

/// Whether a draw writes into the levels that it reads. OpenGL has no result for that, and the card refuses it.
fn is_target(target: Option<&Target>, t: &CardTexture, first: u32, levels: u32) -> bool {
    let Some(target) = target else { return false };
    let all = target.colors.iter().flatten().chain(&target.depth).chain(&target.stencil);
    all.into_iter().any(|a| {
        own(&a.texture).is_some_and(|o| std::ptr::eq(o, t)) && (first..first + levels).contains(&a.level)
    })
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
