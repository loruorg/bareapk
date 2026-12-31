//! A small app: it calls OpenGL by the names of the functions, as Java and machine code do.
#![allow(dead_code)] // Each test uses a part of this file.

mod page;
mod remote;

use std::sync::{Arc, OnceLock};

use bareapk_gl::api::{self, Args, Memory};
use bareapk_gl::auto::{Auto, PATIENCE as WORK};
use bareapk_gl::context::{Context, DefaultFramebuffer, Shared};
use bareapk_gl::device::{Attachment, Description, Device, Kind, Target, next_target_number};
use bareapk_gl::format::{Base, Format};
use bareapk_gl::gpu::Gpu;
use bareapk_gl::soft::{Compile, Settings};

use page::Painter;
use remote::Remote;

/// All memory of the test.
struct Everything;

impl Memory for Everything {
    fn read(&self, at: u64, len: usize) -> Option<&[u8]> {
        // SAFETY: the tests give addresses of slices that live through the call, with their lengths.
        Some(unsafe { std::slice::from_raw_parts(at as usize as *const u8, len) })
    }

    fn write(&self, at: u64, bytes: &[u8]) -> Option<()> {
        // SAFETY: as above, and the slices are mutable.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as usize as *mut u8, bytes.len()) };
        Some(())
    }

    fn text(&self, at: u64) -> Option<Vec<u8>> {
        // SAFETY: the tests give texts that end with zero.
        let text = unsafe { std::ffi::CStr::from_ptr(at as usize as *const std::ffi::c_char) };
        Some(text.to_bytes().to_vec())
    }
}

/// Far more than all tests of a program need. The driver of a graphics card can wait for something that never comes.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(120);

/// Ends the program when its tests do not end by themselves.
fn watch() {
    static WATCH: std::sync::Once = std::sync::Once::new();
    WATCH.call_once(|| {
        std::thread::spawn(|| {
            std::thread::sleep(PATIENCE);
            eprintln!("the tests did not end after {PATIENCE:?}");
            std::process::exit(99);
        });
    });
}

/// Something that a function of OpenGL takes.
pub trait Argument {
    fn word(self) -> u64;
}

macro_rules! numbers {
    ($($t:ty)*) => { $(impl Argument for $t { fn word(self) -> u64 { self as i64 as u64 } })* };
}
numbers!(i32 u32 i64 u64 usize);

impl Argument for f32 {
    fn word(self) -> u64 {
        self.to_bits().into()
    }
}

impl Argument for bool {
    fn word(self) -> u64 {
        self.into()
    }
}

impl<T> Argument for &[T] {
    fn word(self) -> u64 {
        self.as_ptr() as u64
    }
}

impl<T> Argument for &mut [T] {
    fn word(self) -> u64 {
        self.as_mut_ptr() as u64
    }
}

impl<T, const N: usize> Argument for &[T; N] {
    fn word(self) -> u64 {
        self.as_ptr() as u64
    }
}

impl<T, const N: usize> Argument for &mut [T; N] {
    fn word(self) -> u64 {
        self.as_mut_ptr() as u64
    }
}

impl Argument for &std::ffi::CStr {
    fn word(self) -> u64 {
        self.as_ptr() as u64
    }
}

struct Offscreen(Arc<Target>, [u8; 6]);

impl DefaultFramebuffer for Offscreen {
    fn target(&self) -> Option<Arc<Target>> {
        Some(self.0.clone())
    }

    fn bits(&self) -> [u8; 6] {
        self.1
    }
}

/// Who draws for an app.
enum Back {
    /// The context itself.
    Here(Box<Context>),
    /// Somebody else, who gets the calls as numbers.
    There(Remote, Arc<Painter>),
}

pub struct App {
    back: Back,
    pub name: String,
    pub size: (u32, u32),
    /// A device that moves to another one, and the calls that need pixels before it does.
    mover: Option<(Arc<Auto>, u32)>,
}

/// Calls a function: `gl!(app, glClear(COLOR_BUFFER_BIT))`.
#[macro_export]
macro_rules! gl {
    // All in one expression, so that the memory of the arguments lives through the call.
    ($app:expr, $name:ident($($arg:expr),* $(,)?)) => {
        $app.call(stringify!($name), &[$($crate::common::Argument::word($arg)),*])
    };
}

