//! Commands for the card in the order in which the app gives them.
//!
//! They are collected in one encoder and start together. Data that changes between two draws of a batch goes into a
//! [`Stream`], because a direct write would reach the card before the whole batch.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::Gpu;
pub use super::stream::{Place, Stream};
use crate::device::{Counter, Rect, Target};

/// What a pass has set, so that nothing is set twice.
#[derive(Default)]
pub struct Set {
    pub pipeline: u64,
    pub groups: [u64; 3],
    pub offsets: [u32; 2],
    pub vertices: [(u64, u64); 16],
    pub indices: (u64, u64, bool),
    pub viewport: Option<([i32; 4], [u32; 2])>,
    pub scissor: Option<Rect>,
    pub blend: Option<[u32; 4]>,
    pub stencil: Option<u32>,
}

/// A pass that is open.
pub struct Pass {
    pub pass: wgpu::RenderPass<'static>,
    /// The target that it draws into.
    pub target: u64,
    deep: Deep,
    pub set: Set,
    /// The address of the counter that counts now.
    counting: Option<usize>,
    has_questions: bool,
}

/// What a draw or a pass does with the depth and the stencil of its target.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Deep {
    /// It has none of them.
    Apart,
    /// The shader reads them as a picture, so they stay as they are. A test is possible.
    Read,
    /// It only tests them.
    Test,
    Change,
}

impl Deep {
    /// Whether a draw with the wish `other` can be in this pass.
    fn fits(self, other: Self) -> bool {
        self == other || (other == Self::Test && self != Self::Apart)
    }
}

/// Values for the start of a pass.
#[derive(Default, Clone)]
pub struct Start {
    pub colors: [Option<wgpu::Color>; 8],
    pub depth: Option<f32>,
    pub stencil: Option<u32>,
}

/// How many questions a batch can have.
pub const QUESTIONS: u32 = 1024;

#[derive(Default)]
pub struct Work {
    /// The number of the batch that is collected now.
    pub batch: u64,
    pub encoder: Option<wgpu::CommandEncoder>,
    pub pass: Option<Pass>,
    pub stream: Stream,
    /// Batches that the card has, with their marks.
    pub sent: HashMap<u64, Option<wgpu::SubmissionIndex>>,
    pub counters: super::counter::Counters,
    pub groups: super::bind::Groups,
    /// Commands in the batch, to start a long one early.
    pub weight: u32,
    /// Errors of the card that are known here.
    faults: u64,
    /// Batches that still have one draw each, because the card has refused one a short time ago.
    careful: u32,
}

/// Batches with one draw each after an error. An app that draws the same again has it in each frame.
const CAREFUL: u32 = 2000;

impl Work {
    pub fn new() -> Self {
        Self { batch: 1, ..Self::default() }
    }

