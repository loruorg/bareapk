//! `GLUtils`: bitmaps as textures.

use bareapk_gfx::bitmap::Bitmap;
use bareapk_gfx::raster::PixelFormat;
use bareapk_gl::api::{self, Args};
use bareapk_gl::context::Store;
use bareapk_gl::gl;
use bareapk_vm::{Env, Peer, Ref, Thrown};

use super::super::{Gl, JAVA_MEMORY};
use super::Native;
use crate::natives::graphics::bitmap::BitmapPeer;
use crate::raw::Words;

type Answer = Result<u64, Thrown>;

/// Results of the native methods that are no errors of OpenGL.
const WRONG: u64 = -1i32 as u32 as u64;

fn bitmap_of(env: &Env, object: Ref) -> Result<Bitmap, Thrown> {
    if object.is_null() {
        return Err(env.throw_null("bitmap can't be used with a null Bitmap"));
    }
    let raw = env.field::<i64>(object, "mNativePtr")?;
    let peer = Peer::<BitmapPeer>::from_raw(env, raw);
    peer.ok_or_else(|| env.throw_argument("the bitmap was recycled"))?.live(env)
}

/// How OpenGL names the pixels: the format of the texture, and the type of one pixel.
fn names(format: PixelFormat) -> Option<(u32, u32)> {
    Some(match format {
        PixelFormat::Alpha8 => (gl::ALPHA, gl::UNSIGNED_BYTE),
        PixelFormat::Rgba4444 => (gl::RGBA, gl::UNSIGNED_SHORT_4_4_4_4),
        PixelFormat::Rgba8888 => (gl::RGBA, gl::UNSIGNED_BYTE),
        PixelFormat::Rgb565 => (gl::RGB, gl::UNSIGNED_SHORT_5_6_5),
        PixelFormat::RgbaF16 => (gl::RGBA16F, gl::HALF_FLOAT),
        PixelFormat::Rgba1010102 => (gl::RGB10_A2, gl::UNSIGNED_INT_2_10_10_10_REV),
    })
}

/// The format of the pixels for a format of the texture.
fn plain_format(internal: u32) -> u32 {
    match internal {
        gl::RGBA16F | gl::RGB10_A2 | gl::RGBA8 | gl::SRGB8_ALPHA8 => gl::RGBA,
        gl::RGB565 | gl::RGB8 => gl::RGB,
        other => other,
    }
}

/// Calls a function of OpenGL with the pixels as its last argument, whatever the app has said about rows of its own data.
fn upload(env: &Env, gl: &Gl, name: &str, numbers: &[i32; 8], bitmap: &Bitmap) -> u64 {
    let Some(function) = api::find(name) else { return WRONG };
    let row_length = (bitmap.stride() / bitmap.info().format.bytes()) as u32;
    let rows = Store { alignment: 1, row_length, ..Store::default() };
    env.blocking(|| {
        let pixels = bitmap.read();
        let bytes = pixels.bytes();
        let mut values = numbers.iter().map(|v| *v as i64 as u64).collect::<Vec<_>>();
        values.push(bytes.as_ptr() as u64);
        let mut rooms = [usize::MAX; 9];
        rooms[8] = bytes.len();
        let before = gl.egl.with_context(|c| c.replace_unpack(rows));
        let done = gl.egl.call(function, &Args::new(&values, &rooms, &JAVA_MEMORY));
        if let Some(before) = before {
            gl.egl.with_context(|c| c.replace_unpack(before));
        }
        if done.is_ok() { 0 } else { WRONG }
    })
}

/// `-1` when the internal format does not fit. The Java side makes an exception of it.
fn check(bitmap: &Bitmap, internal: i32, ty: i32) -> Option<(u32, u32, u32)> {
    let info = bitmap.info();
    let (own, own_type) = names(info.format)?;
    let internal = if internal < 0 { own } else { internal as u32 };
    let ty = if ty < 0 { own_type } else { ty as u32 };
    Some((internal, plain_format(internal), ty))
}

fn tex_image(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let (target, level, internal) = (words.int(), words.int(), words.int());
    let bitmap = bitmap_of(env, words.object())?;
    let (ty, border) = (words.int(), words.int());
    let Some((internal, format, ty)) = check(&bitmap, internal, ty) else { return Ok(WRONG) };
    let (width, height) = (bitmap.width() as i32, bitmap.height() as i32);
    let numbers = [target, level, internal as i32, width, height, border, format as i32, ty as i32];
    Ok(upload(env, gl, "glTexImage2D", &numbers, &bitmap))
}

fn tex_sub_image(env: &Env, gl: &Gl, words: &mut Words<'_>) -> Answer {
    let (target, level, x, y) = (words.int(), words.int(), words.int(), words.int());
    let bitmap = bitmap_of(env, words.object())?;
    let (format, ty) = (words.int(), words.int());
    let Some((_, format, ty)) = check(&bitmap, format, ty) else { return Ok(WRONG) };
    let (width, height) = (bitmap.width() as i32, bitmap.height() as i32);
    let numbers = [target, level, x, y, width, height, format as i32, ty as i32];
    Ok(upload(env, gl, "glTexSubImage2D", &numbers, &bitmap))
}

pub(super) fn find(name: &str) -> Option<Native> {
    Some(match name {
        "native_getInternalFormat" => |env, _, words| {
            let bitmap = bitmap_of(env, words.object())?;
            Ok(names(bitmap.info().format).map_or(WRONG, |n| n.0.into()))
        },
        "native_getType" => |env, _, words| {
            let bitmap = bitmap_of(env, words.object())?;
            Ok(names(bitmap.info().format).map_or(WRONG, |n| n.1.into()))
        },
        "native_texImage2D" => tex_image,
        "native_texSubImage2D" => tex_sub_image,
        _ => return None,
    })
}
