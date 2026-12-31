//! OpenGL ES without a graphics card: everything runs on the threads of the processor, while the app calls.

mod bind;
mod clear;
mod clock;
mod compute;
mod draw;
mod flat;
mod passed;
mod pool;
mod raster;
mod rows;
mod sample;
mod samples;
mod shader;
mod stages;
mod texture;
mod vertex;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use self::draw::Vertices;
pub use self::passed::Passed;
use self::pool::Pool;
pub use self::shader::Compile;
use self::shader::Shader;
use self::texture::{SoftTexture, own, tick};
pub use self::texture::{copy_of, moved as moved_texture};
use crate::device::tools::Tools;
use crate::device::{
    Attachment, Blit, Buffer, Clear, Counter, Description, Device, Dispatch, Draw, Fence, Kind, OutOfMemory,
    Program, Raster, Target, Texture,
};
use crate::glsl::Stage;
use crate::glsl::link::Linked;
use crate::glsl::lower::{Options, lower};
use crate::pixels::format::Compressed;

/// More threads than this do not make a picture earlier.
const MOST_THREADS: usize = 16;

/// The back end for processors.
pub struct Soft {
    pool: Pool,
    /// Held by each draw, so that two contexts never wait for the pictures of each other.
    work: Mutex<()>,
    tools: Tools,
    compile: Compile,
    pictures: Mutex<Pictures>,
    /// Nanoseconds that the threads of callers have worked here.
    spent: AtomicU64,
    /// Nanoseconds that callers have waited for this. It is more than `spent` when other programs need the processor too.
    busy: AtomicU64,
}

/// All pictures that somebody still has, and some that are gone.
#[derive(Default)]
struct Pictures {
    all: Vec<Weak<SoftTexture>>,
    /// The number of names from which on it is time to look for those that are gone.
    most: usize,
}

impl Pictures {
    fn add(&mut self, new: &Arc<SoftTexture>) {
        if self.all.len() >= self.most {
            self.all.retain(|t| t.strong_count() > 0);
            self.most = (self.all.len() * 2).max(64);
        }
        self.all.push(Arc::downgrade(new));
    }
}

/// Counts the work of its thread until it goes.
struct Clock<'a>(&'a Soft, Duration, Instant);

impl Drop for Clock<'_> {
    fn drop(&mut self) {
        let add = |to: &AtomicU64, time: Duration| to.fetch_add(time.as_nanos() as u64, Ordering::Relaxed);
        add(&self.0.spent, clock::own() - self.1);
        add(&self.0.busy, self.2.elapsed());
    }
}

/// How the back end works.
#[derive(Clone, Copy, Default, Debug)]
pub struct Settings {
    /// None for as many as the processor has.
    pub threads: Option<usize>,
    pub compile: Compile,
}

pub fn open(settings: Settings) -> Soft {
    let all = std::thread::available_parallelism().map_or(1, |n| n.get());
    Soft {
        pool: Pool::new(settings.threads.unwrap_or(all).clamp(1, MOST_THREADS)),
        work: Mutex::new(()),
        tools: Tools::default(),
        compile: settings.compile,
        pictures: Mutex::default(),
        spent: AtomicU64::new(0),
        busy: AtomicU64::new(0),
    }
}

impl Soft {
    fn clock(&self) -> Clock<'_> {
        Clock(self, clock::own(), Instant::now())
    }

    /// The time of all processors that drawing has needed until now.
    pub fn spent(&self) -> Duration {
        Duration::from_nanos(self.spent.load(Ordering::Relaxed)) + self.pool.spent()
    }

    /// How long callers have waited for drawing until now.
    pub fn busy(&self) -> Duration {
        Duration::from_nanos(self.busy.load(Ordering::Relaxed))
    }

    fn pictures(&self) -> Vec<Arc<SoftTexture>> {
        self.pictures.lock().all.iter().filter_map(Weak::upgrade).collect()
    }

    /// Whether [`Soft::move_to`] would lose nothing now.
    pub fn can_move(&self) -> bool {
        self.pictures().iter().all(|t| t.can_move())
    }

    /// Gives all pictures to another back end. It can use everything that this one has made from then on. An error leaves
    /// all things as they were. Nobody may draw during this.
    pub fn move_to(&self, other: &dyn Device) -> Result<(), OutOfMemory> {
        let all = self.pictures();
        let new = all.iter().map(|t| other.texture(t.description().clone()));
        let new = new.collect::<Result<Vec<_>, _>>()?;
        all.iter().zip(new).for_each(|(t, new)| t.move_to(new));
        Ok(())
    }
}

