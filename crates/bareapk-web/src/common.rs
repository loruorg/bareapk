//! What the browser of the computer has in common with [`absent`](crate::browser), which stands in its place on systems without
//! other programs.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use crate::page::{Decision, Reply, Request};

/// How a browser is started.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Folder for the files of the browser. It is made when it does not exist.
    pub folder: PathBuf,
    /// Pixels of the screen for each pixel of a page.
    pub density: f32,
    /// `http://name:password@host:port` or `socks5://host:port`.
    pub proxy: Option<String>,
    /// The device has no network.
    pub is_offline: bool,
    /// Such as `Europe/Berlin`. The device can be in another place than the computer.
    pub time_zone: Option<String>,
    /// Languages for the first page, as tags with commas, best first.
    pub languages: Option<String>,
    /// Folder with fonts, for systems where a program can choose its own.
    pub fonts: Option<PathBuf>,
    /// Public keys, as `SubjectPublicKeyInfo`, of authorities that the pages trust beside those of the browser.
    pub authorities: Vec<Vec<u8>>,
    /// Name of the app for servers, in the header `X-Requested-With` of each request for a document.
    pub app: Option<String>,
    /// A browser in place of the one that is found.
    pub program: Option<PathBuf>,
    /// A browser for a computer that has none.
    pub spare: Option<PathBuf>,
    /// Draw without the graphics card.
    pub is_without_card: bool,
    /// What a person can do about a page that needs a browser when there is none, as HTML.
    pub help: Option<String>,
}

impl Options {
    /// The page in place of one that shows nothing without a browser. It has colors of its own, because a view can be dark
    /// behind its page.
    pub(crate) fn page_without_browser(&self) -> String {
        let help = self.help.as_deref().unwrap_or("This computer has none.");
        format!(
            "<html><head><meta name=viewport content='width=device-width'></head><body style='background:#fff;color:#000'>\
             <p>This page needs a browser. {help}</p></body></html>"
        )
    }
}

/// A program that can show pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub path: PathBuf,
    /// Such as `159.0.8154.59`, when it can be known without a start of the program.
    pub version: Option<String>,
    /// The name of the snap that it is in.
    pub snap: Option<String>,
}

/// The way to the ports of the device.
pub trait Loopback: Send + Sync {
    /// Opens a connection to a port of the device. None if nothing listens there.
    fn connect(&self, port: u16) -> Option<Arc<dyn Stream>>;

    /// Whether something in the device listens on a port.
    fn is_open(&self, port: u16) -> bool;
}

/// A connection. Two threads use it at the same time, one for each direction.
pub trait Stream: Send + Sync {
    /// Waits for bytes. 0 at the end.
    fn read(&self, into: &mut [u8]) -> io::Result<usize>;
    fn write(&self, data: &[u8]) -> io::Result<usize>;
    /// Ends both directions, also for a thread that waits in [`read`](Self::read).
    fn end(&self);
}

/// Answers the requests of service workers. The reply can come later and from another thread.
pub type ServiceLoad = Arc<dyn Fn(Request, Reply<Decision>) + Send + Sync>;

/// What a person sees in place of a page that could not be loaded.
pub(crate) fn error_page(url: &str, why: &str) -> String {
    let plain = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;");
    let (url, why) = (plain(url), plain(why));
    format!(
        "<html><head><title>Webpage not available</title><meta name=viewport content='width=device-width'></head>\
         <body><h2>Webpage not available</h2><p>The webpage at <strong>{url}</strong> could not be loaded because:</p>\
         <p>{why}</p></body></html>"
    )
}
