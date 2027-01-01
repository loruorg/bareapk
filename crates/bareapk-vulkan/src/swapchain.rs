//! Swapchains: pictures that the app draws, and that go to a window.
//!
//! The pictures are plain ones of the card. Showing one copies it into memory that the processor sees. Some cards draw there at
//! once, and then nothing is copied. A thread waits for the end, gives the picture to the window, and says that the app can have
//! it again.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ash::vk;
use bareapk_mem::exit;
use parking_lot::{Condvar, Mutex};

use crate::Window;
use crate::call::Arguments;
use crate::device::{Device, Queue, allocate};
use crate::functions::Vulkan;
use crate::host::handle;
use crate::instance::{self, result};
use crate::lists;
use crate::surface::{COUNTS, FORMATS, MODES};

/// Memory that the processor reads, which is slow without its cache.
const READ: [vk::MemoryPropertyFlags; 2] = {
    let seen =
        vk::MemoryPropertyFlags::HOST_VISIBLE.as_raw() | vk::MemoryPropertyFlags::HOST_COHERENT.as_raw();
    let kept = seen | vk::MemoryPropertyFlags::HOST_CACHED.as_raw();
    [vk::MemoryPropertyFlags::from_raw(kept), vk::MemoryPropertyFlags::from_raw(seen)]
};

/// Nanoseconds between two looks at a copy whose end does not come.
const PATIENCE: u64 = 1_000_000_000;

pub struct Swapchain {
    own: Arc<Own>,
    /// None at the end.
    jobs: Mutex<Option<Sender<u32>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

/// What the thread shares with the calls of the app.
struct Own {
    device: Arc<Device>,
    window: Arc<dyn Window>,
    extent: vk::Extent2D,
    /// What the pictures were made with, and the families of queues that can use them. The list has no address in `like`.
    like: vk::ImageCreateInfo<'static>,
    families: Vec<u32>,
    /// A pixel has five bits of red, six of green and five of blue, in place of a byte for each.
    is_small: bool,
    /// The app waits for the screen after each picture.
    is_paced: bool,
    pictures: Vec<Picture>,
    copies: Mutex<Option<Copies>>,
    free: Mutex<Free>,
    changed: Condvar,
}

/// Pictures that nobody has.
struct Free {
    list: VecDeque<u32>,
    is_lost: bool,
    /// A newer swapchain has the window. This one only shows what the app still has.
    is_old: bool,
}

/// A picture, and memory that the processor sees for its copy.
struct Picture {
    image: vk::Image,
    memory: vk::DeviceMemory,
    /// None of the two when the card draws into memory that the processor sees.
    buffer: vk::Buffer,
    room: vk::DeviceMemory,
    /// The first row, and the bytes from one row to the next.
    bytes: *const u8,
    stride: usize,
    /// Set when the copy is done.
    done: vk::Fence,
}

// SAFETY: the address stays the same as long as the picture. Only the thread reads there, after the card has said that the copy is
// done, and before the picture is free again.
unsafe impl Send for Picture {}
// SAFETY: as above.
unsafe impl Sync for Picture {}

/// The commands for the copy of each picture, for one family of queues.
struct Copies {
    family: u32,
    pool: vk::CommandPool,
    buffers: Vec<vk::CommandBuffer>,
}

impl Swapchain {
    pub fn device(&self) -> vk::Device {
        self.own.device.functions.handle()
    }

