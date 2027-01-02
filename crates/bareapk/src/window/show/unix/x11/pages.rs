//! Pictures in memory of the X server, which shows each one as a whole.
//!
//! Without this the screen can show the upper part of one picture and the lower part of the next one. The server copies a page
//! into the window while the screen goes back to its first row. A program that puts all windows together does this for the
//! whole screen, and then the page goes into the window at once, or it would come one refresh later.

use bareapk_control::{Bounds, FrameView};
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        present::{self, CompleteKind, CompleteMode, ConnectionExt as _, EventMask},
        xfixes::{ConnectionExt as _, SelectionEventMask},
        xproto::{Atom, ConnectionExt as _, Rectangle},
    },
};

use super::{
    super::super::{
        super::view::Place,
        pixels::touched,
        strips::{Paint, Strips},
    },
    Server, text,
};

/// A server that holds more pages than this waits for something else than its next refresh.
const MOST: usize = 3;

/// A picture of the whole window.
struct Page {
    id: u32,
    size: (u32, u32),
    /// The server still has to show it.
    busy: bool,
    strips: Strips,
    /// What has changed since this page was written.
    old: Bounds,
}

pub(super) struct Pages {
    pages: Vec<Page>,
    /// The number of the last page, and of the last one that the window has.
    number: u32,
    seen: u32,
    /// The part of the window that a page changes.
    region: u32,
    /// The name of the program that puts all windows together, and whether there is one.
    manager: Atom,
    is_composed: bool,
}

/// A page as a wall to paint on. Nobody sees it before it is done.
struct Wall<'a>(&'a Server, u32);

impl Paint for Wall<'_> {
    fn copy(&mut self, at: (u32, u32), size: (u32, u32), pixels: &[u32]) -> Result<(), String> {
        self.0.copy(self.1, at, size, pixels)
    }

    fn black(&mut self, at: (u32, u32), size: (u32, u32)) -> Result<(), String> {
        self.0.black(self.1, at, size)
    }
}

impl Pages {
    /// None when the server cannot do this, for example one that shows its windows on another computer.
    pub fn open(server: &Server, screen: usize) -> Option<Self> {
        let Server { connection, window, .. } = server;
        connection.present_query_version(1, 0).ok()?.reply().ok()?;
        connection.xfixes_query_version(5, 0).ok()?.reply().ok()?;
        let name = format!("_NET_WM_CM_S{screen}");
        let manager = connection.intern_atom(false, name.as_bytes()).ok()?.reply().ok()?.atom;
        let (events, region) = (connection.generate_id().ok()?, connection.generate_id().ok()?);
        let wanted = EventMask::IDLE_NOTIFY | EventMask::COMPLETE_NOTIFY;
        connection.present_select_input(events, *window, wanted).ok()?.check().ok()?;
        connection.xfixes_create_region(region, &[]).ok()?.check().ok()?;
        // Programs come and go while this window is open.
        let changes = SelectionEventMask::SET_SELECTION_OWNER
            | SelectionEventMask::SELECTION_WINDOW_DESTROY
            | SelectionEventMask::SELECTION_CLIENT_CLOSE;
        connection.xfixes_select_selection_input(*window, manager, changes).ok()?.check().ok()?;
        let owner = connection.get_selection_owner(manager).ok()?.reply().ok()?.owner;
        let is_composed = owner != x11rb::NONE;
        Some(Self { pages: Vec::new(), number: 0, seen: 0, region, manager, is_composed })
    }

    /// Hears what the server has said since the last picture.
    fn hear(&mut self, server: &Server) -> Result<(), String> {
        while let Some(event) = server.connection.poll_for_event().map_err(text)? {
            match event {
                Event::PresentIdleNotify(event) => {
                    self.pages.iter_mut().filter(|p| p.id == event.pixmap).for_each(|p| p.busy = false);
                }
                Event::PresentCompleteNotify(event)
                    if event.kind == CompleteKind::PIXMAP && event.mode != CompleteMode::SKIP =>
                {
                    self.seen = event.serial;
                }
                Event::XfixesSelectionNotify(event) if event.selection == self.manager => {
                    self.is_composed = event.owner != x11rb::NONE;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Forgets a page. The server keeps its memory until it has shown it.
    fn forget(server: &Server, page: &Page) {
        // A connection that is gone keeps nothing.
        let _ = server.connection.free_pixmap(page.id).map(|cookie| cookie.ignore_error());
    }

    /// A page that the server does not need.
    fn free(&mut self, server: &Server, size: (u32, u32)) -> Result<Page, String> {
        self.pages.extract_if(.., |p| p.size != size).for_each(|p| Self::forget(server, &p));
        if let Some(place) = self.pages.iter().position(|p| !p.busy) {
            return Ok(self.pages.remove(place));
        }
        if self.pages.len() >= MOST {
            Self::forget(server, &self.pages.remove(0));
        }
        let id = server.connection.generate_id().map_err(text)?;
        let sides = (size.0 as u16, size.1 as u16);
        let made = server.connection.create_pixmap(server.depth, id, server.window, sides.0, sides.1);
        made.map_err(text)?.check().map_err(text)?;
        Ok(Page { id, size, busy: false, strips: Strips::new(), old: Bounds::default() })
    }

    pub fn show(
        &mut self,
        server: &Server,
        frame: &FrameView<'_>,
        place: Place,
        window: (u32, u32),
    ) -> Result<(), String> {
        self.hear(server)?;
        self.pages.iter_mut().for_each(|p| p.old = p.old.union(frame.damage));
        let mut next = self.free(server, window)?;
        let missing = FrameView { damage: next.old.union(frame.damage), ..*frame };
        let all = next.strips.show(&missing, place, window, &mut Wall(server, next.id))?;
        next.old = Bounds::default();
        next.busy = true;

        // A page without a part takes the place of those that nobody has seen yet. With a part the server would show all of them,
        // and not each server keeps their order.
        let part = if all || self.seen != self.number {
            x11rb::NONE
        } else {
            let part = touched(frame.damage, (frame.width, frame.height), place);
            let area = Rectangle {
                x: (place.left as i32 + part.left) as i16,
                y: (place.top as i32 + part.top) as i16,
                width: (part.right - part.left).max(0) as u16,
                height: (part.bottom - part.top).max(0) as u16,
            };
            server.connection.xfixes_set_region(self.region, &[area]).map_err(text)?.ignore_error();
            self.region
        };
        self.number = self.number.wrapping_add(1);
        let way = if self.is_composed { present::Option::ASYNC } else { present::Option::NONE };
        let (nothing, now) = (x11rb::NONE, 0);
        let shown = server.connection.present_pixmap(
            server.window,
            next.id,
            self.number,
            nothing,
            part,
            0,
            0,
            nothing,
            nothing,
            nothing,
            u8::from(way).into(),
            now,
            0,
            0,
            &[],
        );
        // A window that is closing no longer takes pictures, and nobody misses them.
        shown.map_err(text)?.ignore_error();
        self.pages.push(next);
        Ok(())
    }

    /// Gives memory back that only the next picture needs.
    pub fn rest(&mut self, server: &Server) {
        // A connection that is gone also ends the window.
        let _ = self.hear(server);
        self.pages.extract_if(.., |p| !p.busy).for_each(|p| Self::forget(server, &p));
        self.pages.iter_mut().for_each(|p| p.strips.rest());
        let _ = server.connection.flush();
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
