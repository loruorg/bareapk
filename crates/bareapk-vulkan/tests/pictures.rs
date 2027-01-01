//! What the machine code of an app does with Vulkan, without an app: it fills the pictures of a swapchain, and the window gets
//! them. Then its process ends, with all of that still open, and nothing of it stays.
//!
//! `VULKAN=FILE` names the library with Vulkan, for a Mac. A Vulkan on the processor counts, so only a computer without any skips
//! this, and none with a library that has a name.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ash::vk::{self, Handle};
use bareapk_vulkan::{Arguments, Connections, Vulkan, Window};

const PATIENCE: Duration = Duration::from_secs(30);
const SIZE: (u32, u32) = (67, 45);
/// What the app takes of the card in each round.
const MEMORY: u64 = 32 << 20;
const ROUNDS: usize = 12;
/// The app has one window, with this address.
const WINDOW: usize = 0x7000;
const COLORS: [[u8; 4]; 5] =
    [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [255, 255, 255, 255], [0, 0, 0, 255]];

/// The pictures that came, without the gaps between their rows.
#[derive(Default)]
struct Screen(Mutex<Vec<Vec<u8>>>);

impl Window for Screen {
    fn size(&self) -> (u32, u32) {
        SIZE
    }

    fn show(&self, width: u32, height: u32, stride: usize, pixels: &[u8]) {
        assert_eq!((width, height), SIZE);
        let rows = pixels.chunks(stride).flat_map(|row| &row[..width as usize * 4]);
        self.0.lock().unwrap().push(rows.copied().collect());
    }

    fn pace(&self) {}
}

/// The calls of an app, by their names.
struct Caller(Arc<Vulkan>);

impl Caller {
    fn call(&self, name: &str, numbers: &[u64]) -> vk::Result {
        let mut a = Arguments::default();
        a.numbers[..numbers.len()].copy_from_slice(numbers);
        let function = self.0.find(name).unwrap_or_else(|| panic!("there is no {name}"));
        // SAFETY: this test follows the rules of Vulkan, and each address is one of a structure that stays during the call.
        vk::Result::from_raw(unsafe { self.0.call(&function, &a) } as i32)
    }

    fn good(&self, name: &str, numbers: &[u64]) {
        assert_eq!(self.call(name, numbers), vk::Result::SUCCESS, "{name}");
    }

    /// Calls a function that gives no result.
    fn run(&self, name: &str, numbers: &[u64]) {
        let _ = self.call(name, numbers);
    }
}

fn at<T>(value: &T) -> u64 {
    std::ptr::from_ref(value).cast::<c_void>() as usize as u64
}

fn to<T>(value: &mut T) -> u64 {
    std::ptr::from_mut(value).cast::<c_void>() as usize as u64
}

/// An instance, a card, a family of queues that draws, a device and its queue. None without Vulkan.
fn open(v: &Caller) -> Option<(u64, u32, u64, u64)> {
    let names = [vk::KHR_SURFACE_NAME.as_ptr(), vk::KHR_ANDROID_SURFACE_NAME.as_ptr()];
    let info = vk::InstanceCreateInfo::default().enabled_extension_names(&names);
    let (mut instance, mut card, mut count) = (0u64, 0u64, 1u32);
    if v.call("vkCreateInstance", &[at(&info), 0, to(&mut instance)]) != vk::Result::SUCCESS {
        return None;
    }
    let first = v.call("vkEnumeratePhysicalDevices", &[instance, to(&mut count), to(&mut card)]);
    assert!(first == vk::Result::SUCCESS || first == vk::Result::INCOMPLETE, "{first}");
    if count == 0 {
        return None;
    }
    let mut families = [vk::QueueFamilyProperties::default(); 16];
    let mut count = families.len() as u32;
    v.run("vkGetPhysicalDeviceQueueFamilyProperties", &[card, to(&mut count), to(&mut families)]);
    let draws = |f: &vk::QueueFamilyProperties| f.queue_flags.contains(vk::QueueFlags::GRAPHICS);
    let family = families[..count as usize].iter().position(draws)? as u32;
    let queues = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&[1.0])];
    let names = [vk::KHR_SWAPCHAIN_NAME.as_ptr()];
    let info = vk::DeviceCreateInfo::default().queue_create_infos(&queues).enabled_extension_names(&names);
    let (mut device, mut queue) = (0u64, 0u64);
    v.good("vkCreateDevice", &[card, at(&info), 0, to(&mut device)]);
    v.run("vkGetDeviceQueue", &[device, family.into(), 0, to(&mut queue)]);
    Some((instance, family, device, queue))
}

