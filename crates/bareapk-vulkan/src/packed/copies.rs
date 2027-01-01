//! Copies of blocks into plain pictures.
//!
//! An app can record a copy before it writes the bytes. So the copy takes them from memory of our own, and that is filled when the
//! app sends the commands.

use std::sync::Arc;

use ash::vk;

use super::images::Image;
use super::{Blocks, Unpack};
use crate::call::Arguments;
use crate::device::{Device, allocate as allocate_memory};
use crate::functions::{Next, Vulkan};
use crate::host::handle;
use crate::lists;

/// Memory for unpacked pixels comes in parts of at least this size, because a device has a limit for their number.
const ROOM: u64 = 4 << 20;
/// Parts that a device keeps for the next copies.
const KEPT: usize = 4;
/// Fewer pixels are unpacked faster without other threads.
const LARGE: usize = 1 << 18;
const MOST_THREADS: usize = 8;

/// The commands of the app in one buffer, as far as they matter here.
pub struct Commands {
    device: Arc<Device>,
    pool: vk::CommandPool,
    jobs: Vec<Arc<Job>>,
    rooms: Vec<Room>,
    /// Buffers that run inside of this one.
    inner: Vec<vk::CommandBuffer>,
}

/// Memory that the processor writes and the card copies from.
pub struct Room {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    bytes: *mut u8,
    size: u64,
    used: u64,
}

// SAFETY: the address stays the same as long as the room. A room belongs to one command buffer, which one thread uses at a time.
unsafe impl Send for Room {}

/// One level of one layer that has to be unpacked.
struct Job {
    memory: vk::DeviceMemory,
    /// The first block in the memory.
    from: u64,
    /// Bytes from one row of blocks to the next.
    row: usize,
    blocks: Blocks,
    srgb: bool,
    width: usize,
    height: usize,
    to: *mut u8,
}

// SAFETY: the address is that of a room, which lives until the app begins the commands again. Nobody writes there but the one who
// sends the commands.
unsafe impl Send for Job {}
// SAFETY: as above.
unsafe impl Sync for Job {}

impl Room {
    fn new(device: &Device, size: u64) -> Result<Self, vk::Result> {
        let f = &device.functions;
        let size = size.max(ROOM);
        let info = vk::BufferCreateInfo::default().size(size).usage(vk::BufferUsageFlags::TRANSFER_SRC);
        // SAFETY: what is made here belongs to this room, and goes when a step fails.
        unsafe {
            let buffer = f.create_buffer(&info, None)?;
            let needs = f.get_buffer_memory_requirements(buffer);
            let seen = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let memory =
                allocate_memory(device, needs, &[seen]).inspect_err(|_| f.destroy_buffer(buffer, None))?;
            let mapped = f
                .bind_buffer_memory(buffer, memory, 0)
                .and_then(|()| f.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()));
            let bytes = mapped.inspect_err(|_| {
                f.destroy_buffer(buffer, None);
                f.free_memory(memory, None);
            })?;
            Ok(Self { buffer, memory, bytes: bytes.cast(), size, used: 0 })
        }
    }

    /// # Safety
    ///
    /// The card does not read there any more.
    pub unsafe fn end(self, f: &ash::Device) {
        // SAFETY: by the promise of the caller.
        unsafe {
            f.destroy_buffer(self.buffer, None);
            f.free_memory(self.memory, None);
        }
    }
}

impl Commands {
    pub fn device(&self) -> vk::Device {
        self.device.functions.handle()
    }

    /// Forgets the commands. The card has done them, or never gets them.
    pub fn clear(&mut self) {
        self.jobs.clear();
        self.inner.clear();
        let mut free = self.device.rooms.lock();
        for mut room in self.rooms.drain(..) {
            if free.len() < KEPT && room.size == ROOM {
                room.used = 0;
                free.push(room);
            } else {
                // SAFETY: the card has done the commands.
                unsafe { room.end(&self.device.functions) };
            }
        }
    }

    /// Room for so many bytes: the buffer, the place there, and the address.
    fn take(&mut self, size: u64) -> Result<(vk::Buffer, u64, *mut u8), vk::Result> {
        let fits = |room: &Room| room.size - room.used >= size;
        if !self.rooms.last().is_some_and(fits) {
            let known = if size <= ROOM { self.device.rooms.lock().pop() } else { None };
            let room = known.map_or_else(|| Room::new(&self.device, size), Ok)?;
            self.rooms.push(room);
        }
        let room = self.rooms.last_mut().ok_or(vk::Result::ERROR_OUT_OF_HOST_MEMORY)?;
        let at = room.used;
        room.used = (at + size).next_multiple_of(16).min(room.size);
        // SAFETY: the room has this many bytes behind its address.
        Ok((room.buffer, at, unsafe { room.bytes.add(at as usize) }))
    }
}

