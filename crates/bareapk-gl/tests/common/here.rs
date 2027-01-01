//! Apps on the back ends of this program.

use std::sync::{Arc, OnceLock};

use bareapk_gl::auto::{Auto, PATIENCE as WORK};
use bareapk_gl::context::{Context, DefaultFramebuffer, Shared};
use bareapk_gl::device::{Attachment, Description, Device, Kind, Target, next_target_number};
use bareapk_gl::format::{Base, Format};
use bareapk_gl::gpu::Gpu;
use bareapk_gl::soft::{Compile, Settings};

use super::page::Painter;
use super::remote::Remote;
use super::{App, Back, watch};

struct Offscreen(Arc<Target>, [u8; 6]);

impl DefaultFramebuffer for Offscreen {
    fn target(&self) -> Option<Arc<Target>> {
        Some(self.0.clone())
    }

    fn bits(&self) -> [u8; 6] {
        self.1
    }
}

/// Moves a device to another one in the middle of the work.
pub(super) struct Mover {
    device: Arc<Auto>,
    /// The calls that need pixels before the first move.
    after: u32,
    /// It comes back after two of them, and goes again after two more.
    returns: bool,
    calls: u32,
}

impl Mover {
    pub fn call(&mut self) {
        let since = self.calls.checked_sub(self.after);
        self.calls += 1;
        match since {
            Some(n) if self.returns && n % 4 == 2 => self.device.leave(),
            Some(n) if !self.returns || n % 4 == 0 => _ = self.device.move_now(),
            _ => {}
        }
    }
}

impl App {
    /// An app with a window of this size, with a depth and a stencil.
    pub fn new(device: Arc<dyn Device>, version: u32, width: u32, height: u32) -> Self {
        let picture = |format, base| {
            let description = Description {
                kind: Kind::D2,
                format,
                width,
                height,
                depth: 1,
                levels: 1,
                samples: 1,
                target: true,
                storage: false,
            };
            let texture = device.texture(description).expect("memory for a picture");
            Attachment { texture, level: 0, layer: 0, layers: 1, base }
        };
        let depth = picture(Format::Depth32Stencil8, Base::DepthStencil);
        let target = Target {
            colors: vec![Some(picture(Format::Rgba8, Base::Rgba))],
            depth: Some(depth.clone()),
            stencil: Some(depth),
            width,
            height,
            samples: 1,
            number: next_target_number(),
        };
        let name = device.name();
        let mut context = Context::new(device, Arc::new(Shared::default()), version);
        let surface: Arc<dyn DefaultFramebuffer> = Arc::new(Offscreen(Arc::new(target), [8, 8, 8, 8, 24, 8]));
        context.attach(Some(surface.clone()), Some(surface));
        Self { back: Back::Here(Box::new(context)), name, size: (width, height), mover: None }
    }

    /// An app whose device changes in the middle of its work.
    fn moving(to: Arc<dyn Device>, version: u32, after: u32, returns: bool) -> Self {
        let soft = bareapk_gl::soft::open(Settings { threads: Some(1), compile: Compile::WhenWorth });
        let device = Arc::new(Auto::new(soft, WORK, Arc::new(move || Some(to.clone()))));
        let mut app = Self::new(device.clone(), version, 64, 48);
        app.name = format!("{}, moved", app.name);
        app.mover = Some(Mover { device, after, returns, calls: 0 });
        app
    }

    /// The same app, but its calls travel before somebody draws.
    fn travelling(self) -> Self {
        let Back::Here(context) = self.back else { return self };
        let painter = Arc::new(Painter::new(*context));
        let remote = Remote::new(painter.clone(), None);
        let name = format!("{}, on the way", self.name);
        Self { back: Back::There(Box::new(remote), painter), name, ..self }
    }
}

/// The graphics card. A program has one device for all of its contexts, also here.
pub fn card() -> Option<&'static Arc<Gpu>> {
    static CARD: OnceLock<Option<Arc<Gpu>>> = OnceLock::new();
    CARD.get_or_init(|| bareapk_gl::gpu::open(std::env::var("BAREAPK_GL").ok().as_deref())).as_ref()
}

/// Says what the card has found wrong when a scene fails. One wrong command stops all of its batch.
struct Report<'a>(&'a Arc<Gpu>);

impl Drop for Report<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("the card says: {:#?}", self.0.take_errors());
        }
    }
}

/// Runs a scene on every back end of this computer.
pub fn everywhere(version: u32, scene: impl Fn(&mut App)) {
    watch();
    for (compile, threads) in [(Compile::Always, 4), (Compile::Never, 1)] {
        let soft = bareapk_gl::soft::open(Settings { threads: Some(threads), compile });
        let mut app = App::new(Arc::new(soft), version, 64, 48);
        eprintln!("on {}, shaders are compiled: {compile:?}", app.name);
        scene(&mut app);
        app.check();
    }
    for (after, returns) in [(0, false), (1, false), (0, true), (1, true)] {
        let to = bareapk_gl::soft::open(Settings { threads: Some(1), compile: Compile::WhenWorth });
        let mut app = App::moving(Arc::new(to), version, after, returns);
        eprintln!("on {} after {after} calls, comes back: {returns}", app.name);
        scene(&mut app);
        app.check();
    }
    // Somebody else has version 3.0 at most.
    if (20..=30).contains(&version) {
        let soft = bareapk_gl::soft::open(Settings { threads: Some(1), compile: Compile::WhenWorth });
        let mut app = App::new(Arc::new(soft), version, 64, 48).travelling();
        eprintln!("on {}", app.name);
        scene(&mut app);
        app.check();
    }
    if std::env::var_os("BAREAPK_GL_SOFT_ONLY").is_some() {
        return;
    }
    match card() {
        Some(gpu) => {
            let mut app = App::new(Arc::new(gpu.clone()), version, 64, 48);
            eprintln!("on {}", app.name);
            let _report = Report(gpu);
            scene(&mut app);
            app.check();
            // The scenes share the card, so a wrong call of another one can show here.
            let errors = gpu.take_errors();
            assert!(errors.is_empty(), "{}: {errors:#?}", app.name);
            let mut app = App::moving(Arc::new(gpu.clone()), version, 1, false);
            eprintln!("on {} to {}", app.name, gpu.name());
            scene(&mut app);
            app.check();
            let errors = gpu.take_errors();
            assert!(errors.is_empty(), "{}: {errors:#?}", app.name);
        }
        None => {
            let named = std::env::var("BAREAPK_GL");
            assert!(named.is_err(), "there is no graphics card for BAREAPK_GL={named:?}");
            eprintln!("no graphics card, so the scene does not run on one");
        }
    }
}
