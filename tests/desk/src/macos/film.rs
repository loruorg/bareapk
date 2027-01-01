//! Every picture that macOS puts on the main screen, with its time, as programs that record the screen get them.

// The framework that replaces these functions wants a class of its own for the pictures.
#![allow(deprecated)]

use std::ptr::null_mut;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGRect};
use objc2_core_graphics::{
    CGDisplayStream, CGDisplayStreamFrameStatus, CGDisplayStreamUpdate, CGError, CGMainDisplayID,
    CGRectCreateDictionaryRepresentation, kCGDisplayStreamMinimumFrameTime, kCGDisplayStreamQueueDepth,
    kCGDisplayStreamShowCursor, kCGDisplayStreamSourceRect,
};
use objc2_io_surface::{IOSurfaceLockOptions, IOSurfaceRef};

use super::time_of;
use crate::Shot;

/// Four bytes for each pixel: blue, green, red and one that says nothing.
const BGRA: i32 = i32::from_be_bytes(*b"BGRA");
/// Pictures that wait for the film when it is late.
const DEPTH: i32 = 8;

pub struct Film {
    shots: Arc<Mutex<Vec<Shot>>>,
    stream: CFRetained<CGDisplayStream>,
}

/// Reads a picture. None when another program has taken it away.
fn read(at: u64, surface: *mut IOSurfaceRef) -> Option<Shot> {
    // SAFETY: the system gives a picture that lives during the call, or nothing.
    let surface = unsafe { surface.as_ref() }?;
    let (width, height, stride) = (surface.width(), surface.height(), surface.bytes_per_row());
    // SAFETY: nobody needs the number of changes.
    (unsafe { surface.lock(IOSurfaceLockOptions::ReadOnly, null_mut()) } == 0).then(|| {
        // SAFETY: the memory has `height` rows of `stride` bytes, and is there until the end of the lock.
        let bytes = unsafe {
            std::slice::from_raw_parts(surface.base_address().cast::<u8>().as_ptr(), stride * height)
        };
        let shot = Shot::new(time_of(at), bytes, (width as u32, height as u32, stride as u32));
        // SAFETY: as above.
        unsafe { surface.unlock(IOSurfaceLockOptions::ReadOnly, null_mut()) };
        shot
    })
}

impl Film {
    /// Films a part of the main screen in points, as so many pixels.
    pub fn start(part: CGRect, (width, height): (u32, u32)) -> Option<Self> {
        let shots = Arc::new(Mutex::new(Vec::new()));
        let own = Arc::clone(&shots);
        let take = move |status: CGDisplayStreamFrameStatus,
                         at: u64,
                         surface: *mut IOSurfaceRef,
                         _: *const CGDisplayStreamUpdate| {
            if status == CGDisplayStreamFrameStatus::FrameComplete
                && let Some(shot) = read(at, surface)
            {
                own.lock().unwrap_or_else(PoisonError::into_inner).push(shot);
            }
        };
        let (place, depth) = (CGRectCreateDictionaryRepresentation(part), CFNumber::new_i32(DEPTH));
        // Each refresh counts.
        let pause = CFNumber::new_f64(0.0);
        // SAFETY: the names are constants of the system.
        let names: [&CFString; 4] = unsafe {
            [
                kCGDisplayStreamSourceRect,
                kCGDisplayStreamQueueDepth,
                kCGDisplayStreamMinimumFrameTime,
                kCGDisplayStreamShowCursor,
            ]
        };
        let values: [&CFType; 4] = [&place, &depth, &pause, CFBoolean::new(false)];
        let wishes = CFDictionary::<CFString, CFType>::from_slices(&names, &values);
        let (queue, take) = (DispatchQueue::new("film", None), RcBlock::new(take));
        let display = CGMainDisplayID();
        // SAFETY: the wishes have the kinds of values that the names ask for, and the stream keeps the block and the queue.
        let stream = unsafe {
            let (size, wishes) = ((width as usize, height as usize), Some(wishes.as_opaque()));
            let take = RcBlock::as_ptr(&take);
            CGDisplayStream::with_dispatch_queue(display, size.0, size.1, BGRA, wishes, &queue, take)
        }?;
        (CGDisplayStream::start(Some(&stream)) == CGError::Success).then_some(Self { shots, stream })
    }

    /// The pictures since the last call.
    pub fn take(&self) -> Vec<Shot> {
        std::mem::take(&mut *self.shots.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Drop for Film {
    fn drop(&mut self) {
        CGDisplayStream::stop(Some(&self.stream));
        // It can still give a picture that is on its way.
        std::thread::sleep(Duration::from_millis(100));
    }
}