/// The words of OpenGL that the tests use.
pub mod words {
    pub const POINTS: u32 = 0;
    pub const LINES: u32 = 1;
    pub const LINE_LOOP: u32 = 2;
    pub const TRIANGLES: u32 = 4;
    pub const TRIANGLE_STRIP: u32 = 5;
    pub const TRIANGLE_FAN: u32 = 6;
    pub const DEPTH_BUFFER_BIT: u32 = 0x100;
    pub const STENCIL_BUFFER_BIT: u32 = 0x400;
    pub const COLOR_BUFFER_BIT: u32 = 0x4000;
    pub const LESS: u32 = 0x201;
    pub const EQUAL: u32 = 0x202;
    pub const ALWAYS: u32 = 0x207;
    pub const SRC_ALPHA: u32 = 0x302;
    pub const ONE_MINUS_SRC_ALPHA: u32 = 0x303;
    pub const BACK: u32 = 0x405;
    pub const FRONT: u32 = 0x404;
    pub const CW: u32 = 0x900;
    pub const CULL_FACE: u32 = 0xb44;
    pub const DEPTH_TEST: u32 = 0xb71;
    pub const STENCIL_TEST: u32 = 0xb90;
    pub const BLEND: u32 = 0xbe2;
    pub const SCISSOR_TEST: u32 = 0xc11;
    pub const TEXTURE_2D: u32 = 0xde1;
    pub const BYTE: u32 = 0x1400;
    pub const UNSIGNED_BYTE: u32 = 0x1401;
    pub const SHORT: u32 = 0x1402;
    pub const UNSIGNED_SHORT: u32 = 0x1403;
    pub const INT: u32 = 0x1404;
    pub const UNSIGNED_INT: u32 = 0x1405;
    pub const FLOAT: u32 = 0x1406;
    pub const HALF_FLOAT: u32 = 0x140b;
    pub const FIXED: u32 = 0x140c;
    pub const KEEP: u32 = 0x1e00;
    pub const REPLACE: u32 = 0x1e01;
    pub const RED: u32 = 0x1903;
    pub const ALPHA: u32 = 0x1906;
    pub const RGB: u32 = 0x1907;
    pub const RGBA: u32 = 0x1908;
    pub const LUMINANCE: u32 = 0x1909;
    pub const LUMINANCE_ALPHA: u32 = 0x190a;
    pub const NEAREST: u32 = 0x2600;
    pub const LINEAR: u32 = 0x2601;
    pub const NEAREST_MIPMAP_NEAREST: u32 = 0x2700;
    pub const LINEAR_MIPMAP_LINEAR: u32 = 0x2703;
    pub const TEXTURE_MAG_FILTER: u32 = 0x2800;
    pub const TEXTURE_MIN_FILTER: u32 = 0x2801;
    pub const TEXTURE_WRAP_S: u32 = 0x2802;
    pub const TEXTURE_WRAP_T: u32 = 0x2803;
    pub const REPEAT: u32 = 0x2901;
    pub const CLAMP_TO_EDGE: u32 = 0x812f;
    pub const DEPTH_COMPONENT: u32 = 0x1902;
    pub const DEPTH_COMPONENT16: u32 = 0x81a5;
    pub const TEXTURE_3D: u32 = 0x806f;
    pub const RGBA8: u32 = 0x8058;
    pub const TEXTURE0: u32 = 0x84c0;
    pub const TEXTURE_CUBE_MAP: u32 = 0x8513;
    pub const TEXTURE_CUBE_MAP_POSITIVE_X: u32 = 0x8515;
    pub const MIRRORED_REPEAT: u32 = 0x8370;
    pub const UNSIGNED_SHORT_5_6_5: u32 = 0x8363;
    pub const RGBA32F: u32 = 0x8814;
    pub const RGBA32UI: u32 = 0x8d70;
    pub const RGBA_INTEGER: u32 = 0x8d99;
    pub const ARRAY_BUFFER: u32 = 0x8892;
    pub const ELEMENT_ARRAY_BUFFER: u32 = 0x8893;
    pub const STATIC_DRAW: u32 = 0x88e4;
    pub const DYNAMIC_DRAW: u32 = 0x88e8;
    pub const DEPTH24_STENCIL8: u32 = 0x88f0;
    pub const UNIFORM_BUFFER: u32 = 0x8a11;
    pub const SHADER_STORAGE_BUFFER: u32 = 0x90d2;
    pub const FRAGMENT_SHADER: u32 = 0x8b30;
    pub const VERTEX_SHADER: u32 = 0x8b31;
    pub const COMPUTE_SHADER: u32 = 0x91b9;
    pub const COMPILE_STATUS: u32 = 0x8b81;
    pub const LINK_STATUS: u32 = 0x8b82;
    pub const INFO_LOG_LENGTH: u32 = 0x8b84;
    pub const TEXTURE_2D_ARRAY: u32 = 0x8c1a;
    pub const FRAMEBUFFER: u32 = 0x8d40;
    pub const READ_FRAMEBUFFER: u32 = 0x8ca8;
    pub const DRAW_FRAMEBUFFER: u32 = 0x8ca9;
    pub const RENDERBUFFER: u32 = 0x8d41;
    pub const FRAMEBUFFER_COMPLETE: u32 = 0x8cd5;
    pub const COLOR_ATTACHMENT0: u32 = 0x8ce0;
    pub const DEPTH_ATTACHMENT: u32 = 0x8d00;
    pub const DEPTH_STENCIL_ATTACHMENT: u32 = 0x821a;
    pub const ANY_SAMPLES_PASSED: u32 = 0x8c2f;
    pub const QUERY_RESULT: u32 = 0x8866;
    pub const MAP_READ_BIT: u32 = 1;
    pub const PRIMITIVE_RESTART_FIXED_INDEX: u32 = 0x8d69;
}