    /// The app gets no picture any more, and nobody waits for one.
    pub fn lose(&self) {
        self.own.free.lock().is_lost = true;
        self.own.changed.notify_all();
    }
}

impl Drop for Swapchain {
    fn drop(&mut self) {
        // The thread ends after the last picture that it has.
        self.jobs.lock().take();
        if let Some(thread) = self.thread.lock().take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        let _open = exit::enter();
        let f = &self.device.functions;
        // SAFETY: the app has ended its work with the pictures, and the thread has waited for the copies.
        unsafe {
            for p in &self.pictures {
                p.end(f);
            }
            if let Some(copies) = self.copies.lock().take() {
                f.destroy_command_pool(copies.pool, None);
            }
        }
    }
}

/// The pictures for the wishes of the app. An image of the app can be one more name for them.
fn wishes<'a>(info: &vk::SwapchainCreateInfoKHR<'a>) -> vk::ImageCreateInfo<'a> {
    let vk::Extent2D { width, height } = info.image_extent;
    vk::ImageCreateInfo {
        flags: vk::ImageCreateFlags::ALIAS,
        image_type: vk::ImageType::TYPE_2D,
        format: info.image_format,
        extent: vk::Extent3D { width, height, depth: 1 },
        mip_levels: 1,
        array_layers: info.image_array_layers.max(1),
        samples: vk::SampleCountFlags::TYPE_1,
        tiling: vk::ImageTiling::OPTIMAL,
        usage: info.image_usage | vk::ImageUsageFlags::TRANSFER_SRC,
        sharing_mode: info.image_sharing_mode,
        queue_family_index_count: info.queue_family_index_count,
        p_queue_family_indices: info.p_queue_family_indices,
        ..Default::default()
    }
}

/// `vkCreateImage` with the name of a swapchain.
///
/// # Safety
///
/// `to` has room for the handle.
pub unsafe fn like_pictures(v: &Vulkan, number: u64, to: *mut vk::Image) -> u64 {
    let Some(swapchain) = find(v, number) else { return result(vk::Result::ERROR_SURFACE_LOST_KHR) };
    let own = &swapchain.own;
    let info = vk::ImageCreateInfo::default().queue_family_indices(&own.families);
    let like = vk::ImageCreateInfo {
        queue_family_index_count: info.queue_family_index_count,
        p_queue_family_indices: info.p_queue_family_indices,
        ..own.like
    };
    // SAFETY: the structure is the one that made the pictures, and by the promise of the caller.
    unsafe {
        match own.device.functions.create_image(&like, None) {
            Ok(image) => {
                to.write(image);
                result(vk::Result::SUCCESS)
            }
            Err(e) => result(e),
        }
    }
}

/// Makes an image one more name for a picture.
pub fn bind(v: &Vulkan, number: u64, index: u32, image: vk::Image) -> vk::Result {
    let Some(swapchain) = find(v, number) else { return vk::Result::ERROR_SURFACE_LOST_KHR };
    let own = &swapchain.own;
    let Some(picture) = own.pictures.get(index as usize) else { return vk::Result::ERROR_OUT_OF_DATE_KHR };
    // SAFETY: the image has the same wishes as the picture, so it fits into its memory.
    let bound = unsafe { own.device.functions.bind_image_memory(image, picture.memory, 0) };
    bound.err().unwrap_or(vk::Result::SUCCESS)
}

impl Picture {
    const NONE: Self = Self {
        image: vk::Image::null(),
        memory: vk::DeviceMemory::null(),
        buffer: vk::Buffer::null(),
        room: vk::DeviceMemory::null(),
        bytes: std::ptr::null(),
        stride: 0,
        done: vk::Fence::null(),
    };

    /// Makes a picture. One in rows is for a card that draws into memory of the processor.
    ///
    /// # Safety
    ///
    /// `image` follows the rules of Vulkan.
    unsafe fn new(device: &Device, image: &vk::ImageCreateInfo<'_>) -> Result<Self, vk::Result> {
        let mut own = Self::NONE;
        // SAFETY: by the promise of the caller. Nobody has seen the objects of a picture that is not complete.
        unsafe {
            let made = if image.tiling == vk::ImageTiling::LINEAR {
                own.make_rows(device, image)
            } else {
                own.make_copied(device, image)
            };
            match made {
                Ok(()) => Ok(own),
                Err(e) => {
                    own.end(&device.functions);
                    Err(e)
                }
            }
        }
    }

