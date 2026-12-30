//! `ANativeWindow`: a surface that guest code draws into, pixel by pixel or with OpenGL ES.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use bareapk_native::{Thread, user};
use bareapk_vm::Peer;
use parking_lot::Mutex;

use super::{Answer, FAILED, Guest, Library};
use crate::natives::view::surface::{self, Layer, Target};
use crate::screen::Picture;

/// Formats of `ANativeWindow_Buffer`.
const RGBA: i32 = 1;
const RGBX: i32 = 2;
const RGB_565: i32 = 4;
const INVALID: u64 = -22i64 as u64;

pub(crate) struct Window {
    pub target: Target,
    state: Mutex<State>,
}

struct State {
    /// Set by `setBuffersGeometry`. Zero means the size of the surface.
    width: i32,
    height: i32,
    format: i32,
    /// The pixels between `lock` and `unlockAndPost`. The next picture starts with the last one.
    pixels: Vec<u8>,
    locked: Option<(i32, i32)>,
    /// Size and format of the last picture.
    posted: Option<(i32, i32, i32)>,
}

/// The window of each layer, so that a surface has the same one each time.
#[derive(Default)]
pub(super) struct Windows(Mutex<HashMap<usize, Weak<Window>>>);

impl Window {
    /// Width and height of the pictures that guest code makes.
    pub fn size(&self) -> (i32, i32) {
        let state = self.state.lock();
        let (width, height) = self.target.size();
        if state.width > 0 && state.height > 0 { (state.width, state.height) } else { (width, height) }
    }

    fn format(&self) -> i32 {
        self.state.lock().format
    }

    /// Shows a picture of any size on the whole surface.
    pub fn present(&self, picture: Picture) {
        let (width, height) = self.target.size();
        let picture = if (picture.width as i32, picture.height as i32) == (width, height) {
            picture
        } else {
            scale(&picture, width.max(1) as u32, height.max(1) as u32)
        };
        self.target.present(Arc::new(picture));
    }
}

/// Bytes of one pixel.
fn pixel_size(format: i32) -> usize {
    if format == RGB_565 { 2 } else { 4 }
}

/// Mixes the four nearest pixels.
fn scale(from: &Picture, width: u32, height: u32) -> Picture {
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    // Positions with 16 bits behind the point, from the middle of each pixel.
    let places = |to: u32, from: u32| -> Vec<(usize, usize, u32)> {
        let step = (u64::from(from) << 16) / u64::from(to);
        let place = |i: u32| {
            let at = (u64::from(i) * step + step / 2).saturating_sub(1 << 15);
            let first = (at >> 16) as u32;
            (first as usize, (first + 1).min(from - 1) as usize, (at >> 8 & 0xff) as u32)
        };
        (0..to).map(place).collect()
    };
    let (columns, stride) = (places(width, from.width), from.width as usize * 4);
    for (top, bottom, down) in places(height, from.height) {
        let (top, bottom) =
            (&from.pixels[top * stride..][..stride], &from.pixels[bottom * stride..][..stride]);
        for &(left, right, along) in &columns {
            for c in 0..4 {
                let mix = |row: &[u8]| {
                    u32::from(row[left * 4 + c]) * (256 - along) + u32::from(row[right * 4 + c]) * along
                };
                pixels.push(((mix(top) * (256 - down) + mix(bottom) * down) >> 16) as u8);
            }
        }
    }
    Picture { width, height, pixels }
}

fn to_picture(pixels: &[u8], width: i32, height: i32, format: i32) -> Picture {
    let pixels = match format {
        RGB_565 => {
            let one = |b: &[u8; 2]| {
                let v = u16::from_le_bytes(*b);
                let wide = |v: u16, bits: u32| {
                    let v = u32::from(v) & ((1 << bits) - 1);
                    (v << (8 - bits) | v >> (2 * bits - 8)) as u8
                };
                [wide(v >> 11, 5), wide(v >> 5, 6), wide(v, 5), 255]
            };
            pixels.as_chunks::<2>().0.iter().flat_map(one).collect()
        }
        RGBX => pixels.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        _ => pixels.to_vec(),
    };
    Picture { width: width as u32, height: height as u32, pixels }
}

impl Guest {
    /// The window for a surface.
    pub fn window_of(&self, target: &Target) -> Arc<Window> {
        let key = Arc::<Layer>::as_ptr(&target.layer) as usize;
        let mut all = self.surfaces.0.lock();
        all.retain(|_, w| w.strong_count() > 0);
        if let Some(window) = all.get(&key).and_then(Weak::upgrade) {
            return window;
        }
        let state =
            State { width: 0, height: 0, format: RGBA, pixels: Vec::new(), locked: None, posted: None };
        let window = Arc::new(Window { target: target.clone(), state: Mutex::new(state) });
        all.insert(key, Arc::downgrade(&window));
        window
    }

    /// The window that guest code names.
    #[allow(dead_code)] // EGL draws into it.
    pub fn window(&self, name: u64) -> Option<Arc<Window>> {
        self.windows.get(name)
    }
}

fn from_surface(g: &Guest, t: &mut Thread) -> Answer {
    let handle = t.argument(1);
    let target = g.java(t, |java| match java.object(handle).filter(|r| !r.is_null()) {
        Some(surface) => surface::target_of(java.env, surface).map(|t| Some((*t).clone())),
        None => Ok(None),
    });
    Ok(target.flatten().map_or(0, |t| g.windows.lend(g.window_of(&t))))
}

