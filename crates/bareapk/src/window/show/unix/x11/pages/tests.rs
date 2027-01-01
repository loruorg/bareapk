use std::time::{Duration, Instant};

use x11rb::protocol::xproto::{ConfigureWindowAux, ImageFormat};

use super::{
    super::{super::super::super::xvfb::Xvfb, super::super::Surface as _, Connected},
    *,
};

const SIZE: (u32, u32) = (120, 90);

/// A picture of an app, and the changes since the last one.
struct Picture {
    size: (u32, u32),
    pixels: Vec<u8>,
}

impl Picture {
    fn new(size: (u32, u32), gray: u8) -> Self {
        Self { size, pixels: [gray, gray, gray, 255].repeat((size.0 * size.1) as usize) }
    }

    fn fill(&mut self, part: Bounds, color: [u8; 3]) -> Bounds {
        for (x, y) in (part.top..part.bottom).flat_map(|y| (part.left..part.right).map(move |x| (x, y))) {
            self.pixels[(y as usize * self.size.0 as usize + x as usize) * 4..][..3].copy_from_slice(&color);
        }
        part
    }

    fn frame(&self, damage: Option<Bounds>) -> FrameView<'_> {
        let frame = FrameView::new(self.size.0, self.size.1, self.size.0 as usize * 4, &self.pixels);
        FrameView { damage: damage.unwrap_or(frame.all()), ..frame }
    }
}

fn place(size: (u32, u32)) -> Place {
    Place { left: 0, top: 0, width: size.0, height: size.1 }
}

/// The first pixel of the window that is not as in this picture.
fn wrong(server: &Xvfb, picture: &Picture) -> Option<(u32, u32)> {
    let (width, height) = (picture.size.0 as u16, picture.size.1 as u16);
    let image = server.connection.get_image(ImageFormat::Z_PIXMAP, server.window, 0, 0, width, height, !0);
    let seen = image.unwrap().reply().unwrap().data;
    let same = |(a, b): (&[u8; 4], &[u8; 4])| (a[2], a[1], a[0]) == (b[0], b[1], b[2]);
    let place = seen.as_chunks().0.iter().zip(picture.pixels.as_chunks().0).position(|pair| !same(pair));
    place.map(|place| (place as u32 % picture.size.0, place as u32 / picture.size.0))
}

/// Waits until the window has this picture. The next refresh shows it.
fn wait_for(server: &Xvfb, picture: &Picture, when: &str) {
    let end = Instant::now() + Duration::from_secs(5);
    while let Some(wrong) = wrong(server, picture) {
        assert!(Instant::now() < end, "{when}: the pixel {wrong:?} is old");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn part(left: i32, top: i32, width: i32, height: i32) -> Bounds {
    Bounds { left, top, right: left + width, bottom: top + height }
}

#[test]
fn a_window_has_each_change() {
    let Some(server) = Xvfb::open((SIZE.0 as u16, SIZE.1 as u16)) else { return };
    for with_pages in [true, false] {
        let mut own = Connected::of(server.connect(), server.screen, server.window).unwrap();
        assert!(own.pages.is_some(), "Xvfb can show whole pictures");
        own.pages = own.pages.filter(|_| with_pages);
        let mut picture = Picture::new(SIZE, 90);
        own.show(&picture.frame(None), place(SIZE), SIZE).unwrap();
        wait_for(&server, &picture, "the first picture");
        // Each round has several pictures before the next refresh, so the server leaves some out.
        for round in 0..30 {
            for n in 0..round % 6 + 1 {
                let at = round * 7 + n * 31;
                let damage =
                    picture.fill(part(at % 110, at % 80, 9, 9), [at as u8, n as u8 * 40, round as u8]);
                own.show(&picture.frame(Some(damage)), place(SIZE), SIZE).unwrap();
            }
            if round % 3 == 0 {
                wait_for(&server, &picture, &format!("round {round}, with pages: {with_pages}"));
            }
            if round % 10 == 9 {
                own.rest();
            }
        }
        wait_for(&server, &picture, "the end");
    }
}

#[test]
fn a_window_with_a_new_size_gets_all_of_the_picture() {
    let Some(server) = Xvfb::open((SIZE.0 as u16, SIZE.1 as u16)) else { return };
    let mut own = Connected::of(server.connect(), server.screen, server.window).unwrap();
    for (n, size) in [SIZE, (200, 150), (60, 170), SIZE].into_iter().enumerate() {
        let wish = ConfigureWindowAux::new().width(size.0).height(size.1);
        server.connection.configure_window(server.window, &wish).unwrap().check().unwrap();
        let mut picture = Picture::new(size, 40 * n as u8);
        own.show(&picture.frame(None), place(size), size).unwrap();
        let damage = picture.fill(part(3, 4, 20, 20), [255, 0, 0]);
        own.show(&picture.frame(Some(damage)), place(size), size).unwrap();
        wait_for(&server, &picture, &format!("{size:?}"));
    }
}

#[test]
fn a_program_that_puts_windows_together_gets_pictures_at_once() {
    let Some(server) = Xvfb::open((SIZE.0 as u16, SIZE.1 as u16)) else { return };
    let mut own = Connected::of(server.connect(), server.screen, server.window).unwrap();
    let manager = own.pages.as_ref().unwrap().manager;
    let mut picture = Picture::new(SIZE, 200);
    for (n, is_there) in [false, true, false].into_iter().enumerate() {
        let owner = if is_there { server.window } else { x11rb::NONE };
        let set = server.connection.set_selection_owner(owner, manager, x11rb::CURRENT_TIME);
        set.unwrap().check().unwrap();
        let damage = picture.fill(part(10 * n as i32, 5, 8, 8), [0, 255, 0]);
        own.show(&picture.frame((n > 0).then_some(damage)), place(SIZE), SIZE).unwrap();
        wait_for(&server, &picture, &format!("step {n}"));
        // The server has told it before it has shown the picture.
        own.rest();
        assert_eq!(own.pages.as_ref().unwrap().is_composed, is_there);
    }
}

#[test]
fn a_picture_waits_for_the_refresh() {
    const ROUNDS: u8 = 20;
    let Some(server) = Xvfb::open((SIZE.0 as u16, SIZE.1 as u16)) else { return };
    // How often a picture is in the window as soon as it was given.
    let at_once = |with_pages: bool| {
        let mut own = Connected::of(server.connect(), server.screen, server.window).unwrap();
        own.pages = own.pages.filter(|_| with_pages);
        let give = |n: u8| {
            let picture = Picture::new(SIZE, 10 * n + 7);
            own.show(&picture.frame(None), place(SIZE), SIZE).unwrap();
            // The server has done what this connection asked for.
            own.server.connection.get_input_focus().unwrap().reply().unwrap();
            let is_there = wrong(&server, &picture).is_none();
            wait_for(&server, &picture, "a whole picture");
            is_there
        };
        (0..ROUNDS).map(give).filter(|is_there| *is_there).count()
    };
    assert_eq!(at_once(false), usize::from(ROUNDS), "without pages nothing waits");
    // Now and then the refresh comes right then.
    let found = at_once(true);
    assert!(found <= 5, "{found} of {ROUNDS}");
}