    /// # Safety
    ///
    /// As for [`new`](Self::new).
    unsafe fn make_rows(
        &mut self,
        device: &Device,
        image: &vk::ImageCreateInfo<'_>,
    ) -> Result<(), vk::Result> {
        let f = &device.functions;
        // SAFETY: by the promise of the caller. What is made here belongs to this picture.
        unsafe {
            self.image = f.create_image(image, None)?;
            self.memory = allocate(device, f.get_image_memory_requirements(self.image), &READ)?;
            f.bind_image_memory(self.image, self.memory, 0)?;
            let first =
                vk::ImageSubresource { aspect_mask: vk::ImageAspectFlags::COLOR, ..Default::default() };
            let layout = f.get_image_subresource_layout(self.image, first);
            let bytes = f.map_memory(self.memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())?;
            self.bytes = bytes.cast::<u8>().add(layout.offset as usize);
            self.stride = layout.row_pitch as usize;
            self.done = f.create_fence(&vk::FenceCreateInfo::default(), None)?;
        }
        Ok(())
    }

    /// # Safety
    ///
    /// As for [`new`](Self::new).
    unsafe fn make_copied(
        &mut self,
        device: &Device,
        image: &vk::ImageCreateInfo<'_>,
    ) -> Result<(), vk::Result> {
        let f = &device.functions;
        self.stride = image.extent.width as usize * bytes_of(image.format);
        let size = self.stride as u64 * u64::from(image.extent.height);
        let buffer = vk::BufferCreateInfo::default().size(size).usage(vk::BufferUsageFlags::TRANSFER_DST);
        // SAFETY: as above.
        unsafe {
            self.image = f.create_image(image, None)?;
            let needs = f.get_image_memory_requirements(self.image);
            self.memory = allocate(device, needs, &[vk::MemoryPropertyFlags::DEVICE_LOCAL])?;
            f.bind_image_memory(self.image, self.memory, 0)?;
            self.buffer = f.create_buffer(&buffer, None)?;
            self.room = allocate(device, f.get_buffer_memory_requirements(self.buffer), &READ)?;
            f.bind_buffer_memory(self.buffer, self.room, 0)?;
            self.bytes = f.map_memory(self.room, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())?.cast();
            self.done = f.create_fence(&vk::FenceCreateInfo::default(), None)?;
        }
        Ok(())
    }

    /// Gives everything back. An object that was not made is nothing to do.
    ///
    /// # Safety
    ///
    /// Nobody uses the picture any more.
    unsafe fn end(&self, f: &ash::Device) {
        // SAFETY: by the promise of the caller.
        unsafe {
            f.destroy_fence(self.done, None);
            f.destroy_buffer(self.buffer, None);
            f.free_memory(self.room, None);
            f.destroy_image(self.image, None);
            f.free_memory(self.memory, None);
        }
    }
}

impl Own {
    /// The commands that copy a picture, for the queue that shows it.
    fn copy_of(&self, family: u32, index: u32) -> Result<vk::CommandBuffer, vk::Result> {
        let mut copies = self.copies.lock();
        if let Some(known) = copies.as_ref().filter(|c| c.family == family) {
            return Ok(known.buffers[index as usize]);
        }
        let f = &self.device.functions;
        // SAFETY: the objects belong to this device. The old pool goes when no copy runs.
        unsafe {
            if let Some(old) = copies.take() {
                f.device_wait_idle()?;
                f.destroy_command_pool(old.pool, None);
            }
            let info = vk::CommandPoolCreateInfo::default().queue_family_index(family);
            let pool = f.create_command_pool(&info, None)?;
            let count = self.pictures.len() as u32;
            let info =
                vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(count);
            let recorded = f.allocate_command_buffers(&info).and_then(|buffers| {
                buffers.iter().zip(&self.pictures).try_for_each(|(b, p)| self.record(*b, p)).map(|()| buffers)
            });
            let buffers = recorded.inspect_err(|_| f.destroy_command_pool(pool, None))?;
            let buffer = buffers[index as usize];
            *copies = Some(Copies { family, pool, buffers });
            Ok(buffer)
        }
    }