    pub fn encoder(&mut self, gpu: &Gpu) -> &mut wgpu::CommandEncoder {
        self.end_pass();
        self.encoder.get_or_insert_with(|| {
            gpu.card.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None })
        })
    }

    pub fn end_pass(&mut self) {
        if let Some(mut pass) = self.pass.take()
            && pass.counting.is_some()
        {
            pass.pass.end_occlusion_query();
        }
    }

    /// Opens a pass for a target, or goes on with the one that is open. `start` clears pictures first, and `counter` counts
    /// what is drawn next. `deep` says what it needs of the depth and the stencil of the target.
    pub fn pass(
        &mut self,
        gpu: &Gpu,
        target: &Target,
        start: Option<&Start>,
        counter: Option<&Arc<dyn Counter>>,
        deep: Deep,
    ) -> Option<&mut Pass> {
        let asks = counter.is_some();
        let same = start.is_none()
            && self.pass.as_ref().is_some_and(|p| {
                p.target == target.number && p.deep.fits(deep) && (p.has_questions || !asks)
            });
        if !same {
            self.end_pass();
            self.open(gpu, target, start.cloned().unwrap_or_default(), asks, deep)?;
        }
        let pass = self.pass.as_mut()?;
        let wanted = counter.map(|c| Arc::as_ptr(c).cast::<()>() as usize);
        if pass.counting != wanted {
            if pass.counting.take().is_some() {
                pass.pass.end_occlusion_query();
            }
            if let Some(index) = counter.and_then(|c| self.counters.next_question(c)) {
                pass.pass.begin_occlusion_query(index);
                pass.counting = wanted;
            }
        }
        Some(pass)
    }

    fn open(&mut self, gpu: &Gpu, target: &Target, start: Start, asks: bool, deep: Deep) -> Option<()> {
        let batch = self.batch;
        let view = |a: &crate::device::Attachment| {
            let t = super::texture::own(&a.texture)?;
            t.used.store(batch, Ordering::Relaxed);
            let is_3d = t.description.kind == crate::device::Kind::D3;
            Some((t.target(a.level, a.layer, a.skip_srgb).view, is_3d.then_some(a.layer)))
        };
        let colors: Vec<_> = target.colors.iter().map(|a| a.as_ref().and_then(view)).collect();
        let last = colors.iter().rposition(Option::is_some).map_or(0, |i| i + 1);
        let attachments: Vec<_> = colors[..last]
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let (view, depth_slice) = c.as_ref()?;
                let load = start.colors[i].map_or(wgpu::LoadOp::Load, wgpu::LoadOp::Clear);
                Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: *depth_slice,
                    resolve_target: None,
                    ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
                })
            })
            .collect();
        let depth = target.deep().filter(|_| deep != Deep::Apart);
        // Only a pass that changes nothing there lets its shaders read the same picture.
        let writes = deep != Deep::Read;
        let depth_view = depth.and_then(view);
        let format = depth.map(|a| a.texture.description().format);
        let depth_attachment = depth_view.as_ref().zip(format).map(|((view, _), format)| {
            let depth_ops = (writes && format.has_depth()).then(|| wgpu::Operations {
                load: start.depth.map_or(wgpu::LoadOp::Load, wgpu::LoadOp::Clear),
                store: wgpu::StoreOp::Store,
            });
            let stencil_ops = (writes && format.has_stencil()).then(|| wgpu::Operations {
                load: start.stencil.map_or(wgpu::LoadOp::Load, wgpu::LoadOp::Clear),
                store: wgpu::StoreOp::Store,
            });
            wgpu::RenderPassDepthStencilAttachment { view, depth_ops, stencil_ops }
        });
        let questions = if asks { Some(self.counters.set(gpu)) } else { None };
        let encoder = self.encoder(gpu);
        let pass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &attachments,
                depth_stencil_attachment: depth_attachment,
                timestamp_writes: None,
                occlusion_query_set: questions.as_ref(),
                multiview_mask: None,
            })
            .forget_lifetime();
        self.weight += 8;
        self.pass = Some(Pass {
            pass,
            target: target.number,
            deep: if deep == Deep::Test { Deep::Change } else { deep },
            set: Set::default(),
            counting: None,
            has_questions: asks,
        });
        Some(())
    }

    /// One wrong command stops its whole batch. So after an error, each draw gets a batch of its own for some time. Then only
    /// the wrong draw is lost, and not the picture.
    pub fn part(&mut self, gpu: &Gpu) {
        if self.careful > 0 {
            self.send(gpu);
        }
    }

    /// Starts the batch. Returns its number, or that of the last one when there is nothing new.
    pub fn send(&mut self, gpu: &Gpu) -> u64 {
        self.end_pass();
        if self.encoder.is_none() {
            return self.batch - 1;
        }
        self.counters.resolve(gpu, &mut self.encoder);
        let Some(encoder) = self.encoder.take() else { return self.batch - 1 };
        self.stream.send(gpu);
        let mark = gpu.card.queue.submit([encoder.finish()]);
        self.stream.sent();
        self.counters.map();
        let number = self.batch;
        self.sent.insert(number, mark);
        self.sent.retain(|n, _| *n + 64 > number);
        self.batch += 1;
        self.weight = 0;
        self.groups.sweep(self.batch);
        let faults = gpu.card.faults.load(Ordering::Relaxed);
        self.careful = if faults == self.faults { self.careful.saturating_sub(1) } else { CAREFUL };
        self.faults = faults;
        // Frees what the card has done.
        let _ = gpu.card.device.poll(wgpu::PollType::Poll);
        number
    }

    /// Waits for a batch. False when the time is over.
    pub fn wait(&self, gpu: &Gpu, batch: u64, limit: Option<std::time::Duration>) -> bool {
        if gpu.is_lost() {
            // Nothing is left that could be done later.
            return true;
        }
        let Some(mark) = self.sent.get(&batch) else { return batch < self.batch };
        let poll = wgpu::PollType::Wait { submission_index: mark.clone(), timeout: limit };
        gpu.card.device.poll(poll).is_ok_and(|s| s.wait_finished())
    }
}