use words::*;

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

    /// The same app, but its calls travel before somebody draws.
    fn travelling(self) -> Self {
        let Back::Here(context) = self.back else { return self };
        let painter = Arc::new(Painter::new(*context));
        let remote = Remote::new(painter.clone(), None);
        let name = format!("{}, on the way", self.name);
        Self { back: Back::There(remote, painter), name, ..self }
    }

    /// The context of an app that draws here.
    pub fn context(&mut self) -> &mut Context {
        match &mut self.back {
            Back::Here(context) => context,
            Back::There(..) => panic!("the context is on the other side"),
        }
    }

    /// An app whose device changes in the middle of its work.
    fn moving(to: Arc<dyn Device>, version: u32, after: u32) -> Self {
        let soft = bareapk_gl::soft::open(Settings { threads: Some(1), compile: Compile::WhenWorth });
        let device = Arc::new(Auto::new(soft, WORK, Arc::new(move || Some(to.clone()))));
        let mut app = Self::new(device.clone(), version, 64, 48);
        app.name = format!("{}, moved", app.name);
        app.mover = Some((device, after));
        app
    }

    pub fn call(&mut self, name: &str, args: &[u64]) -> u64 {
        let f = api::find(name).unwrap_or_else(|| panic!("no function {name}"));
        assert_eq!(f.args.len(), args.len(), "arguments of {name}");
        if let Some((device, left)) = &mut self.mover
            && ["glDraw", "glDispatch", "glRead", "glBlit"].iter().any(|n| name.starts_with(n))
        {
            match left.checked_sub(1) {
                Some(less) => *left = less,
                None => _ = device.move_now(),
            }
        }
        let context = match &mut self.back {
            Back::Here(context) => context,
            Back::There(remote, _) => {
                return remote.call(name, args).unwrap_or_else(|| panic!("no function {name} on the way"));
            }
        };
        match f.call(context, &Args::new(args, &[], &Everything)) {
            Ok(v) => v,
            Err(e) => panic!("{name}: {e:?}"),
        }
    }

    pub fn take_error(&mut self) -> u32 {
        self.call("glGetError", &[]) as u32
    }

    pub fn take_notes(&mut self) -> Vec<String> {
        match &mut self.back {
            Back::Here(context) => context.take_notes(),
            Back::There(remote, painter) => [remote.take_notes(), painter.with(|c| c.take_notes())].concat(),
        }
    }

    /// Fails when a call before was wrong.
    pub fn check(&mut self) {
        let (error, notes) = (self.take_error(), self.take_notes());
        assert!(error == 0 && notes.is_empty(), "{}: error {error:#x}, {notes:?}", self.name);
    }

    pub fn shader(&mut self, kind: u32, text: &str) -> u32 {
        let shader = gl!(self, glCreateShader(kind)) as u32;
        let text = std::ffi::CString::new(text).unwrap();
        gl!(self, glShaderSource(shader, 1, &[text.as_ptr() as u64], 0u32));
        gl!(self, glCompileShader(shader));
        let mut state = [0i32];
        gl!(self, glGetShaderiv(shader, COMPILE_STATUS, &mut state));
        assert_eq!(state[0], 1, "{:?}", self.take_notes());
        shader
    }

    pub fn program(&mut self, vertex: &str, fragment: &str) -> u32 {
        let program = gl!(self, glCreateProgram()) as u32;
        for (kind, text) in [(VERTEX_SHADER, vertex), (FRAGMENT_SHADER, fragment)] {
            let shader = self.shader(kind, text);
            gl!(self, glAttachShader(program, shader));
            gl!(self, glDeleteShader(shader));
        }
        self.link(program);
        program
    }

    pub fn link(&mut self, program: u32) {
        gl!(self, glLinkProgram(program));
        let mut state = [0i32];
        gl!(self, glGetProgramiv(program, LINK_STATUS, &mut state));
        assert_eq!(state[0], 1, "{:?}", self.take_notes());
        gl!(self, glUseProgram(program));
        self.check();
    }

    pub fn uniform(&mut self, program: u32, name: &str) -> i32 {
        let name = std::ffi::CString::new(name).unwrap();
        gl!(self, glGetUniformLocation(program, name.as_c_str())) as i32
    }

    pub fn attribute(&mut self, program: u32, name: &str) -> i32 {
        let name = std::ffi::CString::new(name).unwrap();
        gl!(self, glGetAttribLocation(program, name.as_c_str())) as i32
    }

    /// Gives an attribute numbers from the memory of the app.
    pub fn floats(&mut self, location: i32, size: i32, list: &[f32]) {
        gl!(self, glEnableVertexAttribArray(location));
        gl!(self, glVertexAttribPointer(location, size, FLOAT, false, 0, list));
    }

    pub fn object(&mut self, function: &str) -> u32 {
        let mut name = [0u32];
        self.call(function, &[1, name.as_mut_ptr() as u64]);
        name[0]
    }

    /// The color of a pixel, counted from the lower left corner.
    pub fn pixel(&mut self, x: i32, y: i32) -> [u8; 4] {
        let mut out = [0u8; 4];
        gl!(self, glReadPixels(x, y, 1, 1, RGBA, UNSIGNED_BYTE, &mut out));
        self.check();
        out
    }

    pub fn pixels(&mut self) -> Vec<u8> {
        let (w, h) = self.size;
        let mut out = vec![0u8; (w * h * 4) as usize];
        gl!(self, glReadPixels(0, 0, w as i32, h as i32, RGBA, UNSIGNED_BYTE, &mut out[..]));
        self.check();
        out
    }

    /// Compares a pixel. Computers can differ by one step.
    pub fn expect(&mut self, x: i32, y: i32, wanted: [u8; 4]) {
        let got = self.pixel(x, y);
        let near = got.iter().zip(wanted).all(|(a, b)| a.abs_diff(b) <= 2);
        assert!(near, "{}: pixel {x},{y} is {got:?}, not {wanted:?}", self.name);
    }

    pub fn clear(&mut self, color: [f32; 4]) {
        let [r, g, b, a] = color;
        gl!(self, glClearColor(r, g, b, a));
        gl!(self, glClear(COLOR_BUFFER_BIT | DEPTH_BUFFER_BIT | STENCIL_BUFFER_BIT));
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
    for after in [0, 1] {
        let to = bareapk_gl::soft::open(Settings { threads: Some(1), compile: Compile::WhenWorth });
        let mut app = App::moving(Arc::new(to), version, after);
        eprintln!("on {} after {after} calls", app.name);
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
            let mut app = App::moving(Arc::new(gpu.clone()), version, 1);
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

pub const RED: [u8; 4] = [255, 0, 0, 255];
pub const GREEN: [u8; 4] = [0, 255, 0, 255];
pub const BLUE: [u8; 4] = [0, 0, 255, 255];
pub const WHITE: [u8; 4] = [255; 4];
pub const BLACK: [u8; 4] = [0, 0, 0, 255];
