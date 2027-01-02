//! Pictures in ETC2 and ASTC. Each phone reads them, and most cards of computers do not. Then the card has a plain picture in their
//! place, and the blocks are unpacked when the app sends the commands that copy them.
//!
//! - `cards` says that the card has these formats.
//! - `images` makes plain pictures.
//! - `memory` knows where the processor finds the bytes of a buffer.
//! - `copies` unpacks blocks for the copies of a command buffer.

mod cards;
mod copies;
mod images;
mod memory;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use ash::vk;
use parking_lot::Mutex;

use crate::call::Arguments;
use crate::functions::{Next, Vulkan};

pub use cards::Lacks;
pub use copies::Room;

/// A function that runs in place of one of the computer, and calls that one where it needs it.
pub type Around = unsafe fn(&Vulkan, &Arguments, &Next<'_>) -> u64;

/// How the colors lie in the blocks of a picture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Blocks {
    Etc2Rgb,
    Etc2RgbA1,
    Etc2Rgba,
    /// One number of eleven bits, or two. True is for numbers with a sign.
    EacR(bool),
    EacRg(bool),
    /// Width and height of a block.
    Astc(u8, u8),
}

impl Blocks {
    /// Width, height and bytes of a block.
    fn size(self) -> (usize, usize, usize) {
        match self {
            Self::Etc2Rgb | Self::Etc2RgbA1 | Self::EacR(_) => (4, 4, 8),
            Self::Etc2Rgba | Self::EacRg(_) => (4, 4, 16),
            Self::Astc(width, height) => (width.into(), height.into(), 16),
        }
    }

    /// Bytes of a pixel after unpacking.
    fn bytes(self) -> usize {
        if matches!(self, Self::EacR(_)) { 2 } else { 4 }
    }
}

/// Unpacks a picture with this width and height. Colors become four bytes for each pixel, and numbers of eleven bits become floats
/// of 16 bits. `srgb` is for colors on the curve of a screen, which stay as they are.
pub type Unpack = fn(blocks: Blocks, width: usize, height: usize, bytes: &[u8], srgb: bool) -> Vec<u8>;

/// The plain picture in place of one with blocks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Plain {
    blocks: Blocks,
    srgb: bool,
    format: vk::Format,
}

/// The blocks of a format, and the format of the plain picture. None for all other formats.
fn plain(format: vk::Format) -> Option<Plain> {
    const SIZES: [(u8, u8); 14] = [
        (4, 4),
        (5, 4),
        (5, 5),
        (6, 5),
        (6, 6),
        (8, 5),
        (8, 6),
        (8, 8),
        (10, 5),
        (10, 6),
        (10, 8),
        (10, 10),
        (12, 10),
        (12, 12),
    ];
    let color = |blocks, srgb| {
        let format = if srgb { vk::Format::R8G8B8A8_SRGB } else { vk::Format::R8G8B8A8_UNORM };
        Some(Plain { blocks, srgb, format })
    };
    let first = vk::Format::ASTC_4X4_UNORM_BLOCK.as_raw();
    match format {
        vk::Format::ETC2_R8G8B8_UNORM_BLOCK => color(Blocks::Etc2Rgb, false),
        vk::Format::ETC2_R8G8B8_SRGB_BLOCK => color(Blocks::Etc2Rgb, true),
        vk::Format::ETC2_R8G8B8A1_UNORM_BLOCK => color(Blocks::Etc2RgbA1, false),
        vk::Format::ETC2_R8G8B8A1_SRGB_BLOCK => color(Blocks::Etc2RgbA1, true),
        vk::Format::ETC2_R8G8B8A8_UNORM_BLOCK => color(Blocks::Etc2Rgba, false),
        vk::Format::ETC2_R8G8B8A8_SRGB_BLOCK => color(Blocks::Etc2Rgba, true),
        vk::Format::EAC_R11_UNORM_BLOCK | vk::Format::EAC_R11_SNORM_BLOCK => {
            let blocks = Blocks::EacR(format == vk::Format::EAC_R11_SNORM_BLOCK);
            Some(Plain { blocks, srgb: false, format: vk::Format::R16_SFLOAT })
        }
        vk::Format::EAC_R11G11_UNORM_BLOCK | vk::Format::EAC_R11G11_SNORM_BLOCK => {
            let blocks = Blocks::EacRg(format == vk::Format::EAC_R11G11_SNORM_BLOCK);
            Some(Plain { blocks, srgb: false, format: vk::Format::R16G16_SFLOAT })
        }
        // Each size has a format for both curves, one after the other.
        _ => {
            let place = usize::try_from(format.as_raw() - first).ok()?;
            let (width, height) = *SIZES.get(place / 2)?;
            color(Blocks::Astc(width, height), place % 2 == 1)
        }
    }
}

