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

#[cfg(test)]
mod tests {
    use super::*;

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
