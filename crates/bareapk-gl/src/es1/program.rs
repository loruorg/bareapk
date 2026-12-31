//! Makes the program for a draw, and gives it the numbers of the settings.

use std::sync::Arc;

use super::text::{self, Key};
use super::{Fixed, LIGHTS, UNITS};
use crate::api::{Gl, Stop};
use crate::context::Context;
use crate::context::program::{Executable, next_number};
use crate::device::{Topology, Vertices};
use crate::gl;
use crate::glsl::link::Wishes;
use crate::glsl::types::Scalar;
use crate::glsl::{Stage, compile};
use crate::pixels::format::Base;

/// Writes numbers into the bytes of the uniforms.
struct Numbers<'a> {
    executable: &'a Executable,
    bytes: Vec<u8>,
}

impl Numbers<'_> {
    /// `list` has the elements of an array, or one.
    fn set<const N: usize>(&mut self, name: &str, list: &[[f32; N]]) {
        let Some(u) = self.executable.linked.uniforms.iter().find(|u| u.plain_name() == name) else { return };
        for (i, value) in list.iter().enumerate().take(u.count as usize) {
            let start = u.offset as usize + i * u.array_stride as usize;
            let bytes: &[u8] = bytemuck::cast_slice(value);
            if let Some(to) = self.bytes.get_mut(start..start + bytes.len()) {
                to.copy_from_slice(bytes);
            }
        }
    }
}

impl Context {
    /// The unit has a texture that version 1.1 uses: one for cubes wins, then one from outside.
    fn fixed_unit(&self, i: usize) -> Option<(super::Environment, Base)> {
        let e = self.es1.as_ref()?.environments[i];
        let (place, cube, external) = if e.cube {
            (1, true, false)
        } else if e.external {
            (4, false, true)
        } else if e.flat {
            (0, false, false)
        } else {
            return None;
        };
        let texture = self.textures.texture(i, place);
        let own = texture.content.lock();
        let state = own.sampling.state;
        // A texture that is not complete turns its unit off.
        if !external {
            own.complete(texture.shape().kind, &state)?;
        } else if own.store.is_none() {
            return None;
        }
        let base = own.level(0, own.base_level).map_or(Base::Rgba, |l| l.internal.base);
        Some((super::Environment { cube, external, flat: !cube && !external, ..e }, base))
    }

    /// The program for the settings of now, with all its uniforms.
    pub(crate) fn fixed_executable(&mut self, topology: Topology) -> Gl<Arc<Executable>> {
        let units: [_; UNITS] = std::array::from_fn(|i| self.fixed_unit(i));
        let size_array = self.vertices.current().attributes[super::POINT_SIZE].enabled;
        let Some(f) = self.es1.as_deref() else { return Err(Stop::Error(gl::INVALID_OPERATION)) };
        let points = topology == Topology::Points;
        let lights = f.lighting.then(|| (0..LIGHTS).map(|i| u8::from(f.lights[i].on) << i).sum());
        let key = Key {
            lights,
            two_sides: f.lighting && f.two_sides && !points,
            color_material: f.color_material,
            normalize: f.normalize || f.rescale,
            flat: f.flat,
            fog: f.fog.on.then_some(f.fog.mode),
            alpha: f.alpha_test.then_some(f.alpha_function),
            units,
            points,
            round_points: f.point.smooth && !f.point.sprite,
            planes: f.planes_on,
        };
        let known = f.programs.get(&key).cloned();
        let point_size = f.point.size;
        let executable = match known {
            Some(known) => known,
            None => {
                let made = Arc::new(self.fixed_program(&key)?);
                if let Some(f) = self.es1.as_deref_mut() {
                    f.programs.insert(key, made.clone());
                }
                made
            }
        };
        if !size_array {
            let bits = [point_size, 0.0, 0.0, 1.0].map(f32::to_bits);
            self.vertices.constants[super::POINT_SIZE].bits = bits;
        }
        if let Some(f) = self.es1.as_deref() {
            f.write_numbers(&executable);
        }
        Ok(executable)
    }

