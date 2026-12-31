//! The files that the page has downloaded.

#[link(wasm_import_module = "bareapk")]
unsafe extern "C" {
    /// Writes all names with a line end between them, and says how many bytes that is. `-n` when n bytes are needed.
    fn file_list(at: *mut u8, room: usize) -> i32;
    fn file_size(name: *const u8, len: usize) -> i64;
    fn file_read(name: *const u8, len: usize, offset: i64, at: *mut u8, count: usize) -> i64;
}

pub fn names() -> Vec<String> {
    let mut room = Vec::new();
    // SAFETY: the page writes nothing when the room is too small.
    let needed = unsafe { file_list(room.as_mut_ptr(), 0) }.unsigned_abs() as usize;
    room.resize(needed, 0);
    // SAFETY: the pointer and the length are those of `room`.
    let count = unsafe { file_list(room.as_mut_ptr(), room.len()) };
    room.truncate(usize::try_from(count).unwrap_or(0));
    String::from_utf8_lossy(&room).lines().filter(|name| !name.is_empty()).map(str::to_owned).collect()
}

/// None when the page has no such file.
pub fn size(name: &str) -> Option<u64> {
    // SAFETY: the pointer and the length are those of `name`.
    u64::try_from(unsafe { file_size(name.as_ptr(), name.len()) }).ok()
}

/// Fills the start of `to`, and says how much. None when the page could not load the file. It can wait for the network.
pub fn read(name: &str, to: &mut [u8], at: u64) -> Option<usize> {
    let at = i64::try_from(at).ok()?;
    // SAFETY: the pointers and the lengths are those of `name` and `to`.
    let count = unsafe { file_read(name.as_ptr(), name.len(), at, to.as_mut_ptr(), to.len()) };
    usize::try_from(count).ok()
}
