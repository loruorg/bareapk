//! `NinePatch`.

use bareapk_gfx::canvas::NinePatch;
use bareapk_gfx::path::Region;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::bitmap::BitmapPeer;
use super::peers::{RegionPeer, read_rect};

/// The data of a `NinePatch`.
pub(super) struct ChunkPeer(pub NinePatch);

/// Bytes of the smallest valid data.
const SMALLEST: usize = 32;
/// Marks data that is no nine-patch, although it is long enough.
const NONE: i8 = -1;

fn is_chunk(env: &Env, from: Ref) -> Result<bool, Thrown> {
    if from.is_null() {
        return Ok(false);
    }
    let bytes = env.elements::<i8>(from)?;
    Ok(bytes.len() >= SMALLEST && bytes.get(0) != NONE)
}

fn validate(env: &Env, from: Ref) -> Result<Peer<ChunkPeer>, Thrown> {
    let bytes: Vec<u8> = env.read_array::<i8>(from)?.into_iter().map(|b| b as u8).collect();
    let patch = NinePatch::from_memory(&bytes);
    let patch = patch.ok_or_else(|| env.throw("java/lang/RuntimeException", "Array too small for chunk."))?;
    Ok(Peer::new(env, ChunkPeer(patch)))
}

/// The parts of the picture that show nothing, or 0 when all of them do.
fn transparent(env: &Env, b: Peer<BitmapPeer>, chunk: Peer<ChunkPeer>, at: Ref) -> Result<i64, Thrown> {
    let bitmap = b.live(env)?;
    let to = read_rect(env, at)?.to_rect();
    let region: Region = chunk.0.transparent_region(bitmap.width() as i32, bitmap.height() as i32, &to);
    if region.is_empty() {
        return Ok(0);
    }
    Ok(Peer::new(env, RegionPeer(Mutex::new(region))).raw())
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/graphics/NinePatch")
        .method("isNinePatchChunk", "([B)Z", is_chunk)
        .method("validateNinePatchChunk", "([B)J", validate)
        .method("nativeFinalize", "(J)V", |_: &Env, chunk: Peer<ChunkPeer>| chunk.free())
        .method("nativeGetTransparentRegion", "(JJLandroid/graphics/Rect;)J", transparent);
}
