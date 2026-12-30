//! OpenGL ES without a graphics card: everything runs on the threads of the processor, while the app calls.

mod bind;
mod clear;
mod compute;
mod draw;
mod flat;
mod passed;
mod pool;
mod raster;
mod rows;
mod sample;
mod shader;
mod stages;
mod texture;
mod vertex;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use parking_lot::Mutex;

use self::draw::Vertices;
pub use self::passed::Passed;
use self::pool::Pool;
use self::shader::Shader;
use self::texture::{SoftTexture, own};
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
    interpret: bool,
    /// Pictures that somebody can draw into. They are the large ones, and apps give them up.
    targets: Mutex<Vec<Weak<SoftTexture>>>,
}

/// How the back end works.
#[derive(Clone, Copy, Default, Debug)]
pub struct Settings {
    /// None for as many as the processor has.
    pub threads: Option<usize>,
    /// Shaders are not compiled. This is for processors without a compiler, and for tests.
    pub interpret: bool,
}

pub fn open(settings: Settings) -> Soft {
    let all = std::thread::available_parallelism().map_or(1, |n| n.get());
    Soft {
        pool: Pool::new(settings.threads.unwrap_or(all).clamp(1, MOST_THREADS)),
        work: Mutex::new(()),
        tools: Tools::default(),
        interpret: settings.interpret,
        targets: Mutex::default(),
    }
}

struct SoftProgram {
    linked: Arc<Linked>,
    interpret: bool,
    /// They are made by the first draw, because apps link many programs that they never use.
    shaders: OnceLock<Result<Shaders, String>>,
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
                .map(|_| Shader::new(&lower(linked, stage, &Options::default())?, self.interpret))
                .transpose()
        };
        let vertices = linked.shader(Stage::Vertex).map(|_| Vertices::new(linked, self.interpret));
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

fn program(p: &Arc<dyn Program>) -> Result<&SoftProgram, String> {
    let any: &dyn std::any::Any = p.as_ref();
    any.downcast_ref().ok_or_else(|| "the program belongs to another back end".into())
}

#[derive(Default)]
struct SoftCounter(AtomicU64);

impl Counter for SoftCounter {
    fn result(&self, _wait: bool) -> Option<u64> {
        Some(self.0.load(Ordering::Relaxed))
    }
}

/// Writes the outputs of vertices into buffers, for a back end that cannot do it.
pub struct Captures(Vertices);

impl Captures {
    pub fn new(linked: &Linked) -> Result<Self, String> {
        Ok(Self(Vertices::new(linked, false)?))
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
        if made.description().target {
            let mut all = self.targets.lock();
            all.retain(|t| t.strong_count() > 0);
            all.push(Arc::downgrade(&made));
        }
        Ok(made)
    }

    fn program(&self, linked: Arc<Linked>) -> Result<Arc<dyn Program>, String> {
        Ok(Arc::new(SoftProgram { linked, interpret: self.interpret, shaders: OnceLock::new() }))
    }

    fn clear(&self, target: &Target, clear: &Clear) {
        let _work = self.work.lock();
        clear::clear(target, clear);
    }

    fn draw(&self, d: &Draw<'_>) -> Result<(), String> {
        let _work = self.work.lock();
        let own = program(d.resources.program)?.shaders()?;
        let shaders = draw::Shaders {
            vertices: own.vertices.as_ref().ok_or("the program has no vertex shader")?,
            fragment: own.fragment.as_ref(),
        };
        let passed = draw::draw(&self.pool, d, &shaders, d.counter.is_some())?;
        let any = d.counter.map(|c| -> &dyn std::any::Any { c.as_ref() });
        if let Some(counter) = any.and_then(|c| c.downcast_ref::<SoftCounter>()) {
            counter.0.fetch_add(passed, Ordering::Relaxed);
        }
        Ok(())
    }

    fn dispatch(&self, d: &Dispatch<'_>) -> Result<(), String> {
        let _work = self.work.lock();
        let own = program(d.resources.program)?.shaders()?;
        compute::dispatch(&self.pool, d, own.compute.as_ref().ok_or("the program has no compute shader")?);
        Ok(())
    }

    fn blit(&self, blit: &Blit<'_>) {
        if !clear::copy(blit) {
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

    fn flush(&self) {}

    fn finish(&self) {}

    fn discard(&self, target: &Target, colors: u8, depth: bool, stencil: bool) {
        let whole = |a: &Attachment| {
            let own = own(&a.texture)?;
            (own.description().levels <= 1 && own.description().depth <= 1).then_some(own)
        };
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
        let all: Vec<_> = self.targets.lock().iter().filter_map(Weak::upgrade).collect();
        all.iter().for_each(|t| t.rest());
    }
}