/// What has to be known about the objects of the app.
#[derive(Default)]
pub struct Packed {
    /// A device lacks a format. Without one, nobody looks into the lists.
    is_on: AtomicBool,
    images: Mutex<HashMap<vk::Image, images::Image>>,
    /// Memory that the processor sees, with its address.
    memory: Mutex<HashMap<vk::DeviceMemory, usize>>,
    /// The memory of each buffer, and the place there.
    buffers: Mutex<HashMap<vk::Buffer, (vk::DeviceMemory, u64)>>,
    commands: Mutex<HashMap<vk::CommandBuffer, copies::Commands>>,
}

impl Packed {
    /// Begins to follow the objects of the app, for a device that lacks a format.
    pub fn turn_on(&self) {
        self.is_on.store(true, Ordering::Relaxed);
    }

    fn is_on(&self) -> bool {
        self.is_on.load(Ordering::Relaxed)
    }

    /// Forgets what belongs to a device that ends.
    pub fn forget(&self, device: vk::Device) {
        self.commands.lock().retain(|_, c| {
            let stays = c.device() != device;
            if !stays {
                c.clear();
            }
            stays
        });
    }
}

/// The function that runs in place of one of the computer.
pub fn around(name: &str) -> Option<Around> {
    Some(match name.strip_suffix("KHR").unwrap_or(name) {
        "vkGetPhysicalDeviceFeatures" => cards::features,
        "vkGetPhysicalDeviceFeatures2" => cards::features_2,
        "vkGetPhysicalDeviceFormatProperties" => cards::format,
        "vkGetPhysicalDeviceFormatProperties2" => cards::format_2,
        "vkGetPhysicalDeviceImageFormatProperties" => cards::image_format,
        "vkGetPhysicalDeviceImageFormatProperties2" => cards::image_format_2,
        "vkCreateImage" => images::create,
        "vkDestroyImage" => images::destroy,
        "vkCreateImageView" => images::view,
        "vkGetDeviceImageMemoryRequirements" => images::requirements,
        "vkMapMemory" => memory::map,
        "vkUnmapMemory" => memory::unmap,
        "vkFreeMemory" => memory::free,
        "vkBindBufferMemory" => memory::bind,
        "vkBindBufferMemory2" => memory::bind_all,
        "vkDestroyBuffer" => memory::destroy_buffer,
        "vkAllocateCommandBuffers" => copies::allocate,
        "vkFreeCommandBuffers" => copies::free,
        "vkBeginCommandBuffer" | "vkResetCommandBuffer" => copies::begin,
        "vkResetCommandPool" => copies::reset_pool,
        "vkDestroyCommandPool" => copies::destroy_pool,
        "vkCmdExecuteCommands" => copies::execute,
        "vkCmdCopyBufferToImage" => copies::copy,
        "vkCmdCopyBufferToImage2" => copies::copy_2,
        "vkCmdCopyImageToBuffer" => copies::copy_back,
        "vkCmdCopyImageToBuffer2" => copies::copy_back_2,
        "vkQueueSubmit" => copies::submit,
        "vkQueueSubmit2" => copies::submit_2,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_format_of_phones_has_a_plain_one() {
        let of = |format| plain(format).map(|p| (p.blocks, p.srgb, p.format));
        let (color, curve) = (vk::Format::R8G8B8A8_UNORM, vk::Format::R8G8B8A8_SRGB);
        assert_eq!(of(vk::Format::ETC2_R8G8B8A1_SRGB_BLOCK), Some((Blocks::Etc2RgbA1, true, curve)));
        assert_eq!(of(vk::Format::ASTC_4X4_UNORM_BLOCK), Some((Blocks::Astc(4, 4), false, color)));
        assert_eq!(of(vk::Format::ASTC_10X8_SRGB_BLOCK), Some((Blocks::Astc(10, 8), true, curve)));
        assert_eq!(of(vk::Format::ASTC_12X12_SRGB_BLOCK), Some((Blocks::Astc(12, 12), true, curve)));
        assert_eq!(
            of(vk::Format::EAC_R11G11_SNORM_BLOCK),
            Some((Blocks::EacRg(true), false, vk::Format::R16G16_SFLOAT))
        );
        for other in [color, vk::Format::BC1_RGB_UNORM_BLOCK, vk::Format::G8B8G8R8_422_UNORM] {
            assert_eq!(plain(other), None);
        }
    }
}