    /// # Safety
    ///
    /// The buffer is new, and the picture belongs to this swapchain.
    unsafe fn record(&self, buffer: vk::CommandBuffer, picture: &Picture) -> Result<(), vk::Result> {
        let f = &self.device.functions;
        let (shown, read) = (vk::ImageLayout::PRESENT_SRC_KHR, vk::ImageLayout::TRANSFER_SRC_OPTIMAL);
        let color = vk::ImageAspectFlags::COLOR;
        let range = vk::ImageSubresourceRange {
            aspect_mask: color,
            level_count: 1,
            layer_count: 1,
            ..Default::default()
        };
        let change = |old, new, from, to| {
            let all = vk::QUEUE_FAMILY_IGNORED;
            vk::ImageMemoryBarrier::default()
                .image(picture.image)
                .subresource_range(range)
                .old_layout(old)
                .new_layout(new)
                .src_access_mask(from)
                .dst_access_mask(to)
                .src_queue_family_index(all)
                .dst_queue_family_index(all)
        };
        let region = vk::BufferImageCopy {
            image_subresource: vk::ImageSubresourceLayers {
                aspect_mask: color,
                layer_count: 1,
                ..Default::default()
            },
            image_extent: vk::Extent3D { width: self.extent.width, height: self.extent.height, depth: 1 },
            ..Default::default()
        };
        let (none, transfer) = (vk::AccessFlags::empty(), vk::PipelineStageFlags::TRANSFER);
        let before = change(shown, read, none, vk::AccessFlags::TRANSFER_READ);
        let after = change(read, shown, vk::AccessFlags::TRANSFER_READ, none);
        let seen = vk::MemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::HOST_READ);
        let (host, no) = (vk::PipelineStageFlags::HOST, vk::DependencyFlags::empty());
        // SAFETY: by the promise of the caller.
        unsafe {
            f.begin_command_buffer(buffer, &vk::CommandBufferBeginInfo::default())?;
            if picture.buffer == vk::Buffer::null() {
                // The card has drawn the rows where the processor reads them.
                let ready = change(shown, shown, vk::AccessFlags::MEMORY_WRITE, vk::AccessFlags::HOST_READ);
                f.cmd_pipeline_barrier(buffer, transfer, host, no, &[], &[], &[ready]);
                return f.end_command_buffer(buffer);
            }
            f.cmd_pipeline_barrier(buffer, transfer, transfer, no, &[], &[], &[before]);
            f.cmd_copy_image_to_buffer(buffer, picture.image, read, picture.buffer, &[region]);
            f.cmd_pipeline_barrier(buffer, transfer, host | transfer, no, &[seen], &[], &[after]);
            f.end_command_buffer(buffer)
        }
    }

    /// Shows the pictures of the jobs, one after the other.
    fn work(&self, jobs: &Receiver<u32>) {
        let f = &self.device.functions;
        while let Ok(index) = jobs.recv() {
            let picture = &self.pictures[index as usize];
            let done = loop {
                let _open = exit::enter();
                // SAFETY: the fence belongs to a copy that the card has.
                match unsafe { f.wait_for_fences(&[picture.done], true, PATIENCE) } {
                    Err(vk::Result::TIMEOUT) => {}
                    other => break other,
                }
            };
            if done.is_ok() {
                let (width, height) = (self.extent.width, self.extent.height);
                let row = width as usize * if self.is_small { 2 } else { 4 };
                let size = picture.stride * (height as usize - 1) + row;
                // SAFETY: the memory has these rows, and the card has finished its work there.
                let pixels = unsafe { std::slice::from_raw_parts(picture.bytes, size) };
                if self.is_small {
                    let wide: Vec<u8> =
                        pixels.chunks(picture.stride).flat_map(|r| widen(&r[..row])).collect();
                    self.window.show(width, height, width as usize * 4, &wide);
                } else {
                    self.window.show(width, height, picture.stride, pixels);
                }
            }
            let mut free = self.free.lock();
            free.is_lost |= done.is_err();
            free.list.push_back(index);
            drop(free);
            self.changed.notify_all();
        }
    }

    /// The next picture for the app.
    fn next(&self, nanos: u64) -> Result<u32, vk::Result> {
        let end = Instant::now().checked_add(Duration::from_nanos(nanos));
        let mut free = self.free.lock();
        loop {
            if free.is_lost {
                return Err(vk::Result::ERROR_DEVICE_LOST);
            }
            if free.is_old {
                return Err(vk::Result::ERROR_OUT_OF_DATE_KHR);
            }
            if let Some(index) = free.list.pop_front() {
                return Ok(index);
            }
            if nanos == 0 {
                return Err(vk::Result::NOT_READY);
            }
            let is_late = match end.filter(|_| nanos != u64::MAX) {
                Some(end) => self.changed.wait_until(&mut free, end).timed_out(),
                None => {
                    self.changed.wait(&mut free);
                    false
                }
            };
            if is_late && free.list.is_empty() {
                return Err(vk::Result::TIMEOUT);
            }
        }
    }

    /// Tells the app that a picture is its own now. The card says it, so that work of the app can wait for it.
    fn tell(&self, semaphore: vk::Semaphore, fence: vk::Fence) -> Result<(), vk::Result> {
        let has_semaphore = semaphore != vk::Semaphore::null();
        if !has_semaphore && fence == vk::Fence::null() {
            return Ok(());
        }
        let semaphores = [semaphore];
        let signal = vk::SubmitInfo::default().signal_semaphores(&semaphores[..usize::from(has_semaphore)]);
        let queue = &self.device.first;
        let _lock = queue.lock.lock();
        // SAFETY: the app gives both objects, and nobody else uses the queue now.
        unsafe { self.device.functions.queue_submit(queue.queue, &[signal], fence) }
    }

    /// Starts the copy of a picture.
    fn copy(&self, queue: &Queue, index: u32, waits: &[vk::Semaphore]) -> Result<(), vk::Result> {
        let picture = self.pictures.get(index as usize).ok_or(vk::Result::ERROR_OUT_OF_DATE_KHR)?;
        let commands = [self.copy_of(queue.family, index)?];
        let stages = vec![vk::PipelineStageFlags::TRANSFER; waits.len()];
        let copy = vk::SubmitInfo::default()
            .wait_semaphores(waits)
            .wait_dst_stage_mask(&stages)
            .command_buffers(&commands);
        let f = &self.device.functions;
        let _lock = queue.lock.lock();
        // SAFETY: the app has the picture, so its last copy is done, and nobody else uses the queue now.
        unsafe {
            f.reset_fences(&[picture.done])?;
            f.queue_submit(queue.queue, &[copy], picture.done)
        }
    }
}

