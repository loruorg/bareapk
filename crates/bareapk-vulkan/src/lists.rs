//! Lists in the way of Vulkan: first the app asks for their length, then it gives room.

use ash::vk;

/// Writes a list where the app wants it. `count` points at the room, and gets the number of elements.
///
/// # Safety
///
/// `count` is an address of a number, and `to` is null or has room for that many elements.
pub unsafe fn give<T: Copy>(list: &[T], count: *mut u32, to: *mut T) -> vk::Result {
    // SAFETY: by the promise of the caller.
    unsafe {
        if to.is_null() {
            count.write(list.len() as u32);
            return vk::Result::SUCCESS;
        }
        let room = (count.read() as usize).min(list.len());
        std::ptr::copy_nonoverlapping(list.as_ptr(), to, room);
        count.write(room as u32);
        if room < list.len() { vk::Result::INCOMPLETE } else { vk::Result::SUCCESS }
    }
}

/// The elements at an address. A list without elements can have any address.
///
/// # Safety
///
/// `at` has `count` elements that stay for `'a`.
pub unsafe fn read<'a, T>(at: *const T, count: u32) -> &'a [T] {
    if count == 0 || at.is_null() {
        return &[];
    }
    // SAFETY: by the promise of the caller.
    unsafe { std::slice::from_raw_parts(at, count as usize) }
}

/// Room for elements at an address. A list without elements can have any address.
///
/// # Safety
///
/// `at` has room for `count` elements that nobody else uses for `'a`, and each content of it is one of `T`.
pub unsafe fn room<'a, T>(at: *mut T, count: u32) -> &'a mut [T] {
    if count == 0 || at.is_null() {
        return &mut [];
    }
    // SAFETY: by the promise of the caller.
    unsafe { std::slice::from_raw_parts_mut(at, count as usize) }
}

/// The structure of a kind in a chain, or null.
///
/// # Safety
///
/// `chain` is null, or a chain of structures as Vulkan has them.
pub unsafe fn find(chain: *const std::ffi::c_void, kind: vk::StructureType) -> *mut std::ffi::c_void {
    let mut at = chain.cast::<vk::BaseOutStructure<'_>>().cast_mut();
    // SAFETY: by the promise of the caller.
    unsafe {
        while !at.is_null() && (*at).s_type != kind {
            at = (*at).p_next;
        }
    }
    at.cast()
}

/// A chain without its first structure, if that has this kind.
///
/// # Safety
///
/// As for [`find`].
pub unsafe fn without_first(
    chain: *const std::ffi::c_void,
    kind: vk::StructureType,
) -> *const std::ffi::c_void {
    let first = chain.cast::<vk::BaseInStructure<'_>>();
    // SAFETY: by the promise of the caller.
    match unsafe { first.as_ref() } {
        Some(first) if first.s_type == kind => first.p_next.cast(),
        _ => chain,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structures_are_found_in_their_chain() {
        let last = vk::FormatProperties3::default();
        let first = vk::ImageFormatListCreateInfo { p_next: (&raw const last).cast(), ..Default::default() };
        let (chain, kind) = ((&raw const first).cast(), first.s_type);
        // SAFETY: both structures stay until the end.
        unsafe {
            assert_eq!(find(chain, last.s_type).cast_const(), (&raw const last).cast());
            assert!(find(chain, vk::StructureType::SUBMIT_INFO).is_null());
            assert_eq!(without_first(chain, kind), (&raw const last).cast());
            assert_eq!(without_first(chain, last.s_type), chain);
            assert!(without_first(std::ptr::null(), kind).is_null());
        }
    }

    #[test]
    fn a_list_comes_in_two_calls() {
        let (mut count, mut room) = (9, [0; 2]);
        // SAFETY: both addresses have what the function wants.
        unsafe {
            assert_eq!(give(&[5, 6, 7], &mut count, std::ptr::null_mut()), vk::Result::SUCCESS);
            assert_eq!(count, 3);
            count = 2;
            assert_eq!(give(&[5, 6, 7], &mut count, room.as_mut_ptr()), vk::Result::INCOMPLETE);
            assert_eq!((count, room), (2, [5, 6]));
            assert_eq!(give(&[8], &mut count, room.as_mut_ptr()), vk::Result::SUCCESS);
            assert_eq!((count, room), (1, [8, 6]));
            assert!(read::<u8>(std::ptr::null(), 3).is_empty());
        }
    }
}
