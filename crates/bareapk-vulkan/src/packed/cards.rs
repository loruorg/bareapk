//! What a card says about the formats that it lacks.

use ash::vk;

use super::{Blocks, Plain, plain};
use crate::call::Arguments;
use crate::functions::{Next, Vulkan};
use crate::host::handle;
use crate::instance::{self, result};
use crate::lists;

/// What a plain picture can do in place of one with blocks.
const CAN: vk::FormatFeatureFlags = vk::FormatFeatureFlags::from_raw(
    vk::FormatFeatureFlags::SAMPLED_IMAGE.as_raw()
        | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR.as_raw()
        | vk::FormatFeatureFlags::BLIT_SRC.as_raw()
        | vk::FormatFeatureFlags::TRANSFER_SRC.as_raw()
        | vk::FormatFeatureFlags::TRANSFER_DST.as_raw(),
);
/// What such a picture can be made for.
const USES: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::SAMPLED.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw()
        | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

/// The formats of phones that a card does not have.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Lacks {
    etc2: bool,
    astc: bool,
}

impl Lacks {
    fn new(features: &vk::PhysicalDeviceFeatures) -> Self {
        Self {
            etc2: features.texture_compression_etc2 == vk::FALSE,
            astc: features.texture_compression_astc_ldr == vk::FALSE,
        }
    }

    /// Those of a card. A card without an instance lacks nothing that anybody could ask for.
    ///
    /// # Safety
    ///
    /// The card is one of the last instance.
    pub unsafe fn of(v: &Vulkan, card: vk::PhysicalDevice) -> Self {
        let Some(instance) = v.instances.lock().last().copied() else { return Self::default() };
        // SAFETY: by the promise of the caller.
        Self::new(&unsafe { instance::of(v, instance).get_physical_device_features(card) })
    }

    pub fn is_any(self) -> bool {
        self.etc2 || self.astc
    }

    /// The plain format, when the card needs one in place of `format`.
    pub(super) fn plain(self, format: vk::Format) -> Option<Plain> {
        plain(format).filter(|p| if matches!(p.blocks, Blocks::Astc(..)) { self.astc } else { self.etc2 })
    }

    /// Takes away the wishes that the card would refuse.
    pub fn clear(self, features: &mut vk::PhysicalDeviceFeatures) {
        if self.etc2 {
            features.texture_compression_etc2 = vk::FALSE;
        }
        if self.astc {
            features.texture_compression_astc_ldr = vk::FALSE;
        }
    }
}

fn complete(features: &mut vk::PhysicalDeviceFeatures) {
    features.texture_compression_etc2 = vk::TRUE;
    features.texture_compression_astc_ldr = vk::TRUE;
}

/// `vkGetPhysicalDeviceFeatures`
pub unsafe fn features(_: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the address, and the computer writes there.
    unsafe {
        next.call(a);
        complete(&mut *a.address(1));
    }
    0
}