fn to_surface(g: &Guest, t: &mut Thread) -> Answer {
    let Some(window) = g.windows.get(t.argument(1)) else { return Ok(0) };
    let made = g.java(t, |java| {
        let peer = Peer::new(java.env, window.target.clone());
        let surface = java.env.new_object("android/view/Surface", "(J)V", (peer.raw(),))?;
        Ok(java.local(surface))
    });
    Ok(made.unwrap_or(0))
}

fn set_geometry(g: &Guest, t: &mut Thread) -> Answer {
    let Some(window) = g.windows.get(t.argument(0)) else { return Ok(INVALID) };
    let (width, height, format) = (t.argument(1) as i32, t.argument(2) as i32, t.argument(3) as i32);
    if (width == 0) != (height == 0) || width < 0 || height < 0 {
        return Ok(INVALID);
    }
    if !matches!(format, 0 | RGBA | RGBX | RGB_565) {
        t.process().note_missing(format!("ANativeWindow_setBuffersGeometry with format {format:#x}"));
        return Ok(INVALID);
    }
    let mut state = window.state.lock();
    (state.width, state.height) = (width, height);
    if format != 0 {
        state.format = format;
    }
    Ok(0)
}

fn lock(g: &Guest, t: &mut Thread) -> Answer {
    let Some(window) = g.windows.get(t.argument(0)) else { return Ok(INVALID) };
    let (width, height) = window.size();
    let mut state = window.state.lock();
    if state.locked.is_some() || width <= 0 || height <= 0 {
        return Ok(INVALID);
    }
    let format = state.format;
    state.pixels.resize(width as usize * height as usize * pixel_size(format), 0);
    // `ANativeWindow_Buffer`: width, height, stride in pixels, format, the address.
    let out = t.argument(1);
    let written = user::write(out, [width, height, width, format])
        .and_then(|()| user::write(out + 16, state.pixels.as_mut_ptr() as u64));
    if written.is_err() {
        return Ok(INVALID);
    }
    if let (true, Ok(asked)) = (t.argument(2) != 0, user::read::<[i32; 4]>(t.argument(2))) {
        // The app draws a part again if the rest is still there from the picture before.
        let part = if state.posted == Some((width, height, format)) {
            let [left, top, right, bottom] = asked;
            let part = [left.max(0), top.max(0), right.min(width), bottom.min(height)];
            if part[0] < part[2] && part[1] < part[3] { part } else { [0; 4] }
        } else {
            [0, 0, width, height]
        };
        let _ = user::write(t.argument(2), part);
    }
    state.locked = Some((width, height));
    Ok(0)
}

fn unlock(g: &Guest, t: &mut Thread) -> Answer {
    let Some(window) = g.windows.get(t.argument(0)) else { return Ok(INVALID) };
    let picture = {
        let mut state = window.state.lock();
        let Some((width, height)) = state.locked.take() else { return Ok(INVALID) };
        state.posted = Some((width, height, state.format));
        to_picture(&state.pixels, width, height, state.format)
    };
    window.present(picture);
    Ok(0)
}

fn query(g: &Guest, t: &Thread, f: impl FnOnce(&Window) -> i32) -> Answer {
    Ok(g.windows.get(t.argument(0)).map_or(FAILED, |w| f(&w) as u64))
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("ANativeWindow_fromSurface", from_surface),
        ("ANativeWindow_toSurface", to_surface),
        ("ANativeWindow_acquire", |g, t| Ok(g.windows.acquire(t.argument(0)) as u64)),
        ("ANativeWindow_release", |g, t| Ok(g.windows.release(t.argument(0)) as u64)),
        ("ANativeWindow_getWidth", |g, t| query(g, t, |w| w.size().0)),
        ("ANativeWindow_getHeight", |g, t| query(g, t, |w| w.size().1)),
        ("ANativeWindow_getFormat", |g, t| query(g, t, Window::format)),
        ("ANativeWindow_setBuffersGeometry", set_geometry),
        ("ANativeWindow_lock", lock),
        ("ANativeWindow_unlockAndPost", unlock),
        // The screen shows each picture as soon as it comes, and never turns one.
        ("ANativeWindow_setFrameRate", |_, _| Ok(0)),
        ("ANativeWindow_setFrameRateWithChangeStrategy", |_, _| Ok(0)),
        ("ANativeWindow_setBuffersTransform", |_, _| Ok(0)),
        ("ANativeWindow_setBuffersDataSpace", |_, _| Ok(0)),
        ("ANativeWindow_getBuffersDataSpace", |_, _| Ok(0)),
        ("ANativeWindow_tryAllocateBuffers", |_, _| Ok(0)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_scaled() {
        let from = Picture { width: 2, height: 1, pixels: vec![0, 0, 0, 255, 200, 100, 40, 255] };
        let to = scale(&from, 4, 2);
        assert_eq!((to.width, to.height, to.pixels.len()), (4, 2, 32));
        let at = |i: usize| <[u8; 4]>::try_from(&to.pixels[i * 4..][..4]).unwrap();
        assert_eq!((at(0), at(3), at(4)), ([0, 0, 0, 255], [200, 100, 40, 255], at(0)));
        assert!(at(1)[0] > 30 && at(1)[0] < at(2)[0] && at(2)[0] < 170, "{:?} {:?}", at(1), at(2));
    }

    #[test]
    fn colors_of_two_bytes_become_four() {
        let white_red = [0xff, 0xff, 0x00, 0xf8];
        assert_eq!(to_picture(&white_red, 2, 1, RGB_565).pixels, [255, 255, 255, 255, 255, 0, 0, 255]);
        assert_eq!(to_picture(&[1, 2, 3, 0], 1, 1, RGBX).pixels, [1, 2, 3, 255]);
    }
}