/// `vkAllocateCommandBuffers`
pub unsafe fn allocate(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the structure and room for the handles.
    unsafe {
        let answer = next.call(a);
        let device = v.device(a.wide(0)).filter(|d| d.lacks.is_any());
        if let Some(device) = device.filter(|_| answer == 0) {
            let info = &*a.address::<vk::CommandBufferAllocateInfo<'_>>(1);
            let new = lists::read(a.address::<vk::CommandBuffer>(2), info.command_buffer_count);
            let (pool, mut all) = (info.command_pool, v.packed.commands.lock());
            for buffer in new {
                let (jobs, rooms, inner) = Default::default();
                all.insert(*buffer, Commands { device: device.clone(), pool, jobs, rooms, inner });
            }
        }
        answer
    }
}

/// `vkFreeCommandBuffers`
pub unsafe fn free(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the list.
    unsafe {
        if v.packed.is_on() {
            let mut all = v.packed.commands.lock();
            for buffer in lists::read(a.address::<vk::CommandBuffer>(3), a.number(2)) {
                if let Some(mut gone) = all.remove(buffer) {
                    gone.clear();
                }
            }
        }
        next.call(a)
    }
}

/// `vkBeginCommandBuffer` and `vkResetCommandBuffer`
pub unsafe fn begin(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    if v.packed.is_on()
        && let Some(own) = v.packed.commands.lock().get_mut(&handle(a.wide(0)))
    {
        own.clear();
    }
    // SAFETY: the arguments are those of the app.
    unsafe { next.call(a) }
}

/// `vkResetCommandPool`
pub unsafe fn reset_pool(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    if v.packed.is_on() {
        let pool = handle(a.wide(1));
        v.packed.commands.lock().values_mut().filter(|c| c.pool == pool).for_each(Commands::clear);
    }
    // SAFETY: as above.
    unsafe { next.call(a) }
}

/// `vkDestroyCommandPool`
pub unsafe fn destroy_pool(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    if v.packed.is_on() {
        let pool: vk::CommandPool = handle(a.wide(1));
        v.packed.commands.lock().retain(|_, c| {
            if c.pool == pool {
                c.clear();
            }
            c.pool != pool
        });
    }
    // SAFETY: as above.
    unsafe { next.call(a) }
}

/// `vkCmdExecuteCommands`
pub unsafe fn execute(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the list.
    unsafe {
        if v.packed.is_on() {
            let inner = lists::read(a.address::<vk::CommandBuffer>(2), a.number(1));
            if let Some(own) = v.packed.commands.lock().get_mut(&handle(a.wide(0))) {
                own.inner.extend_from_slice(inner);
            }
        }
        next.call(a)
    }
}

fn image(v: &Vulkan, image: vk::Image) -> Option<Image> {
    if !v.packed.is_on() {
        return None;
    }
    v.packed.images.lock().get(&image).copied()
}

/// `vkCmdCopyBufferToImage`
pub unsafe fn copy(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    let Some(image) = image(v, handle(a.wide(2))) else {
        // SAFETY: the arguments are those of the app.
        return unsafe { next.call(a) };
    };
    // SAFETY: the app gives the list.
    let regions = unsafe { lists::read(a.address::<vk::BufferImageCopy>(5), a.number(4)) };
    let layout = vk::ImageLayout::from_raw(a.number(3) as i32);
    record(v, handle(a.wide(0)), handle(a.wide(1)), &image, handle(a.wide(2)), layout, regions);
    0
}

/// `vkCmdCopyBufferToImage2`
pub unsafe fn copy_2(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the structure and its list.
    unsafe {
        let info = &*a.address::<vk::CopyBufferToImageInfo2<'_>>(1);
        let Some(image) = image(v, info.dst_image) else { return next.call(a) };
        let regions = lists::read(info.p_regions, info.region_count).iter().map(|r| vk::BufferImageCopy {
            buffer_offset: r.buffer_offset,
            buffer_row_length: r.buffer_row_length,
            buffer_image_height: r.buffer_image_height,
            image_subresource: r.image_subresource,
            image_offset: r.image_offset,
            image_extent: r.image_extent,
        });
        let regions: Vec<_> = regions.collect();
        let commands = handle(a.wide(0));
        record(v, commands, info.src_buffer, &image, info.dst_image, info.dst_image_layout, &regions);
    }
    0
}