/// The bytes of a pixel in one of our formats.
fn bytes_of(format: vk::Format) -> usize {
    if format == vk::Format::R5G6B5_UNORM_PACK16 { 2 } else { 4 }
}

/// Four bytes for each pixel of two. Red has the highest bits.
fn widen(pixels: &[u8]) -> Vec<u8> {
    let wide = |p: &[u8; 2]| {
        let p = u16::from_le_bytes(*p);
        let (r, g, b) = ((p >> 11) as u8, (p >> 5 & 63) as u8, (p & 31) as u8);
        [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2, 255]
    };
    pixels.as_chunks::<2>().0.iter().flat_map(wide).collect()
}

/// Whether the card draws such pictures in rows, where the processor can read them.
///
/// # Safety
///
/// The card of the device is one of the last instance.
unsafe fn can_draw_rows(v: &Vulkan, device: &Device, image: &vk::ImageCreateInfo<'_>) -> bool {
    let Some(instance) = v.instances.lock().last().copied().filter(|_| device.draws_rows) else {
        return false;
    };
    let (kind, tiling) = (image.image_type, vk::ImageTiling::LINEAR);
    // SAFETY: by the promise of the caller.
    let can = unsafe {
        let of = instance::of(v, instance);
        of.get_physical_device_image_format_properties(
            device.card,
            image.format,
            kind,
            tiling,
            image.usage,
            image.flags,
        )
    };
    let fits = |p: vk::ImageFormatProperties| {
        p.max_extent.width >= image.extent.width && p.max_extent.height >= image.extent.height
    };
    can.is_ok_and(fits)
}