/// `vkGetPhysicalDeviceFeatures2`
pub unsafe fn features_2(_: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: as above.
    unsafe {
        next.call(a);
        complete(&mut (*a.address::<vk::PhysicalDeviceFeatures2<'_>>(1)).features);
    }
    0
}

fn limit(p: &mut vk::FormatProperties) {
    *p = vk::FormatProperties {
        optimal_tiling_features: p.optimal_tiling_features & CAN,
        ..Default::default()
    };
}

/// `vkGetPhysicalDeviceFormatProperties`
pub unsafe fn format(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    let format = vk::Format::from_raw(a.number(1) as i32);
    // SAFETY: the app gives the card and the address.
    unsafe {
        let Some(plain) = Lacks::of(v, handle(a.wide(0))).plain(format) else { return next.call(a) };
        next.call(&a.with(1, plain.format.as_raw() as u32 as u64));
        limit(&mut *a.address(2));
    }
    0
}

/// `vkGetPhysicalDeviceFormatProperties2`
pub unsafe fn format_2(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    let format = vk::Format::from_raw(a.number(1) as i32);
    // SAFETY: the app gives the card and the address of the structure with its chain.
    unsafe {
        let Some(plain) = Lacks::of(v, handle(a.wide(0))).plain(format) else { return next.call(a) };
        next.call(&a.with(1, plain.format.as_raw() as u32 as u64));
        let out = &mut *a.address::<vk::FormatProperties2<'_>>(2);
        limit(&mut out.format_properties);
        let more = lists::find(out.p_next, vk::StructureType::FORMAT_PROPERTIES_3);
        if let Some(more) = more.cast::<vk::FormatProperties3<'_>>().as_mut() {
            more.linear_tiling_features = Default::default();
            more.buffer_features = Default::default();
            let can = vk::FormatFeatureFlags2::from_raw(CAN.as_raw().into());
            more.optimal_tiling_features &= can;
        }
    }
    0
}

/// Whether a plain picture can be all that the app wants.
fn is_possible(
    kind: vk::ImageType,
    tiling: vk::ImageTiling,
    usage: vk::ImageUsageFlags,
    flags: vk::ImageCreateFlags,
) -> bool {
    let fits = USES.contains(usage) || flags.contains(vk::ImageCreateFlags::EXTENDED_USAGE);
    kind == vk::ImageType::TYPE_2D && tiling == vk::ImageTiling::OPTIMAL && fits
}

/// `vkGetPhysicalDeviceImageFormatProperties`
pub unsafe fn image_format(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    let format = vk::Format::from_raw(a.number(1) as i32);
    // SAFETY: the app gives the card and the address.
    unsafe {
        let Some(plain) = Lacks::of(v, handle(a.wide(0))).plain(format) else { return next.call(a) };
        let (kind, tiling) =
            (vk::ImageType::from_raw(a.number(2) as i32), vk::ImageTiling::from_raw(a.number(3) as i32));
        let usage = vk::ImageUsageFlags::from_raw(a.number(4));
        let flags = vk::ImageCreateFlags::from_raw(a.number(5));
        if !is_possible(kind, tiling, usage, flags) {
            return result(vk::Result::ERROR_FORMAT_NOT_SUPPORTED);
        }
        let flags = flags & !vk::ImageCreateFlags::BLOCK_TEXEL_VIEW_COMPATIBLE;
        let own = a.with(1, plain.format.as_raw() as u32 as u64).with(5, flags.as_raw().into());
        let answer = next.call(&own);
        (*a.address::<vk::ImageFormatProperties>(6)).sample_counts = vk::SampleCountFlags::TYPE_1;
        answer
    }
}

/// `vkGetPhysicalDeviceImageFormatProperties2`
pub unsafe fn image_format_2(v: &Vulkan, a: &Arguments, next: &Next<'_>) -> u64 {
    // SAFETY: the app gives the card and both structures, which stay during the call.
    unsafe {
        let info = &*a.address::<vk::PhysicalDeviceImageFormatInfo2<'_>>(1);
        let Some(plain) = Lacks::of(v, handle(a.wide(0))).plain(info.format) else { return next.call(a) };
        if !is_possible(info.ty, info.tiling, info.usage, info.flags) {
            return result(vk::Result::ERROR_FORMAT_NOT_SUPPORTED);
        }
        let flags = info.flags & !vk::ImageCreateFlags::BLOCK_TEXEL_VIEW_COMPATIBLE;
        let own = vk::PhysicalDeviceImageFormatInfo2 { format: plain.format, flags, ..*info };
        let answer = next.call(&a.with(1, &raw const own as u64));
        let out = &mut (*a.address::<vk::ImageFormatProperties2<'_>>(2)).image_format_properties;
        out.sample_counts = vk::SampleCountFlags::TYPE_1;
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_a_card_lacks_is_plain() {
        let features =
            vk::PhysicalDeviceFeatures { texture_compression_etc2: vk::TRUE, ..Default::default() };
        let lacks = Lacks::new(&features);
        assert!(lacks.is_any());
        assert!(lacks.plain(vk::Format::ETC2_R8G8B8_UNORM_BLOCK).is_none());
        assert!(lacks.plain(vk::Format::ASTC_6X6_UNORM_BLOCK).is_some());
        let mut wishes = vk::PhysicalDeviceFeatures::default();
        complete(&mut wishes);
        lacks.clear(&mut wishes);
        assert_eq!(
            (wishes.texture_compression_etc2, wishes.texture_compression_astc_ldr),
            (vk::TRUE, vk::FALSE)
        );
    }

    #[test]
    fn a_plain_picture_is_only_read() {
        let (two, best) = (vk::ImageType::TYPE_2D, vk::ImageTiling::OPTIMAL);
        let none = vk::ImageCreateFlags::empty();
        assert!(is_possible(two, best, USES, none));
        assert!(!is_possible(two, vk::ImageTiling::LINEAR, USES, none));
        assert!(!is_possible(two, best, vk::ImageUsageFlags::STORAGE, none));
    }
}