/// `vkCmdCopyImageToBuffer`
pub unsafe fn copy_back(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    if image(v, handle(a.wide(1))).is_some() {
        v.say("a copy of a compressed picture back into a buffer");
        return 0;
    }
    // SAFETY: the arguments are those of the app.
    unsafe { next.call(a) }
}

/// `vkCmdCopyImageToBuffer2`
pub unsafe fn copy_back_2(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the structure.
    unsafe {
        if image(v, (*a.address::<vk::CopyImageToBufferInfo2<'_>>(1)).src_image).is_some() {
            v.say("a copy of a compressed picture back into a buffer");
            return 0;
        }
        next.call(a)
    }
}

/// How the blocks of a region lie in a buffer: bytes of a row of blocks, and bytes of a layer.
fn strides(blocks: Blocks, region: &vk::BufferImageCopy) -> (usize, usize) {
    let (width, height, bytes) = blocks.size();
    let or = |given: u32, size: u32| if given == 0 { size } else { given } as usize;
    let row = or(region.buffer_row_length, region.image_extent.width).div_ceil(width) * bytes;
    let rows = or(region.buffer_image_height, region.image_extent.height).div_ceil(height);
    (row, row * rows)
}

/// Records the copy of unpacked pixels, and notes what has to be unpacked before the commands are sent.
fn record(
    v: &Vulkan,
    commands: vk::CommandBuffer,
    buffer: vk::Buffer,
    image: &Image,
    to: vk::Image,
    layout: vk::ImageLayout,
    regions: &[vk::BufferImageCopy],
) {
    let bound = v.packed.buffers.lock().get(&buffer).copied();
    let mut all = v.packed.commands.lock();
    let (Some(own), Some((memory, start))) = (all.get_mut(&commands), bound) else {
        return v.say("a compressed picture from a buffer without memory");
    };
    let plain = image.plain;
    for region in regions {
        let layers = region.image_subresource.layer_count;
        let (most_wide, most_high) = image.size(region.image_subresource.mip_level);
        // An app can name whole blocks where the level ends inside of one.
        let left = |most: u32, at: i32| most.saturating_sub(at.max(0) as u32);
        let width = region.image_extent.width.min(left(most_wide, region.image_offset.x));
        let height = region.image_extent.height.min(left(most_high, region.image_offset.y));
        let (row, layer) = strides(plain.blocks, region);
        let size = width as usize * height as usize * plain.blocks.bytes();
        if size == 0 || layers == 0 {
            continue;
        }
        let (room, at, bytes) = match own.take(size as u64 * u64::from(layers)) {
            Ok(taken) => taken,
            Err(e) => return v.say(&format!("memory for an unpacked picture ({e})")),
        };
        for i in 0..layers as usize {
            own.jobs.push(Arc::new(Job {
                memory,
                from: start + region.buffer_offset + (i * layer) as u64,
                row,
                blocks: plain.blocks,
                srgb: plain.srgb,
                width: width as usize,
                height: height as usize,
                // SAFETY: the room has the bytes of all layers.
                to: unsafe { bytes.add(i * size) },
            }));
        }
        let region = vk::BufferImageCopy {
            buffer_offset: at,
            buffer_row_length: 0,
            buffer_image_height: 0,
            image_extent: vk::Extent3D { width, height, depth: 1 },
            ..*region
        };
        // SAFETY: the app records commands into this buffer now, and the picture is one of the device.
        unsafe { own.device.functions.cmd_copy_buffer_to_image(commands, room, to, layout, &[region]) };
    }
}

impl Job {
    /// Unpacks the blocks. `base` is the address of the memory.
    ///
    /// # Safety
    ///
    /// The memory has the blocks, as the rules of Vulkan ask of the app.
    unsafe fn run(&self, base: usize, unpack: Unpack) {
        let (wide, high, bytes) = self.blocks.size();
        let rows = self.height.div_ceil(high);
        let tight = self.width.div_ceil(wide) * bytes;
        let stride = self.width * self.blocks.bytes();
        // SAFETY: by the promise of the caller. The last row can end before its stride.
        let (from, to) = unsafe {
            let from = (base as *const u8).add(self.from as usize);
            (
                std::slice::from_raw_parts(from, self.row * (rows - 1) + tight),
                std::slice::from_raw_parts_mut(self.to, stride * self.height),
            )
        };
        let one_row = |from: &[u8], to: &mut [u8]| {
            let pixels = unpack(self.blocks, self.width, to.len() / stride, &from[..tight], self.srgb);
            to.copy_from_slice(&pixels);
        };
        let threads = if self.width * self.height < LARGE {
            1
        } else {
            std::thread::available_parallelism().map_or(1, usize::from).min(MOST_THREADS)
        };
        let part = rows.div_ceil(threads);
        let parts = from.chunks(self.row * part).zip(to.chunks_mut(stride * high * part));
        let work = |from: &[u8], to: &mut [u8]| {
            from.chunks(self.row).zip(to.chunks_mut(stride * high)).for_each(|(from, to)| one_row(from, to));
        };
        if threads == 1 {
            parts.for_each(|(from, to)| work(from, to));
        } else {
            std::thread::scope(|s| {
                for (from, to) in parts {
                    s.spawn(|| work(from, to));
                }
            });
        }
    }
}

/// Unpacks all that these commands copy.
fn prepare(v: &Vulkan, buffers: impl Iterator<Item = vk::CommandBuffer>) {
    let mut jobs = Vec::new();
    {
        let all = v.packed.commands.lock();
        let mut open: Vec<_> = buffers.collect();
        while let Some(buffer) = open.pop() {
            if let Some(own) = all.get(&buffer) {
                jobs.extend(own.jobs.iter().cloned());
                // Commands inside of others have none inside of them.
                open.extend(&own.inner);
            }
        }
    }
    for job in jobs {
        let Some(base) = v.packed.memory.lock().get(&job.memory).copied() else {
            v.say("a compressed picture from memory that only the card sees");
            continue;
        };
        // SAFETY: an app that follows the rules of Vulkan has written the blocks before it sends the commands.
        unsafe { job.run(base, v.app.unpack) };
    }
}

/// `vkQueueSubmit`
pub unsafe fn submit(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the lists.
    unsafe {
        if v.packed.is_on() {
            let all = lists::read(a.address::<vk::SubmitInfo<'_>>(2), a.number(1));
            let buffers = all.iter().flat_map(|s| lists::read(s.p_command_buffers, s.command_buffer_count));
            prepare(v, buffers.copied());
        }
        next.call(a)
    }
}

/// `vkQueueSubmit2`
pub unsafe fn submit_2(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: as above.
    unsafe {
        if v.packed.is_on() {
            let all = lists::read(a.address::<vk::SubmitInfo2<'_>>(2), a.number(1));
            let buffers =
                all.iter().flat_map(|s| lists::read(s.p_command_buffer_infos, s.command_buffer_info_count));
            prepare(v, buffers.map(|b| b.command_buffer));
        }
        next.call(a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each pixel gets the first byte of its block, and its row there.
    fn unpack(blocks: Blocks, width: usize, height: usize, bytes: &[u8], _: bool) -> Vec<u8> {
        let (wide, high, size) = blocks.size();
        let pixel = |i: usize| {
            let (x, y) = (i % width, i / width);
            [bytes[y / high * width.div_ceil(wide) * size + x / wide * size], (y % high) as u8, 0, 255]
        };
        (0..width * height).flat_map(pixel).collect()
    }

    #[test]
    fn rows_of_blocks_are_found_in_wide_buffers() {
        for (width, height) in [(10usize, 7usize), (1024, 515)] {
            let blocks = Blocks::Etc2Rgba;
            let (columns, rows) = (width.div_ceil(4), height.div_ceil(4));
            // Two blocks more in each row than the picture has.
            let row = (columns + 2) * 16;
            let mut from = vec![99u8; 16 + row * (rows - 1) + columns * 16];
            (0..rows * columns)
                .for_each(|i| from[16 + i / columns * row + i % columns * 16] = (i % 251) as u8);
            let mut to = vec![0u8; width * height * 4];
            let memory = vk::DeviceMemory::null();
            let to_address = to.as_mut_ptr();
            let job = Job { memory, from: 16, row, blocks, srgb: false, width, height, to: to_address };
            // SAFETY: both lists have what the job names.
            unsafe { job.run(from.as_ptr() as usize, unpack) };
            for (x, y) in [(0, 0), (9, 6), (5, 3), (width - 1, height - 1)] {
                let at = (y * width + x) * 4;
                let block = y / 4 * columns + x / 4;
                assert_eq!(to[at..at + 4], [(block % 251) as u8, (y % 4) as u8, 0, 255], "{x} {y}");
            }
        }
    }

    #[test]
    fn regions_say_how_blocks_lie() {
        let extent = vk::Extent3D { width: 10, height: 9, depth: 1 };
        let mut region = vk::BufferImageCopy { image_extent: extent, ..Default::default() };
        assert_eq!(strides(Blocks::Etc2Rgb, &region), (24, 72));
        (region.buffer_row_length, region.buffer_image_height) = (64, 32);
        assert_eq!(strides(Blocks::Etc2Rgb, &region), (128, 1024));
        assert_eq!(strides(Blocks::Astc(8, 8), &region), (128, 512));
    }
}
