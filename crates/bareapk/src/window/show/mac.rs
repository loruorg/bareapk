//! macOS: a layer of the window shows a piece of memory that the app and the window server share.

use std::{ffi::c_void, sync::Arc};

use bareapk_control::{Bounds, FrameView};
use objc2::{
    MainThreadMarker,
    rc::Retained,
    runtime::{AnyClass, AnyObject, NSObjectProtocol},
};
use objc2_app_kit::NSView;
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGColorSpace, kCGColorSpaceSRGB};
use objc2_io_surface::{
    IOSurfaceLockOptions, IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceColorSpace, kIOSurfaceHeight,
    kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use objc2_quartz_core::{CALayer, CATransaction, kCAFilterTrilinear, kCAGravityResize};
use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};

use super::{super::view::Place, Surface};

#[cfg(test)]
mod tests;

const PIXEL: usize = 4;
const RGBA: u32 = u32::from_be_bytes(*b"RGBA");

/// Memory that the window server reads. Two of them take turns, because it still reads one while the next is written.
struct Shared {
    surface: CFRetained<IOSurfaceRef>,
    size: (u32, u32),
    /// What has changed since this one was written.
    old: Bounds,
}

pub(super) struct Layer {
    layer: Retained<CALayer>,
    buffers: [Option<Shared>; 2],
    turn: usize,
    scale: f64,
}

// SAFETY: Core Animation allows changes of a layer from each thread inside of a transaction, which every method here
// uses. IOSurface has no rule about threads. The lock around the surface lets one thread in at a time.
unsafe impl Send for Layer {}

impl Shared {
    fn new(width: u32, height: u32) -> Result<Self, String> {
        let number = |value: i64| CFNumber::new_i64(value);
        let (w, h) = (number(width.into()), number(height.into()));
        let (bytes, format) = (number(PIXEL as i64), number(RGBA.into()));
        // SAFETY: the names are constants of the system.
        let keys: [&CFString; 4] =
            unsafe { [kIOSurfaceWidth, kIOSurfaceHeight, kIOSurfaceBytesPerElement, kIOSurfacePixelFormat] };
        let values: [&CFType; 4] = [&w, &h, &bytes, &format];
        let wanted = CFDictionary::from_slices(&keys, &values);
        // SAFETY: the dictionary has the keys and types that the function asks for.
        let surface = unsafe { IOSurfaceRef::new(wanted.as_opaque()) };
        let surface = surface.ok_or_else(|| format!("macOS gives no memory for {width}x{height} pixels"))?;
        // SAFETY: a constant of the system.
        let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
        if let Some(colors) = srgb.and_then(|s| s.property_list()) {
            // SAFETY: this value is what the key wants. Without it, colours would depend on the screen.
            unsafe { surface.set_value(kIOSurfaceColorSpace, &colors) };
        }
        let old = Bounds { left: 0, top: 0, right: width as i32, bottom: height as i32 };
        Ok(Self { surface, size: (width, height), old })
    }

    /// Copies the changed part of a picture of the same size.
    fn write(&mut self, frame: &FrameView<'_>) -> Result<(), String> {
        let part = std::mem::take(&mut self.old);
        let edge = |at: i32, limit: u32| at.clamp(0, limit as i32) as usize;
        let (left, right) = (edge(part.left, frame.width), edge(part.right, frame.width));
        let (top, bottom) = (edge(part.top, frame.height), edge(part.bottom, frame.height));
        if left >= right {
            return Ok(());
        }
        // SAFETY: no pointer for a counter is allowed.
        let locked = unsafe { self.surface.lock(IOSurfaceLockOptions::empty(), std::ptr::null_mut()) };
        if locked != 0 {
            return Err(format!("macOS does not give access to the memory of the window: error {locked}"));
        }
        let (start, stride) = (self.surface.base_address().cast::<u8>(), self.surface.bytes_per_row());
        for y in top..bottom {
            let row = &frame.pixels[y * frame.stride..][left * PIXEL..right * PIXEL];
            // SAFETY: the surface has the size of the frame, `stride` bytes for each row, and is locked. The caller has
            // checked that the frame is complete.
            unsafe {
                let to = start.as_ptr().add(y * stride + left * PIXEL);
                std::ptr::copy_nonoverlapping(row.as_ptr(), to, row.len());
            }
        }
        // SAFETY: as for `lock`.
        unsafe { self.surface.unlock(IOSurfaceLockOptions::empty(), std::ptr::null_mut()) };
        Ok(())
    }
}

