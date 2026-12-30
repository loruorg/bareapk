//! Questions whether something is visible.

use std::sync::Arc;

use parking_lot::Mutex;

use super::Gpu;
use super::work::QUESTIONS;
use crate::device::Counter;

/// One question of the app. Several passes can answer it.
pub struct CardCounter {
    gpu: Arc<Gpu>,
    /// Answers that are on the way, with the places in them.
    parts: Mutex<Vec<(Arc<Answers>, u32)>>,
}

/// The answers of one batch.
pub struct Answers {
    buffer: wgpu::Buffer,
    state: Mutex<State>,
}

enum State {
    /// The batch has not started.
    Collecting,
    Waiting,
    Ready(Vec<u64>),
    Lost,
}

#[derive(Default)]
pub struct Counters {
    running: Option<Arc<CardCounter>>,
    set: Option<wgpu::QuerySet>,
    /// Questions in this batch.
    used: u32,
    answers: Option<Arc<Answers>>,
}

impl Counters {
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub fn start(&mut self, counter: Arc<CardCounter>) {
        self.running = Some(counter);
    }

    pub fn stop(&mut self) {
        self.running = None;
    }

    pub fn set(&mut self, gpu: &Gpu) -> wgpu::QuerySet {
        let make = || {
            gpu.card.device.create_query_set(&wgpu::QuerySetDescriptor {
                label: None,
                ty: wgpu::QueryType::Occlusion,
                count: QUESTIONS,
            })
        };
        self.set.get_or_insert_with(make).clone()
    }

    /// A place for the next answer. None when the batch has too many.
    pub fn next_question(&mut self) -> Option<u32> {
        let counter = self.running.as_ref()?;
        if self.used >= QUESTIONS {
            return None;
        }
        let answers = self.answers.get_or_insert_with(|| {
            let buffer = counter.gpu.card.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(QUESTIONS) * 8,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            Arc::new(Answers { buffer, state: Mutex::new(State::Collecting) })
        });
        let index = self.used;
        counter.parts.lock().push((answers.clone(), index));
        self.used += 1;
        Some(index)
    }

    /// Copies the answers at the end of a batch.
    pub fn resolve(&mut self, gpu: &Gpu, encoder: &mut Option<wgpu::CommandEncoder>) {
        let (Some(answers), Some(set), Some(encoder)) = (&self.answers, &self.set, encoder) else { return };
        let size = u64::from(self.used) * 8;
        let between = gpu.card.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(QUESTIONS) * 8,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        encoder.resolve_query_set(set, 0..self.used, &between, 0);
        encoder.copy_buffer_to_buffer(&between, 0, &answers.buffer, 0, size);
    }

    /// Asks for the answers of the batch that has started.
    pub fn map(&mut self) {
        let Some(answers) = self.answers.take() else { return };
        let size = u64::from(self.used) * 8;
        self.used = 0;
        *answers.state.lock() = State::Waiting;
        let own = answers.clone();
        answers.buffer.map_async(wgpu::MapMode::Read, 0..size, move |done| {
            let read = done.ok().and_then(|()| {
                let view = own.buffer.get_mapped_range(0..size).ok()?;
                Some(view.as_chunks::<8>().0.iter().map(|b| u64::from_le_bytes(*b)).collect())
            });
            *own.state.lock() = read.map_or(State::Lost, State::Ready);
            own.buffer.unmap();
        });
    }
}

impl CardCounter {
    pub fn new(gpu: Arc<Gpu>) -> Self {
        Self { gpu, parts: Mutex::default() }
    }
}

impl Counter for CardCounter {
    fn result(&self, wait: bool) -> Option<u64> {
        let parts = self.parts.lock().clone();
        let is_open = |s: &State| matches!(s, State::Collecting);
        if parts.iter().any(|(a, _)| is_open(&a.state.lock())) {
            self.gpu.send();
        }
        let is_late = |(a, _): &(Arc<Answers>, u32)| matches!(*a.state.lock(), State::Waiting);
        if parts.iter().any(is_late) {
            let poll = if wait { wgpu::PollType::wait_indefinitely() } else { wgpu::PollType::Poll };
            let _ = self.gpu.card.device.poll(poll);
        }
        let mut sum = 0;
        for (answers, index) in &parts {
            match &*answers.state.lock() {
                State::Ready(list) => sum += list.get(*index as usize).copied().unwrap_or(0),
                State::Lost => {}
                _ => return None,
            }
        }
        Some(sum)
    }
}
