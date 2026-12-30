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

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;

use self::draw::Vertices;
pub use self::passed::Passed;
use self::pool::Pool;
use self::shader::Shader;
use self::texture::SoftTexture;
use crate::device::tools::Tools;
use crate::device::{
    Blit, Buffer, Clear, Counter, Description, Device, Dispatch, Draw, Fence, Kind, OutOfMemory, Program,
    Raster, Target, Texture,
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
    }
}

struct SoftProgram {
    linked: Arc<Linked>,
    vertices: Option<Vertices>,
    fragment: Option<Shader>,
    compute: Option<Shader>,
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
        Ok(Arc::new(SoftTexture::new(description)?))
    }

    fn program(&self, linked: Arc<Linked>) -> Result<Arc<dyn Program>, String> {
        let make = |stage| {
            linked
                .shader(stage)
                .map(|_| Shader::new(&lower(&linked, stage, &Options::default())?, self.interpret))
                .transpose()
        };
        let vertices = linked.shader(Stage::Vertex).map(|_| Vertices::new(&linked, self.interpret));
        let (fragment, compute) = (make(Stage::Fragment)?, make(Stage::Compute)?);
        Ok(Arc::new(SoftProgram {
            linked: linked.clone(),
            vertices: vertices.transpose()?,
            fragment,
            compute,
        }))
    }

    fn clear(&self, target: &Target, clear: &Clear) {
        let _work = self.work.lock();
        clear::clear(target, clear);
    }

    fn draw(&self, d: &Draw<'_>) -> Result<(), String> {
        let _work = self.work.lock();
        let own = program(d.resources.program)?;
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
        let own = program(d.resources.program)?;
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
}