struct SoftProgram {
    linked: Arc<Linked>,
    compile: Compile,
    /// They are made by the first draw, because apps link many programs that they never use.
    shaders: OnceLock<Result<Shaders, String>>,
    /// The same program in another back end.
    moved: OnceLock<Arc<dyn Program>>,
}

struct Shaders {
    vertices: Option<Vertices>,
    fragment: Option<Shader>,
    compute: Option<Shader>,
}

impl SoftProgram {
    fn shaders(&self) -> Result<&Shaders, String> {
        self.shaders.get_or_init(|| self.make()).as_ref().map_err(String::clone)
    }

    fn make(&self) -> Result<Shaders, String> {
        let linked = &self.linked;
        let make = |stage| {
            linked
                .shader(stage)
                .map(|_| Shader::new(&lower(linked, stage, &Options::default())?, self.compile))
                .transpose()
        };
        let vertices = linked.shader(Stage::Vertex).map(|_| Vertices::new(linked, self.compile));
        let (vertices, fragment) = (vertices.transpose()?, make(Stage::Fragment)?);
        let made = Shaders { vertices, fragment, compute: make(Stage::Compute)? };
        linked.forget_code();
        Ok(made)
    }
}

impl Program for SoftProgram {
    fn linked(&self) -> &Arc<Linked> {
        &self.linked
    }
}

fn own_program(p: &Arc<dyn Program>) -> Option<&SoftProgram> {
    let any: &dyn std::any::Any = p.as_ref();
    any.downcast_ref()
}

fn program(p: &Arc<dyn Program>) -> Result<&SoftProgram, String> {
    let p = moved_program(p).unwrap_or(p);
    own_program(p).ok_or_else(|| "the program belongs to another back end".into())
}

/// The program that stands for one of this back end after a move.
pub fn moved_program(p: &Arc<dyn Program>) -> Option<&Arc<dyn Program>> {
    own_program(p)?.moved.get()
}

/// Makes a program for another back end out of one of this back end, if it is one.
pub fn move_program(p: &Arc<dyn Program>, other: &dyn Device) -> Result<(), String> {
    if let Some(own) = own_program(p).filter(|own| own.moved.get().is_none()) {
        let _ = own.moved.set(other.program(own.linked.clone())?);
    }
    Ok(())
}

#[derive(Default)]
struct SoftCounter {
    count: AtomicU64,
    /// Counts what another back end draws.
    moved: OnceLock<Arc<dyn Counter>>,
}

impl Counter for SoftCounter {
    fn result(&self, wait: bool) -> Option<u64> {
        let more = self.moved.get().map_or(Some(0), |c| c.result(wait))?;
        Some(self.count.load(Ordering::Relaxed) + more)
    }
}

fn own_counter(c: &Arc<dyn Counter>) -> Option<&SoftCounter> {
    let any: &dyn std::any::Any = c.as_ref();
    any.downcast_ref()
}

/// The counter that goes on for one of this back end after a move.
pub fn moved_counter(c: &Arc<dyn Counter>) -> Option<&Arc<dyn Counter>> {
    own_counter(c)?.moved.get()
}

/// Lets a counter of another back end go on for one of this back end, if it is one.
pub fn move_counter(c: &Arc<dyn Counter>, other: &dyn Device) {
    if let Some(own) = own_counter(c) {
        own.moved.get_or_init(|| other.counter());
    }
}

/// Writes the outputs of vertices into buffers, for a back end that cannot do it.
pub struct Captures(Vertices);

impl Captures {
    pub fn new(linked: &Linked) -> Result<Self, String> {
        Ok(Self(Vertices::new(linked, Compile::WhenWorth)?))
    }

    /// Does what a draw says about its capture, and nothing else. The bytes of its buffers have to be up to date.
    pub fn run(&self, d: &Draw<'_>) -> Result<(), String> {
        let raster = Raster { discard: true, ..Raster::default() };
        let shaders = draw::Shaders { vertices: &self.0, fragment: None };
        let draw = Draw { raster: &raster, counter: None, ..d.clone() };
        draw::draw(&Pool::new(1), &draw, &shaders, false).map(|_| ())
    }
}

