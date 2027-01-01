//! X11: rows of the picture go to the server over a connection of their own, which the thread that draws can use while the
//! thread of the window waits for events.

mod pages;

use bareapk_control::FrameView;
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::xproto::{ConnectionExt, CreateGCAux, ImageFormat, ImageOrder, Rectangle, VisualClass},
    rust_connection::RustConnection,
};

use super::super::{
    super::view::Place,
    Surface,
    strips::{Paint, Strips},
};
use pages::Pages;

/// Bytes of a request before its pixels, with some more to be safe.
const HEAD: usize = 64;

pub(super) struct Connected {
    server: Server,
    /// For a server that cannot show whole pictures.
    strips: Strips,
    pages: Option<Pages>,
}

/// The connection with what each request needs.
struct Server {
    connection: RustConnection,
    window: u32,
    /// Draws in black.
    context: u32,
    depth: u8,
    /// The server has the bytes of a number in another order.
    swap: bool,
}

fn text(error: impl std::fmt::Display) -> String {
    format!("the X server does not answer as expected: {error}")
}

impl Connected {
    pub fn new(window: u32) -> Result<Self, String> {
        let (connection, screen) = x11rb::connect(None).map_err(text)?;
        Self::of(connection, screen, window)
    }

    fn of(connection: RustConnection, screen: usize, window: u32) -> Result<Self, String> {
        let look = connection.get_window_attributes(window).map_err(text)?.reply().map_err(text)?;
        let depth = connection.get_geometry(window).map_err(text)?.reply().map_err(text)?.depth;
        let setup = connection.setup();
        let kinds = setup.roots.iter().flat_map(|r| &r.allowed_depths).flat_map(|d| &d.visuals);
        let known = kinds.clone().find(|v| v.visual_id == look.visual).is_some_and(|v| {
            v.class == VisualClass::TRUE_COLOR
                && (v.red_mask, v.green_mask, v.blue_mask) == (0xff_0000, 0xff00, 0xff)
        });
        let words = setup.pixmap_formats.iter().any(|f| f.depth == depth && f.bits_per_pixel == 32);
        if !known || !words {
            return Err("the X server has no colours with 8 bits for each of red, green and blue".into());
        }
        let own = if cfg!(target_endian = "big") { ImageOrder::MSB_FIRST } else { ImageOrder::LSB_FIRST };
        let swap = setup.image_byte_order != own;
        let context = connection.generate_id().map_err(text)?;
        connection.create_gc(context, window, &CreateGCAux::new().foreground(0)).map_err(text)?;
        let server = Server { connection, window, context, depth, swap };
        let pages = Pages::open(&server, screen);
        Ok(Self { server, strips: Strips::new(), pages })
    }
}

impl Server {
    fn rows(&self, to: u32, at: (u32, u32), (width, rows): (u32, u32), pixels: &[u32]) -> Result<(), String> {
        let cookie = self.connection.put_image(
            ImageFormat::Z_PIXMAP,
            to,
            self.context,
            width as u16,
            rows as u16,
            at.0 as i16,
            at.1 as i16,
            0,
            self.depth,
            bytemuck::cast_slice(pixels),
        );
        // A window that is closing no longer takes pictures, and nobody misses them.
        cookie.map_err(text)?.ignore_error();
        Ok(())
    }

    /// Copies rows without gaps into the window or a page.
    fn copy(&self, to: u32, at: (u32, u32), (width, rows): (u32, u32), pixels: &[u32]) -> Result<(), String> {
        let swapped: Vec<u32>;
        let pixels = if self.swap {
            swapped = pixels.iter().map(|p| p.swap_bytes()).collect();
            &swapped
        } else {
            pixels
        };
        // A server has a limit for the size of a request.
        let bytes = self.connection.maximum_request_bytes().saturating_sub(HEAD);
        let most = (bytes / 4 / width.max(1) as usize).clamp(1, rows as usize);
        for (n, part) in pixels.chunks(most * width as usize).enumerate() {
            let top = at.1 + (n * most) as u32;
            self.rows(to, (at.0, top), (width, (part.len() / width as usize) as u32), part)?;
        }
        Ok(())
    }

    fn black(&self, to: u32, at: (u32, u32), size: (u32, u32)) -> Result<(), String> {
        let area = Rectangle { x: at.0 as i16, y: at.1 as i16, width: size.0 as u16, height: size.1 as u16 };
        let cookie = self.connection.poly_fill_rectangle(to, self.context, &[area]);
        cookie.map_err(text)?.ignore_error();
        Ok(())
    }
}

/// Paints into the window itself.
impl Paint for Server {
    const AT_ONCE: bool = true;

    fn copy(&mut self, at: (u32, u32), size: (u32, u32), pixels: &[u32]) -> Result<(), String> {
        Server::copy(self, self.window, at, size, pixels)
    }

    fn black(&mut self, at: (u32, u32), size: (u32, u32)) -> Result<(), String> {
        Server::black(self, self.window, at, size)
    }
}

impl Surface for Connected {
    fn show(&mut self, frame: &FrameView<'_>, place: Place, window: (u32, u32)) -> Result<(), String> {
        match &mut self.pages {
            Some(pages) => pages.show(&self.server, frame, place, window)?,
            None => _ = self.strips.show(frame, place, window, &mut self.server)?,
        }
        self.server.connection.flush().map_err(text)
    }

    fn rest(&mut self) {
        self.strips.rest();
        if let Some(pages) = &mut self.pages {
            pages.rest(&self.server);
        }
    }
}