/// `vkCreateSwapchainKHR`
pub unsafe fn create(v: &Vulkan, a: &Arguments) -> u64 {
    // SAFETY: the app gives the structure, which stays during the call.
    let info = unsafe { &*a.address::<vk::SwapchainCreateInfoKHR<'_>>(1) };
    let surface = v.surfaces.lock().get(&vk::Handle::as_raw(info.surface)).cloned();
    let (Some(device), Some(surface)) = (v.device(a.wide(0)), surface) else {
        return result(vk::Result::ERROR_SURFACE_LOST_KHR);
    };
    if !FORMATS.contains(&info.image_format) || !MODES.contains(&info.present_mode) {
        return result(vk::Result::ERROR_INITIALIZATION_FAILED);
    }
    if let Some(old) = find(v, vk::Handle::as_raw(info.old_swapchain)) {
        old.own.free.lock().is_old = true;
        old.own.changed.notify_all();
    }
    // One picture can be on its way to the window while the app draws the next.
    let count = info.min_image_count.clamp(COUNTS.0 + 1, COUNTS.1);
    let mut image = wishes(info);
    // SAFETY: the card is the one of the device.
    if unsafe { can_draw_rows(v, &device, &image) } {
        image.tiling = vk::ImageTiling::LINEAR;
    }
    let like = vk::ImageCreateInfo {
        p_next: std::ptr::null(),
        p_queue_family_indices: std::ptr::null(),
        _marker: std::marker::PhantomData,
        ..image
    };
    // SAFETY: the app gives the list with its length.
    let families =
        unsafe { lists::read(info.p_queue_family_indices, info.queue_family_index_count) }.to_vec();
    let mut own = Own {
        like,
        families,
        device: device.clone(),
        window: surface.window.clone(),
        extent: info.image_extent,
        is_small: bytes_of(info.image_format) == 2,
        is_paced: info.present_mode == vk::PresentModeKHR::FIFO,
        pictures: Vec::new(),
        copies: Mutex::default(),
        free: Mutex::new(Free { list: (0..count).collect(), is_lost: false, is_old: false }),
        changed: Condvar::new(),
    };
    for _ in 0..count {
        // SAFETY: the wishes are those of the app.
        match unsafe { Picture::new(&device, &image) } {
            Ok(picture) => own.pictures.push(picture),
            Err(e) => return result(e),
        }
    }
    let own = Arc::new(own);
    let (jobs, all) = channel();
    let work = own.clone();
    let thread = std::thread::Builder::new().name("vulkan pictures".into()).spawn(move || work.work(&all));
    let Ok(thread) = thread else { return result(vk::Result::ERROR_OUT_OF_HOST_MEMORY) };
    let made = Swapchain { own, jobs: Mutex::new(Some(jobs)), thread: Mutex::new(Some(thread)) };
    let number = v.number();
    v.swapchains.lock().insert(number, Arc::new(made));
    // SAFETY: the app gives room for the handle.
    unsafe { a.address::<u64>(3).write(number) };
    result(vk::Result::SUCCESS)
}

/// `vkDestroySwapchainKHR`
pub unsafe fn destroy(v: &Vulkan, a: &Arguments) -> u64 {
    // The list is free while the thread ends.
    let gone = v.swapchains.lock().remove(&a.wide(1));
    drop(gone);
    0
}

fn find(v: &Vulkan, number: u64) -> Option<Arc<Swapchain>> {
    v.swapchains.lock().get(&number).cloned()
}

/// `vkGetSwapchainImagesKHR`
pub unsafe fn images(v: &Vulkan, a: &Arguments) -> u64 {
    let Some(swapchain) = find(v, a.wide(1)) else { return result(vk::Result::ERROR_SURFACE_LOST_KHR) };
    let all: Vec<_> = swapchain.own.pictures.iter().map(|p| p.image).collect();
    // SAFETY: the app gives both addresses.
    result(unsafe { lists::give(&all, a.address(2), a.address(3)) })
}

/// # Safety
///
/// `to` has room for a number, and the other objects are those of the app.
unsafe fn take(
    v: &Vulkan,
    number: u64,
    nanos: u64,
    semaphore: vk::Semaphore,
    fence: vk::Fence,
    to: *mut u32,
) -> u64 {
    let Some(swapchain) = find(v, number) else { return result(vk::Result::ERROR_SURFACE_LOST_KHR) };
    let own = &swapchain.own;
    let taken = own.next(nanos).and_then(|index| own.tell(semaphore, fence).map(|()| index));
    match taken {
        Ok(index) => {
            // SAFETY: by the promise of the caller.
            unsafe { to.write(index) };
            result(vk::Result::SUCCESS)
        }
        Err(e) => result(e),
    }
}

/// `vkAcquireNextImageKHR`
pub unsafe fn acquire(v: &Vulkan, a: &Arguments) -> u64 {
    // SAFETY: the app gives the objects and the address.
    unsafe { take(v, a.wide(1), a.wide(2), handle(a.wide(3)), handle(a.wide(4)), a.address(5)) }
}

/// `vkAcquireNextImage2KHR`
pub unsafe fn acquire_with_group(v: &Vulkan, a: &Arguments) -> u64 {
    // SAFETY: as above.
    unsafe {
        let info = &*a.address::<vk::AcquireNextImageInfoKHR<'_>>(1);
        let number = vk::Handle::as_raw(info.swapchain);
        take(v, number, info.timeout, info.semaphore, info.fence, a.address(2))
    }
}

/// `vkQueuePresentKHR`
pub unsafe fn present(v: &Vulkan, a: &Arguments) -> u64 {
    // SAFETY: the app gives the structure with its lists, which stay during the call.
    let (info, swapchains, indices, mut waits) = unsafe {
        let info = &*a.address::<vk::PresentInfoKHR<'_>>(1);
        let count = info.swapchain_count;
        let waits = lists::read(info.p_wait_semaphores, info.wait_semaphore_count);
        (info, lists::read(info.p_swapchains, count), lists::read(info.p_image_indices, count), waits)
    };
    let queue = v.queues.lock().get(&handle(a.wide(0))).cloned();
    let Some(queue) = queue else { return result(vk::Result::ERROR_DEVICE_LOST) };
    let mut all = vk::Result::SUCCESS;
    let mut paced = None;
    for (i, (swapchain, index)) in swapchains.iter().zip(indices).enumerate() {
        let shown = match find(v, vk::Handle::as_raw(*swapchain)) {
            // The first copy waits for the work of the app.
            Some(s) => s.own.copy(&queue, *index, std::mem::take(&mut waits)).map(|()| {
                if let Some(jobs) = &*s.jobs.lock() {
                    let _ = jobs.send(*index);
                }
                paced = Some(s.clone()).filter(|s| s.own.is_paced);
            }),
            None => Err(vk::Result::ERROR_SURFACE_LOST_KHR),
        };
        let one = shown.err().unwrap_or(vk::Result::SUCCESS);
        if !info.p_results.is_null() {
            // SAFETY: the app gives room for the result of each swapchain.
            unsafe { info.p_results.add(i).write(one) };
        }
        if one != vk::Result::SUCCESS {
            all = one;
        }
    }
    if let Some(swapchain) = paced {
        swapchain.own.window.pace();
    }
    result(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_pixels_become_wide() {
        let pixels: Vec<u8> =
            [0xf800u16, 0x07e0, 0x001f, 0xffff, 0x8410].iter().flat_map(|p| p.to_le_bytes()).collect();
        let wide = widen(&pixels);
        let wanted =
            [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [255; 4], [132, 130, 132, 255]].concat();
        assert_eq!(wide, wanted);
    }
}
