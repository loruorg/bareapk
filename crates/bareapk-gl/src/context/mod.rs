//! The state machine of OpenGL ES: what a program has set, and whether it may do what it asks for.

mod buffer;
mod compute;
pub(crate) mod convert;
pub mod debug;
pub(crate) mod draw;
mod feedback;
mod fetch;
mod framebuffer;
pub(crate) mod get;
mod images;
mod introspect;
mod invalidate;
mod names;
mod objects;
mod pipeline;
pub(crate) mod program;
mod queries;
mod read;
pub(crate) mod sampler;
mod samples;
mod shader;
mod stand_in;
mod state;
mod storage;
mod strings;
mod sync;
mod texture;
pub(crate) mod uniform;
mod vertex;

use std::collections::VecDeque;
use std::sync::{Arc, Weak};

use parking_lot::Mutex;

pub use framebuffer::Framebuffer;
pub use state::Store;
pub use texture::Texture;

use self::buffer::BufferObject;
use self::names::Names;
use self::program::ProgramObject;
use self::shader::ShaderObject;
use crate::api::{Gl, Stop};
use crate::device::{self, Device, Target};
use crate::gl;
use crate::glsl::link::Linked;

/// The version of OpenGL ES of a context: 11, 20, 30, 31 or 32.
pub type Version = u32;

/// Shaders and programs have numbers from one list.
pub(crate) enum ShaderOrProgram {
    Shader(ShaderObject),
    Program(ProgramObject),
}

/// Objects that several contexts can use.
#[derive(Default)]
pub struct Shared {
    pub(crate) buffers: Mutex<Names<BufferObject>>,
    pub(crate) textures: Mutex<Names<Texture>>,
    pub(crate) renderbuffers: Mutex<Names<framebuffer::Renderbuffer>>,
    pub(crate) programs: Mutex<Names<ShaderOrProgram>>,
    pub(crate) samplers: Mutex<Names<sampler::SamplerObject>>,
    pub(crate) syncs: Mutex<Names<sync::Sync>>,
    pub(crate) advanced: device::advanced::Advanced,
    /// Copies of targets for shaders that read the color of their pixel.
    last_colors: Mutex<Vec<Arc<dyn device::Texture>>>,
    pub(crate) labels: Mutex<debug::Labels>,
    /// The programs that were linked last, see [`Shared::note_linked`].
    linked: Mutex<VecDeque<Weak<Linked>>>,
}

impl Shared {
    /// Some engines link all their programs at the start and use a few of them. So only the last ones keep their code.
    pub(crate) fn note_linked(&self, new: &Arc<Linked>) {
        const MOST: usize = 8;
        let mut all = self.linked.lock();
        all.push_back(Arc::downgrade(new));
        if all.len() > MOST
            && let Some(old) = all.pop_front().and_then(|old| old.upgrade())
        {
            old.drop_code();
        }
    }

    /// Gives up the code of shaders and packs buffers. All of it comes back when an app needs it.
    pub fn rest(&self) {
        self.advanced.rest();
        self.last_colors.lock().clear();
        for buffer in self.buffers.lock().objects() {
            // An app can write into mapped bytes at any time.
            let info = buffer.info.lock();
            if info.mapped.is_none() {
                buffer.data.rest();
            }
        }
        for object in self.programs.lock().objects() {
            match &**object {
                ShaderOrProgram::Shader(shader) => {
                    if let Some(compiled) = &shader.inner.lock().compiled {
                        compiled.code.forget();
                    }
                }
                ShaderOrProgram::Program(program) => {
                    if let Some(active) = &program.0.lock().active {
                        active.linked.forget_code();
                    }
                }
            }
        }
    }
}

/// A picture that several contexts and textures have.
#[derive(Clone)]
pub struct Image {
    pub picture: Arc<dyn device::Texture>,
    /// The format that the app knows. None for a picture from outside, which has all four components.
    pub internal: Option<crate::pixels::format::Internal>,
}

/// Pictures that `eglCreateImage` gave names to.
#[derive(Default)]
pub struct Images(pub Mutex<std::collections::HashMap<u64, Image>>);

/// What a context draws into when no framebuffer object is bound: the surface of a window, or memory.
pub trait DefaultFramebuffer: Send + Sync {
    /// The pictures of the surface. None when it is gone.
    fn target(&self) -> Option<Arc<Target>>;
    /// Bits of red, green, blue, alpha, depth and stencil.
    fn bits(&self) -> [u8; 6];
}