    fn fixed_program(&mut self, key: &Key) -> Gl<Executable> {
        let made = [(text::vertex(key), Stage::Vertex), (text::fragment(key), Stage::Fragment)]
            .into_iter()
            .map(|(text, stage)| compile(&text, stage, 300).map(Arc::new).map_err(|e| e.to_string()))
            .collect::<Result<Vec<_>, _>>()
            .and_then(|shaders| self.make_executable(shaders, &Wishes::default(), true, false));
        match made {
            Ok(made) => {
                // The sampler of a unit has the number of the unit.
                let mut values = made.values.lock();
                for u in &made.linked.uniforms {
                    let unit = u.name.strip_prefix("map").and_then(|n| n.parse().ok());
                    if let (Some(unit), Some(own)) = (unit, values.units.get_mut(u.slot as usize)) {
                        *own = unit;
                    }
                }
                drop(values);
                Ok(made)
            }
            Err(e) => {
                self.tell(format!("the settings of version 1.1 made no program: {e}"));
                Err(Stop::Error(gl::OUT_OF_MEMORY))
            }
        }
    }

    /// `glDrawTex...OES`: a rectangle of the window, with a part of each texture.
    pub(crate) fn draw_texture(&mut self, [x, y, z, w, h]: [f32; 5]) -> Gl<()> {
        if w <= 0.0 || h <= 0.0 {
            return Err(Stop::Error(gl::INVALID_VALUE));
        }
        let view = self.state.viewport;
        let place = |v: f32, start: i32, size: i32| (v - start as f32) / size.max(1) as f32 * 2.0 - 1.0;
        let (left, right) = (place(x, view.x, view.width), place(x + w, view.x, view.width));
        let (low, high) = (place(y, view.y, view.height), place(y + h, view.y, view.height));
        let z = z.clamp(0.0, 1.0) * 2.0 - 1.0;
        let positions: [[f32; 4]; 4] =
            [[left, low, z, 1.0], [right, low, z, 1.0], [left, high, z, 1.0], [right, high, z, 1.0]];
        let mut coordinates = [[[0.0f32, 0.0, 0.0, 1.0]; 4]; UNITS];
        for (i, corners) in coordinates.iter_mut().enumerate() {
            let texture = self.textures.texture(i, 0);
            let own = texture.content.lock();
            let Some(level) = own.level(0, 0) else { continue };
            let [cx, cy, cw, ch] = own.crop.map(|v| v as f32);
            let (width, height) = (level.size[0] as f32, level.size[1] as f32);
            for (n, corner) in corners.iter_mut().enumerate() {
                let (right, high) = ((n & 1) as f32, (n >> 1) as f32);
                (corner[0], corner[1]) = ((cx + right * cw) / width, (cy + high * ch) / height);
            }
        }
        let Some(f) = self.es1.as_deref_mut() else { return Err(Stop::Error(gl::INVALID_OPERATION)) };
        // Matrices, lights and planes do not count for this rectangle.
        let identity = super::matrix::Matrix::IDENTITY;
        let saved = (
            f.model.clone(),
            f.projection.clone(),
            f.textures.clone(),
            std::mem::take(&mut f.lighting),
            std::mem::take(&mut f.planes_on),
        );
        f.model.set(identity);
        f.projection.set(identity);
        f.textures.iter_mut().for_each(|t| t.set(identity));
        let done = self.draw_corners(&positions, &coordinates);
        if let Some(f) = self.es1.as_deref_mut() {
            (f.model, f.projection, f.textures, f.lighting, f.planes_on) = saved;
        }
        done
    }