/// All work is done when a call returns.
struct Done;

impl Fence for Done {
    fn wait(&self, _nanos: u64) -> bool {
        true
    }
}

impl Device for Soft {
    fn name(&self) -> String {
        format!("BareAPK (processor, {} threads)", self.pool.threads())
    }

    fn keeps(&self, _format: Compressed, _kind: Kind) -> bool {
        false
    }

    fn texture(&self, description: Description) -> Result<Arc<dyn Texture>, OutOfMemory> {
        let made = Arc::new(SoftTexture::new(description)?);
        self.pictures.lock().add(&made);
        Ok(made)
    }

    fn program(&self, linked: Arc<Linked>) -> Result<Arc<dyn Program>, String> {
        let (shaders, moved) = (OnceLock::new(), OnceLock::new());
        Ok(Arc::new(SoftProgram { linked, compile: self.compile, shaders, moved }))
    }

    fn clear(&self, target: &Target, clear: &Clear) {
        let _clock = self.clock();
        let _work = self.work.lock();
        clear::clear(&self.pool, target, clear);
    }

    fn draw(&self, d: &Draw<'_>) -> Result<(), String> {
        let _clock = self.clock();
        let _work = self.work.lock();
        let own = program(d.resources.program)?.shaders()?;
        let shaders = draw::Shaders {
            vertices: own.vertices.as_ref().ok_or("the program has no vertex shader")?,
            fragment: own.fragment.as_ref(),
        };
        let passed = draw::draw(&self.pool, d, &shaders, d.counter.is_some())?;
        if let Some(counter) = d.counter.and_then(|c| own_counter(moved_counter(c).unwrap_or(c))) {
            counter.count.fetch_add(passed, Ordering::Relaxed);
        }
        Ok(())
    }

    fn dispatch(&self, d: &Dispatch<'_>) -> Result<(), String> {
        let _clock = self.clock();
        let _work = self.work.lock();
        let own = program(d.resources.program)?.shaders()?;
        compute::dispatch(&self.pool, d, own.compute.as_ref().ok_or("the program has no compute shader")?);
        Ok(())
    }

    fn blit(&self, blit: &Blit<'_>) {
        let (start, at) = (clock::own(), Instant::now());
        let done = {
            let _work = self.work.lock();
            clear::copy(&self.pool, blit)
        };
        if done {
            drop(Clock(self, start, at));
        } else {
            // This draws, and draws count their time.
            self.tools.blit(self, blit);
        }
    }

    fn counter(&self) -> Arc<dyn Counter> {
        Arc::new(SoftCounter::default())
    }

    fn fetch(&self, _buffer: &Arc<Buffer>) {}

    fn fence(&self) -> Arc<dyn Fence> {
        Arc::new(Done)
    }

    fn flush(&self) {
        /// Bytes for one moment, so that no frame waits long.
        const MOST: usize = 1 << 22;
        if tick() {
            let mut seen = 0;
            for picture in self.pictures() {
                seen += picture.rest_if_idle();
                if seen > MOST {
                    break;
                }
            }
        }
    }

    fn finish(&self) {}

    fn discard(&self, target: &Target, colors: u8, depth: bool, stencil: bool) {
        fn whole(a: &Attachment) -> Option<&SoftTexture> {
            let own = own(&a.texture)?;
            (own.description().levels <= 1 && own.description().depth <= 1).then_some(own)
        }
        let colors = target.colors.iter().enumerate().filter(|(i, _)| colors >> i & 1 != 0);
        colors.filter_map(|(_, a)| whole(a.as_ref()?)).for_each(SoftTexture::give_up);
        // Depth and stencil can share a picture, and it goes only when neither is needed.
        let is_both = |a: &Attachment| a.texture.description().format.has_stencil();
        if let Some(a) = target.depth.as_ref().filter(|a| depth && (stencil || !is_both(a))) {
            whole(a).into_iter().for_each(SoftTexture::give_up);
        }
        if let Some(a) =
            target.stencil.as_ref().filter(|a| stencil && !a.texture.description().format.has_depth())
        {
            whole(a).into_iter().for_each(SoftTexture::give_up);
        }
    }

    fn rest(&self) {
        self.pool.rest();
        self.pictures().iter().for_each(|t| t.rest());
    }
}