/// Changes layers at once and without an animation.
fn change(work: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    work();
    CATransaction::commit();
}

impl Layer {
    pub fn new(window: &Arc<Window>) -> Result<Self, String> {
        let handle = window.window_handle().map_err(|error| error.to_string())?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return Err("the window is not one of AppKit".into());
        };
        MainThreadMarker::new().ok_or("windows belong to the main thread")?;
        // SAFETY: the handle points to the view of a window that lives, and this is the main thread.
        let view: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
        view.setWantsLayer(true);
        let root = view.layer().ok_or("the view of the window has no layer")?;
        Ok(Self::inside(&root, window.scale_factor()))
    }

    /// Puts the pictures above everything else in a layer. That of a graphics card goes, because it would stay there with its
    /// last pictures and their memory.
    fn inside(root: &CALayer, scale: f64) -> Self {
        let black = CGColor::new_srgb(0.0, 0.0, 0.0, 1.0);
        let layer = CALayer::new();
        // SAFETY: only the thread of the window changes its layers, and this is that thread.
        let all = unsafe { root.sublayers() };
        let card = AnyClass::get(c"CAMetalLayer");
        let is_card = |l: &Retained<CALayer>| card.is_some_and(|c| l.isKindOfClass(c));
        let old: Vec<_> = all.iter().flat_map(|l| l.iter()).filter(is_card).collect();
        change(|| {
            old.iter().for_each(|l| l.removeFromSuperlayer());
            root.setBackgroundColor(Some(&black));
            // SAFETY: constants of the system.
            layer.setContentsGravity(unsafe { kCAGravityResize });
            // SAFETY: as above.
            layer.setMinificationFilter(unsafe { kCAFilterTrilinear });
            layer.setOpaque(true);
            root.addSublayer(&layer);
        });
        Self { layer, buffers: [None, None], turn: 0, scale }
    }

    /// The place in points of the window.
    fn frame(&self, place: Place) -> CGRect {
        let point = |pixels: u32| f64::from(pixels) / self.scale;
        CGRect {
            origin: CGPoint { x: point(place.left), y: point(place.top) },
            size: CGSize { width: point(place.width), height: point(place.height) },
        }
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        change(|| self.layer.removeFromSuperlayer());
        CATransaction::flush();
    }
}

impl Surface for Layer {
    fn show(&mut self, frame: &FrameView<'_>, place: Place, _: (u32, u32)) -> Result<(), String> {
        let size = (frame.width, frame.height);
        for buffer in self.buffers.iter_mut().flatten() {
            buffer.old = buffer.old.union(frame.damage);
        }
        self.turn = 1 - self.turn;
        let buffer = match &mut self.buffers[self.turn] {
            Some(buffer) if buffer.size == size => buffer,
            other => other.insert(Shared::new(frame.width, frame.height)?),
        };
        buffer.write(frame)?;
        let contents: *const IOSurfaceRef = &raw const *buffer.surface;
        let area = self.frame(place);
        change(|| {
            // SAFETY: an IOSurface is an object that a layer accepts as its contents.
            unsafe { self.layer.setContents(Some(&*contents.cast::<c_void>().cast::<AnyObject>())) };
            self.layer.setFrame(area);
        });
        // A thread without a run loop has nobody else who sends the change.
        CATransaction::flush();
        Ok(())
    }

    fn rest(&mut self) {
        self.buffers[1 - self.turn] = None;
    }

    fn moved(&mut self, place: Place, _: (u32, u32), scale: f64) -> bool {
        self.scale = scale;
        let area = self.frame(place);
        change(|| self.layer.setFrame(area));
        false
    }
}