    fn draw_corners(&mut self, positions: &[[f32; 4]; 4], coordinates: &[[[f32; 4]; 4]; UNITS]) -> Gl<()> {
        use crate::device::{Attribute, Draw, Element, Number, Resources, Source};
        let target = self.draw_target()?;
        let executable = self.fixed_executable(Topology::TriangleStrip)?;
        let Some(program) = executable.program.clone() else { return Ok(()) };
        let lists = self.lists(&executable);
        let element = Element { number: Number::F32, count: 4, normalized: false, integer: false };
        let list =
            |bytes| Some(Attribute { source: Source::Memory(bytes, 0), element, stride: 16, divisor: 0 });
        let mut attributes = vec![None; crate::limits::VERTEX_ATTRIBS];
        for (i, constant) in self.vertices.constants.iter().enumerate() {
            let source = Source::Constant(constant.bits);
            attributes[i] = Some(Attribute { source, element, stride: 0, divisor: 0 });
        }
        attributes[super::POSITION] = list(bytemuck::cast_slice(positions));
        for (i, corners) in coordinates.iter().enumerate() {
            attributes[super::TEXTURE + i] = list(bytemuck::cast_slice(corners));
        }
        let (uniforms, uniforms_number) = {
            let values = executable.values.lock();
            (values.bytes.clone(), values.number)
        };
        let mut raster = self.state.raster.clone();
        raster.cull = None;
        let counter = self.running_counter();
        let s = &self.state;
        let draw = Draw {
            target: &target,
            resources: Resources {
                program: &program,
                uniforms: &uniforms,
                uniforms_number,
                blocks: &[],
                storage: &[],
                counters: &[],
                samplers: &lists.samplers,
                images: &[],
            },
            attributes: &attributes,
            topology: Topology::TriangleStrip,
            vertices: Vertices::Plain { first: 0, count: 4 },
            restart: false,
            instances: 1,
            raster: &raster,
            viewport: s.viewport,
            depth_range: s.depth_range,
            scissor: self.drawn_area(&target),
            blend_color: s.blend_color,
            stencil_reference: s.stencil_reference.map(|v| v as u8),
            line_width: 1.0,
            layer: None,
            capture: None,
            made: None,
            counter: counter.as_ref(),
        };
        if let Err(text) = self.device.draw(&draw) {
            self.tell(format!("a draw failed: {text}"));
        }
        Ok(())
    }

    /// The value of an attribute without an array.
    pub(crate) fn fixed_value(&mut self, location: usize, value: [f32; 4]) {
        let own = &mut self.vertices.constants[location];
        (own.scalar, own.bits) = (Scalar::Float, value.map(f32::to_bits));
    }
}

impl Fixed {
    fn write_numbers(&self, executable: &Executable) {
        let mut values = executable.values.lock();
        let mut n = Numbers { executable, bytes: values.bytes.clone() };
        n.set("projection", &[self.projection.top().0]);
        n.set("model", &[self.model.top().0]);
        let matrices: [_; UNITS] = std::array::from_fn(|i| self.textures[i].top().0);
        n.set("texture_matrix", &matrices);
        n.set("environment", &self.environment_colors);
        if self.lighting {
            n.set("normals", &self.model.top().normal());
            let m = &self.material;
            n.set("scene", &[self.scene_ambient]);
            n.set("emission", &[m.emission]);
            n.set("ambient", &[m.ambient]);
            n.set("diffuse", &[m.diffuse]);
            n.set("specular", &[m.specular]);
            n.set("shininess", &[[m.shininess]]);
            n.set("light_ambient", &self.lights.map(|l| l.ambient));
            n.set("light_diffuse", &self.lights.map(|l| l.diffuse));
            n.set("light_specular", &self.lights.map(|l| l.specular));
            n.set("light_position", &self.lights.map(|l| l.position));
            n.set(
                "light_direction",
                &self.lights.map(|l| [l.direction[0], l.direction[1], l.direction[2], l.exponent]),
            );
            n.set(
                "light_attenuation",
                &self.lights.map(|l| {
                    let [a, b, c] = l.attenuation;
                    [a, b, c, if l.cutoff >= 180.0 { -1.0 } else { l.cutoff.to_radians().cos() }]
                }),
            );
        }
        let p = &self.point;
        n.set("point", &[[p.least, p.most, p.fade, 0.0]]);
        let [a, b, c] = p.attenuation;
        n.set("point_attenuation", &[[a, b, c, 0.0]]);
        n.set("planes", &self.planes);
        n.set("fog", &[[self.fog.density, self.fog.start, self.fog.end, 0.0]]);
        n.set("fog_color", &[self.fog.color]);
        n.set("reference", &[[self.alpha_reference]]);
        if n.bytes != values.bytes {
            values.bytes = n.bytes;
            values.number = next_number();
        }
    }
}
