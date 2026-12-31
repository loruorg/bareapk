//! What the page gives to the program, besides the calls of WASI. The page has the other side in `site/src/demo/host`.

/// The functions of the page. All addresses are places in the memory of the program.
mod page {
    #[link(wasm_import_module = "bareapk")]
    unsafe extern "C" {
        pub fn take(at: *mut u8, room: usize, timeout_ms: i32) -> i32;
        pub fn tell(at: *const u8, len: usize, payload: *const u8, payload_len: usize);
        pub fn file_write(name: *const u8, name_len: usize, offset: u64, at: *const u8, len: usize) -> i64;
    }
}

/// Waits for the next message of the page.
pub fn take() -> Vec<u8> {
    const FOREVER: i32 = -1;
    let mut text = vec![0; 4096];
    loop {
        // SAFETY: the pointer and the length are those of `text`.
        let n = unsafe { page::take(text.as_mut_ptr(), text.len(), FOREVER) };
        if n > 0 {
            text.truncate(n as usize);
            return text;
        }
        // Below zero it is the length of a message that needs more room, and stays where it is.
        let room = text.len().max(n.unsigned_abs() as usize);
        text.resize(room, 0);
    }
}

/// Sends a message to the page, and the bytes that belong to it.
pub fn tell(text: &[u8], payload: &[u8]) {
    // SAFETY: both pointers have their lengths, and the page copies the bytes during the call.
    unsafe { page::tell(text.as_ptr(), text.len(), payload.as_ptr(), payload.len()) };
}

/// Gives the host a file, for a program that makes files in place of a session.
pub fn write(name: &str, bytes: &[u8]) -> Result<(), String> {
    const PART: usize = 1 << 20;
    for (i, part) in bytes.chunks(PART).enumerate() {
        let offset = (i * PART) as u64;
        // SAFETY: both pointers have their lengths, and the host copies the bytes during the call.
        let n = unsafe { page::file_write(name.as_ptr(), name.len(), offset, part.as_ptr(), part.len()) };
        if n != part.len() as i64 {
            return Err(format!("the host does not take the file {name}"));
        }
    }
    Ok(())
}
