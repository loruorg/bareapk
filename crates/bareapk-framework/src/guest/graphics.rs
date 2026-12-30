//! `libjnigraphics`: the pixels of a `Bitmap`.

use bareapk_gfx::bitmap::{AlphaType, Bitmap};
use bareapk_gfx::raster::PixelFormat;
use bareapk_native::{Thread, user};

use super::{Answer, Guest, Library};
use crate::natives::graphics::bitmap;

const BAD_PARAMETER: u64 = -1i64 as u64;
const JNI_EXCEPTION: u64 = -2i64 as u64;
/// `ADATASPACE_SRGB`.
const SRGB: u64 = 142_671_872;

fn format_of(format: PixelFormat) -> i32 {
    match format {
        PixelFormat::Rgba8888 => 1,
        PixelFormat::Rgb565 => 4,
        PixelFormat::Rgba4444 => 7,
        PixelFormat::Alpha8 => 8,
        PixelFormat::RgbaF16 => 9,
        PixelFormat::Rgba1010102 => 10,
    }
}

/// The bitmap of the second argument.
fn bitmap(g: &Guest, t: &mut Thread) -> Result<Bitmap, u64> {
    let handle = t.argument(1);
    if handle == 0 {
        return Err(BAD_PARAMETER);
    }
    let found = g.java(t, |java| {
        let object = java.object(handle).unwrap_or_default();
        let class = java.env.find_class("android/graphics/Bitmap")?;
        if !java.env.is_instance(object, class) {
            return Ok(None);
        }
        bitmap::of_object(java.env, object).map(|b| b.get())
    });
    found.flatten().ok_or(JNI_EXCEPTION)
}

fn info(g: &Guest, t: &mut Thread) -> Answer {
    let b = match bitmap(g, t) {
        Ok(b) => b,
        Err(code) => return Ok(code),
    };
    let i = b.info();
    let flags = match i.alpha {
        AlphaType::Premultiplied => 0,
        AlphaType::Opaque => 1,
        AlphaType::Unpremultiplied => 2,
    };
    let words = [i.width, i.height, b.stride() as u32, format_of(i.format) as u32, flags];
    Ok(if user::write(t.argument(2), words).is_ok() { 0 } else { BAD_PARAMETER })
}

fn lock(g: &Guest, t: &mut Thread) -> Answer {
    let b = match bitmap(g, t) {
        Ok(b) => b,
        Err(code) => return Ok(code),
    };
    // The Java object keeps the pixels while guest code uses them.
    let written = g.lend_pixels(t, &b).and_then(|at| t.write_address(t.argument(2), at));
    Ok(if written.is_ok() { 0 } else { BAD_PARAMETER })
}

fn unlock(g: &Guest, t: &mut Thread) -> Answer {
    Ok(match bitmap(g, t) {
        Ok(b) => {
            g.take_pixels(&b);
            0
        }
        Err(code) => code,
    })
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("AndroidBitmap_getInfo", info),
        ("AndroidBitmap_lockPixels", lock),
        ("AndroidBitmap_unlockPixels", unlock),
        ("AndroidBitmap_getDataSpace", |_, _| Ok(SRGB)),
    ])
}
