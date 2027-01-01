//! The Unix socket of the device where tools find the pages of an app, as on a phone. `adb forward` leads the tools of a computer
//! to it. It is there only while the app lets tools look into its pages.

use std::io::{Error, Read, Result, Write};
use std::sync::Arc;

use bareapk_os::abi::{AF_UNIX, SHUT_RDWR, SOCK_CLOEXEC, SOCK_STREAM};
use bareapk_os::{Errno, Fd, Os, SockAddr};
use bareapk_web::browser::Host;
use parking_lot::Mutex;

use super::Web;

/// Connections that may wait.
const BACKLOG: i32 = 16;

/// The socket, while there is one.
#[derive(Default)]
pub(super) struct Door(Mutex<Option<Fd>>);

/// One direction of a connection.
struct Way<'a>(&'a Os, Fd);

fn failed(error: Errno) -> Error {
    Error::other(error.message())
}

impl Read for Way<'_> {
    fn read(&mut self, into: &mut [u8]) -> Result<usize> {
        self.0.read(self.1, into).map_err(failed)
    }
}

impl Write for Way<'_> {
    fn write(&mut self, data: &[u8]) -> Result<usize> {
        self.0.write(self.1, data).map_err(failed)
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Opens or closes the socket, as the app wants it now.
pub(super) fn follow(web: &Web, os: &Arc<Os>) {
    let mut door = web.door.0.lock();
    match (*door, web.host.is_open_to_tools()) {
        (None, true) => match open(&web.host, os) {
            Ok(socket) => *door = Some(socket),
            Err(e) => {
                let text = format!("tools cannot reach the pages: {}", e.message());
                web.session.log_error("WebView", &text);
            }
        },
        (Some(socket), false) => {
            // The thread that accepts wakes up and closes it.
            let _ = os.shutdown(socket, SHUT_RDWR);
            *door = None;
        }
        _ => {}
    }
}

fn open(host: &Arc<Host>, os: &Arc<Os>) -> std::result::Result<Fd, Errno> {
    let socket = os.socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0)?;
    let name = SockAddr::unix_abstract(format!("webview_devtools_remote_{}", os.getpid()));
    let (host, kernel) = (host.clone(), os.clone());
    let opened = os.bind(socket, &name).and_then(|()| os.listen(socket, BACKLOG)).and_then(|()| {
        let accepts = move || accept(&host, &kernel, socket);
        bareapk_mem::spawn("DevToolsSocket", bareapk_mem::STACK, accepts).map_err(|_| Errno::EAGAIN)
    });
    if opened.is_err() {
        let _ = os.close(socket);
    }
    opened.map(|_| socket)
}

/// Serves tools until the socket or the process ends.
fn accept(host: &Arc<Host>, os: &Arc<Os>, socket: Fd) {
    while let Ok((tool, _)) = os.accept(socket, SOCK_CLOEXEC) {
        let (host, kernel) = (host.clone(), os.clone());
        let serves = move || {
            // A tool that goes away in the middle of an answer is nothing to report.
            let _ = host.serve_devtools(Way(&kernel, tool), Way(&kernel, tool));
            let _ = kernel.close(tool);
        };
        if bareapk_mem::spawn("DevToolsTool", bareapk_mem::STACK, serves).is_err() {
            let _ = os.close(tool);
        }
    }
    let _ = os.close(socket);
}
