//! Finds a graphics card and opens it.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use parking_lot::Mutex;

/// Texts about faults that a card keeps until somebody reads them.
pub const ERRORS: usize = 100;

/// The open graphics card, and what it can do.
pub struct Card {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub features: wgpu::Features,
    pub info: wgpu::AdapterInfo,
    /// The processor writes and reads buffers of the card where they are. Without this, a command copies all bytes. On macOS
    /// the driver keeps a pool of 160 MB and more for a program that gives such commands in each picture.
    pub shares: bool,
    /// Blocks of uniforms begin at a multiple of the first number, and blocks that shaders write at one of the second.
    pub alignments: [u64; 2],
    /// Texts about wrong calls of ours. A right program makes none.
    pub errors: Arc<Mutex<Vec<String>>>,
    /// Counts the errors that nobody has asked for.
    pub faults: Arc<AtomicU64>,
    /// The card has gone away with everything on it.
    pub lost: Arc<AtomicBool>,
}

/// Wakes the thread that waits for a future.
struct Unpark(std::thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Runs a future to its end on this thread. Those of this library are ready at once, or a thread of the driver wakes us.
pub fn wait_for<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut context = Context::from_waker(&waker);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(v) => return v,
            Poll::Pending => std::thread::park(),
        }
    }
}

/// Features that make the work faster or more exact, if the card has them.
const WANTED: [wgpu::Features; 14] = [
    wgpu::Features::DEPTH32FLOAT_STENCIL8,
    wgpu::Features::TEXTURE_COMPRESSION_BC,
    wgpu::Features::TEXTURE_COMPRESSION_ETC2,
    wgpu::Features::TEXTURE_COMPRESSION_ASTC,
    wgpu::Features::FLOAT32_FILTERABLE,
    wgpu::Features::FLOAT32_BLENDABLE,
    wgpu::Features::RG11B10UFLOAT_RENDERABLE,
    wgpu::Features::TEXTURE_COMPONENT_SWIZZLE,
    wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES,
    wgpu::Features::ADDRESS_MODE_CLAMP_TO_BORDER,
    wgpu::Features::INDIRECT_FIRST_INSTANCE,
    wgpu::Features::PRIMITIVE_INDEX,
    wgpu::Features::SHADER_EARLY_DEPTH_TEST,
    wgpu::Features::VERTEX_WRITABLE_STORAGE,
];

/// The number of this company for cards.
const QUALCOMM: u32 = 0x5143;

/// The systems to ask, the best first. `BAREAPK_GL` can name one, for tests.
fn backends(wish: Option<&str>) -> Vec<wgpu::Backends> {
    match wish {
        Some("vulkan") => vec![wgpu::Backends::VULKAN],
        Some("dx12") => vec![wgpu::Backends::DX12],
        Some("metal") => vec![wgpu::Backends::METAL],
        _ if cfg!(target_vendor = "apple") => vec![wgpu::Backends::METAL],
        // Vulkan starts faster and compiles shaders faster than Direct3D 12.
        _ if cfg!(windows) => vec![wgpu::Backends::VULKAN, wgpu::Backends::DX12],
        _ => vec![wgpu::Backends::VULKAN],
    }
}

/// Opens a real graphics card. None when there is none, or only a program that acts as one. Tests take that too when they name
/// the system.
pub fn open(wish: Option<&str>) -> Option<Card> {
    backends(wish).into_iter().find_map(|b| open_with(b, wish.is_some(), false))
}

/// The same for a card that lets the processor write into its memory, also when that memory is its own. This is slower, and for
/// tests.
#[cfg(test)]
pub fn open_shared(wish: Option<&str>) -> Option<Card> {
    backends(wish).into_iter().find_map(|b| open_with(b, wish.is_some(), true)).filter(|card| card.shares)
}

fn open_with(backends: wgpu::Backends, takes_all: bool, shares_all: bool) -> Option<Card> {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = backends;
    descriptor.flags = wgpu::InstanceFlags::empty();
    let instance = wgpu::Instance::new(descriptor);
    super::exit::watch();
    let options = wgpu::RequestAdapterOptions {
        // Most apps that draw with OpenGL are games.
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    };
    let adapter = wait_for(instance.request_adapter(&options)).ok()?;
    let info = adapter.get_info();
    if info.device_type == wgpu::DeviceType::Cpu && !takes_all {
        return None;
    }
    // Its driver for Vulkan on Windows shows plain ASTC textures in black and gives wrong results of atomic operations. That for
    // Direct3D 12, which is next in the list, has neither fault.
    if cfg!(windows) && info.vendor == QUALCOMM && info.backend == wgpu::Backend::Vulkan && !takes_all {
        return None;
    }
    let there = adapter.features();
    let mut features =
        WANTED.into_iter().filter(|f| there.contains(*f)).fold(wgpu::Features::empty(), |a, b| a | b);
    let shares = (shares_all || info.device_type == wgpu::DeviceType::IntegratedGpu)
        && matches!(info.backend, wgpu::Backend::Metal | wgpu::Backend::Vulkan)
        && there.contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS)
        && adapter
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::FRAGMENT_WRITABLE_STORAGE);
    features.set(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS, shares);
    let descriptor = wgpu::DeviceDescriptor {
        label: None,
        required_features: features,
        required_limits: adapter.limits(),
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        trace: wgpu::Trace::Off,
        default_queue: wgpu::QueueDescriptor::default(),
    };
    let (device, queue) = wait_for(adapter.request_device(&descriptor)).ok()?;
    // The driver has loaded more libraries for the device, and they end first.
    super::exit::watch();
    let errors: Arc<Mutex<Vec<String>>> = Arc::default();
    let faults: Arc<AtomicU64> = Arc::default();
    let lost: Arc<AtomicBool> = Arc::default();
    let (own, count, is_lost) = (errors.clone(), faults.clone(), lost.clone());
    device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
        count.fetch_add(1, Ordering::Relaxed);
        let mut own = own.lock();
        // Each command for a card that is gone is an error, and the first text has said why.
        if own.len() < ERRORS && !is_lost.load(Ordering::Acquire) {
            own.push(e.to_string());
        }
    }));
    let (own, is_lost) = (errors.clone(), lost.clone());
    device.set_device_lost_callback(move |reason, why| {
        is_lost.store(true, Ordering::Release);
        let why = if why.is_empty() { format!("{reason:?}") } else { why };
        own.lock().push(format!("the graphics card has stopped: {why}"));
    });
    let limits = adapter.limits();
    let alignments = [limits.min_uniform_buffer_offset_alignment, limits.min_storage_buffer_offset_alignment]
        .map(u64::from);
    Some(Card { instance, adapter, device, queue, features, info, shares, alignments, errors, faults, lost })
}