pub struct Context {
    pub(crate) device: Arc<dyn Device>,
    pub(crate) shared: Arc<Shared>,
    pub(crate) version: Version,
    /// The first error since the program asked last.
    error: u32,
    pub(crate) state: state::State,
    pub(crate) textures: texture::Units,
    pub(crate) buffers: buffer::Bindings,
    pub(crate) vertices: vertex::VertexState,
    pub(crate) framebuffers: framebuffer::Framebuffers,
    pub(crate) programs: program::Programs,
    pub(crate) queries: queries::Queries,
    pub(crate) feedback: feedback::Feedbacks,
    pub(crate) strings: strings::Strings,
    pub(crate) es1: Option<Box<crate::es1::Fixed>>,
    /// Pictures from outside.
    pub images: Arc<Images>,
    /// What the card says about itself.
    pub names: Arc<crate::names::Names>,
    /// What earlier sessions know about shaders.
    pub shelf: Option<Arc<crate::glsl::shelf::Shelf>>,
    /// Reads and writes outside of a buffer have no effect outside. They never have, but the app can ask for its wish.
    pub robust: bool,
    /// The app has asked for a context that names no mistakes.
    pub silent: bool,
    /// The app wants to know when the card has started again.
    pub tells_reset: bool,
    /// What [`Device::losses`] said when the context was made.
    pub(crate) losses: u32,
    /// The app has heard that the card is gone.
    knows_loss: bool,
    pub(crate) messages: debug::Messages,
    /// Texts about calls that went wrong, for the log.
    notes: Vec<String>,
}

impl Context {
    pub fn new(device: Arc<dyn Device>, shared: Arc<Shared>, version: Version) -> Self {
        Self {
            losses: device.losses(),
            device,
            shared,
            version,
            error: gl::NO_ERROR,
            state: state::State::default(),
            textures: texture::Units::default(),
            buffers: buffer::Bindings::default(),
            vertices: vertex::VertexState::default(),
            framebuffers: framebuffer::Framebuffers::default(),
            programs: program::Programs::default(),
            queries: queries::Queries::default(),
            feedback: feedback::Feedbacks::default(),
            strings: strings::Strings::default(),
            es1: (version < 20).then(Box::default),
            images: Arc::default(),
            names: Arc::default(),
            shelf: None,
            robust: false,
            silent: false,
            tells_reset: false,
            knows_loss: false,
            messages: debug::Messages::default(),
            notes: Vec::new(),
        }
    }

    pub fn device(&self) -> &Arc<dyn Device> {
        &self.device
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    pub fn version(&self) -> Version {
        self.version
    }

    /// Whether the pictures of this context were on a card that is gone. It goes on with empty ones, and the app has to make
    /// another context.
    pub fn is_lost(&self) -> bool {
        self.device.losses() > self.losses
    }

    /// `glGetGraphicsResetStatus`: the second answer tells that the card works again.
    pub fn reset_status(&mut self) -> u32 {
        let is_news = self.tells_reset && self.is_lost() && !std::mem::replace(&mut self.knows_loss, true);
        if is_news { gl::UNKNOWN_CONTEXT_RESET } else { gl::NO_ERROR }
    }

    /// Notes an error for `glGetError`. The first one stays.
    pub fn note(&mut self, error: u32) {
        if self.error == gl::NO_ERROR {
            self.error = error;
        }
    }

    pub fn take_error(&mut self) -> u32 {
        let error = std::mem::replace(&mut self.error, gl::NO_ERROR);
        if self.silent && error != gl::OUT_OF_MEMORY { gl::NO_ERROR } else { error }
    }

    /// Something for the log. The same text comes once.
    pub(crate) fn tell(&mut self, text: String) {
        if self.notes.len() < 100 && !self.notes.contains(&text) {
            self.notes.push(text);
        }
    }

    /// Texts for the log that nobody has read.
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    /// Texts about faults of the device since the last question. It is a question for each frame, not for each call.
    pub fn take_faults(&self) -> Vec<String> {
        self.device.take_errors()
    }

    /// Texts for the log about changes of the device since the last question.
    pub fn take_news(&self) -> Vec<String> {
        self.device.take_news()
    }

    /// Says how pixels that come from the app lie in memory, and returns what was set before.
    pub fn replace_unpack(&mut self, store: Store) -> Store {
        std::mem::replace(&mut self.state.unpack, store)
    }

    /// The first call for a surface sets the viewport to its size.
    pub fn attach(
        &mut self,
        draw: Option<Arc<dyn DefaultFramebuffer>>,
        read: Option<Arc<dyn DefaultFramebuffer>>,
    ) {
        if self.framebuffers.surfaces.0.is_none()
            && !self.state.has_viewport
            && let Some(target) = draw.as_ref().and_then(|s| s.target())
        {
            let all = device::Rect::new(0, 0, target.width as i32, target.height as i32);
            (self.state.viewport, self.state.scissor, self.state.has_viewport) = (all, all, true);
        }
        self.framebuffers.surfaces = (draw, read);
        self.framebuffers.forget();
    }

    /// Fails for functions that this version of a context does not have.
    pub(crate) fn since(&self, version: Version) -> Gl<()> {
        if self.version >= version { Ok(()) } else { Err(Stop::Error(gl::INVALID_OPERATION)) }
    }
}

/// `Err` with an error for `glGetError`.
pub(crate) fn fail<T>(error: u32) -> Gl<T> {
    Err(Stop::Error(error))
}

/// A number that must not be negative.
pub(crate) fn positive(v: i32) -> Gl<u32> {
    u32::try_from(v).map_err(|_| Stop::Error(gl::INVALID_VALUE))
}