fn swapchain(v: &Caller, instance: u64, device: u64) -> (u64, Vec<vk::Image>) {
    let info = vk::AndroidSurfaceCreateInfoKHR { window: WINDOW as *mut _, ..Default::default() };
    let (mut surface, mut swapchain) = (0u64, 0u64);
    v.good("vkCreateAndroidSurfaceKHR", &[instance, at(&info), 0, to(&mut surface)]);
    let info = vk::SwapchainCreateInfoKHR::default()
        .surface(vk::SurfaceKHR::from_raw(surface))
        .min_image_count(3)
        .image_format(vk::Format::R8G8B8A8_UNORM)
        .image_extent(vk::Extent2D { width: SIZE.0, height: SIZE.1 })
        .image_array_layers(1)
        .image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_DST)
        .pre_transform(vk::SurfaceTransformFlagsKHR::IDENTITY)
        .composite_alpha(vk::CompositeAlphaFlagsKHR::INHERIT)
        .present_mode(vk::PresentModeKHR::FIFO);
    v.good("vkCreateSwapchainKHR", &[device, at(&info), 0, to(&mut swapchain)]);
    let mut pictures = [vk::Image::null(); 8];
    let mut count = pictures.len() as u32;
    v.good("vkGetSwapchainImagesKHR", &[device, swapchain, to(&mut count), to(&mut pictures)]);
    (swapchain, pictures[..count as usize].to_vec())
}

/// Fills the next picture of the swapchain with a color, and shows it.
fn fill(v: &Caller, family: u32, device: u64, queue: u64, shown: (u64, &[vk::Image]), color: [u8; 4]) {
    let (mut pool, mut buffer, mut free, mut drawn) = (0u64, 0u64, 0u64, 0u64);
    let info = vk::CommandPoolCreateInfo::default().queue_family_index(family);
    v.good("vkCreateCommandPool", &[device, at(&info), 0, to(&mut pool)]);
    let of = vk::CommandPool::from_raw(pool);
    let info = vk::CommandBufferAllocateInfo::default().command_pool(of).command_buffer_count(1);
    v.good("vkAllocateCommandBuffers", &[device, at(&info), to(&mut buffer)]);
    v.good("vkCreateFence", &[device, at(&vk::FenceCreateInfo::default()), 0, to(&mut free)]);
    v.good("vkCreateSemaphore", &[device, at(&vk::SemaphoreCreateInfo::default()), 0, to(&mut drawn)]);
    let mut index = 0u32;
    v.good("vkAcquireNextImageKHR", &[device, shown.0, u64::MAX, 0, free, to(&mut index)]);
    v.good("vkWaitForFences", &[device, 1, at(&free), 1, u64::MAX]);

    let all = vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        level_count: 1,
        layer_count: 1,
        ..Default::default()
    };
    let change = |old, new, from, to| {
        vk::ImageMemoryBarrier::default()
            .image(shown.1[index as usize])
            .subresource_range(all)
            .old_layout(old)
            .new_layout(new)
            .src_access_mask(from)
            .dst_access_mask(to)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
    };
    let (none, write) = (vk::AccessFlags::empty(), vk::AccessFlags::TRANSFER_WRITE);
    let filled = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
    let before = change(vk::ImageLayout::UNDEFINED, filled, none, write);
    let after = change(filled, vk::ImageLayout::PRESENT_SRC_KHR, write, none);
    let (start, transfer, end) = (
        u64::from(vk::PipelineStageFlags::TOP_OF_PIPE.as_raw()),
        u64::from(vk::PipelineStageFlags::TRANSFER.as_raw()),
        u64::from(vk::PipelineStageFlags::BOTTOM_OF_PIPE.as_raw()),
    );
    let color = vk::ClearColorValue { float32: color.map(|part| f32::from(part) / 255.0) };
    v.good("vkBeginCommandBuffer", &[buffer, at(&vk::CommandBufferBeginInfo::default())]);
    v.run("vkCmdPipelineBarrier", &[buffer, start, transfer, 0, 0, 0, 0, 0, 1, at(&before)]);
    let picture = before.image.as_raw();
    v.run("vkCmdClearColorImage", &[buffer, picture, filled.as_raw() as u64, at(&color), 1, at(&all)]);
    v.run("vkCmdPipelineBarrier", &[buffer, transfer, end, 0, 0, 0, 0, 0, 1, at(&after)]);
    v.good("vkEndCommandBuffer", &[buffer]);
    let (buffers, signals) = ([vk::CommandBuffer::from_raw(buffer)], [vk::Semaphore::from_raw(drawn)]);
    let work = vk::SubmitInfo::default().command_buffers(&buffers).signal_semaphores(&signals);
    v.good("vkQueueSubmit", &[queue, 1, at(&work), 0]);
    let (swapchains, indices) = ([vk::SwapchainKHR::from_raw(shown.0)], [index]);
    let show = vk::PresentInfoKHR::default()
        .wait_semaphores(&signals)
        .swapchains(&swapchains)
        .image_indices(&indices);
    v.good("vkQueuePresentKHR", &[queue, at(&show)]);
}

