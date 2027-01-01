//! The picture of the screen, for tools that ask for it without a shell.

use std::io::Write;
use std::sync::Arc;

use bareapk_control::{Reply, Request};

use crate::link::Link;
use crate::stream::{Stream, Writer};

pub(crate) fn run(link: &Arc<Link>, stream: &Arc<Stream>) -> bool {
    let Ok((Reply::Screenshot { width, height, .. }, pixels)) =
        link.shared.device.ask(Request::Screenshot { raw: true, hide_secure: true })
    else {
        return true;
    };
    // Version, bits of a pixel, bytes, width, height, then place and size of red, blue, green and alpha.
    let head = [1, 32, pixels.len() as u32, width, height, 0, 8, 16, 8, 8, 8, 24, 8];
    let head: Vec<u8> = head.iter().flat_map(|word: &u32| word.to_le_bytes()).collect();
    let mut writer = Writer(stream.clone());
    let _ = writer.write_all(&head).and_then(|()| writer.write_all(&pixels));
    true
}