/// Memory of the app on the card, which the processor sees.
fn take_memory(v: &Caller, instance: u64, device: u64) {
    let (mut card, mut count) = (0u64, 1u32);
    v.run("vkEnumeratePhysicalDevices", &[instance, to(&mut count), to(&mut card)]);
    let mut kinds = vk::PhysicalDeviceMemoryProperties::default();
    v.run("vkGetPhysicalDeviceMemoryProperties", &[card, to(&mut kinds)]);
    let is_seen = |k: &vk::MemoryType| k.property_flags.contains(vk::MemoryPropertyFlags::HOST_VISIBLE);
    let kind = kinds.memory_types_as_slice().iter().position(is_seen).unwrap() as u32;
    let info = vk::MemoryAllocateInfo::default().allocation_size(MEMORY).memory_type_index(kind);
    let (mut memory, mut bytes) = (0u64, 0u64);
    v.good("vkAllocateMemory", &[device, at(&info), 0, to(&mut memory)]);
    v.good("vkMapMemory", &[device, memory, 0, vk::WHOLE_SIZE, 0, to(&mut bytes)]);
    // SAFETY: the memory is there until its device ends, and has this size.
    unsafe { std::ptr::write_bytes(bytes as usize as *mut u8, 1, MEMORY as usize) };
}

/// The memory that this process uses, and the number of its mappings. Only Linux tells both.
fn used() -> Option<(u64, usize)> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find_map(|line| line.strip_prefix("VmRSS:"))?;
    let kilobytes: u64 = line.trim().trim_end_matches(" kB").parse().ok()?;
    Some((kilobytes << 10, std::fs::read_to_string("/proc/self/maps").ok()?.lines().count()))
}

/// Opens Vulkan for an app, lets it show a picture of each color, and ends it while the last one is on its way. False when this
/// computer cannot do it.
fn run() -> bool {
    let screen = Arc::new(Screen::default());
    let of_app = screen.clone();
    let connections = Connections {
        windows: Box::new(move |name| (name == WINDOW as u64).then(|| of_app.clone() as Arc<dyn Window>)),
        unpack: |_, _, _, _, _| Vec::new(),
        missing: Box::new(|what| panic!("missing: {what}")),
        no_card: Box::new(|| {}),
    };
    let file = std::env::var_os("VULKAN").map(PathBuf::from);
    let skip = |why: &str| {
        assert!(file.is_none(), "{file:?}: {why}");
        eprintln!("skipped: {why}");
        false
    };
    let Some(vulkan) = Vulkan::open(file.as_deref(), true, connections).map(Arc::new) else {
        return skip("this computer has no Vulkan");
    };
    let v = Caller(vulkan);
    let Some((instance, family, device, queue)) = open(&v) else {
        return skip("this computer has no card for Vulkan");
    };
    take_memory(&v, instance, device);
    let (swapchain, pictures) = swapchain(&v, instance, device);
    for color in COLORS {
        fill(&v, family, device, queue, (swapchain, &pictures), color);
    }
    let end = Instant::now() + PATIENCE;
    while screen.0.lock().unwrap().len() < COLORS.len() {
        assert!(Instant::now() < end, "the window did not get all pictures");
        std::thread::sleep(Duration::from_millis(5));
    }
    for (picture, color) in screen.0.lock().unwrap().iter().zip(COLORS) {
        assert_eq!(picture.len(), (SIZE.0 * SIZE.1 * 4) as usize);
        assert!(picture.as_chunks::<4>().0.iter().all(|pixel| *pixel == color), "{color:?}");
    }

    fill(&v, family, device, queue, (swapchain, &pictures), COLORS[0]);
    let take = v.0.find("vkAcquireNextImageKHR").unwrap();
    assert!(v.0.end(PATIENCE));
    // Only the test and the way to the window have it now: no surface, and no thread of a swapchain.
    assert_eq!(Arc::strong_count(&screen), 2);
    assert!(v.0.find("vkCmdDraw").is_none());
    // SAFETY: the call ends before it looks at its arguments.
    let late = unsafe { v.0.call(&take, &Arguments::default()) };
    assert_eq!(vk::Result::from_raw(late as i32), vk::Result::ERROR_DEVICE_LOST);
    assert!(v.0.end(PATIENCE), "a second end has nothing to do");
    true
}

#[test]
fn a_window_gets_the_pictures_and_nothing_stays_after_the_end() {
    // The driver keeps something for itself at first.
    if !run() || !run() {
        return;
    }
    let before = used();
    (0..ROUNDS).for_each(|_| assert!(run()));
    if let (Some((bytes, maps)), Some((bytes_after, maps_after))) = (before, used()) {
        let more = bytes_after.saturating_sub(bytes);
        assert!(more < MEMORY * 2, "{} MB more after {ROUNDS} rounds", more >> 20);
        assert!(maps_after < maps + ROUNDS, "{maps_after} mappings, and {maps} before");
    }
}
