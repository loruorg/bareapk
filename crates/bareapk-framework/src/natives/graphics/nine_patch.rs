//! `NinePatch`.

use std::collections::HashMap;
use std::sync::Arc;

use bareapk_gfx::canvas::NinePatch;
use bareapk_gfx::path::Region;
use bareapk_vm::{Env, Owned, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::bitmap::BitmapPeer;
use super::peers::{RegionPeer, read_rect};
use crate::code::Lent;
use crate::session::session;

/// The data of a `NinePatch`.
struct ChunkPeer {
    patch: Arc<NinePatch>,
    bytes: Box<[u8]>,
}

/// The data that libraries of the app read, by its address. Qt takes the address out of the field `mNativeChunk`, finds a
/// `Res_png_9patch` there, and writes into it.
#[derive(Default)]
struct Shown(Mutex<HashMap<i64, Seen>>);

struct Seen {
    patch: Arc<NinePatch>,
    /// The number that the field had before. It ends together with the address.
    _chunk: Owned,
    _bytes: Lent,
}

/// Bytes of the smallest valid data.
const SMALLEST: usize = 32;
/// Marks data that is no nine-patch, although it is long enough.
const NONE: i8 = -1;
/// The field of the class that leads to the data.
const FIELD: &str = "mNativeChunk";

fn is_chunk(env: &Env, from: Ref) -> Result<bool, Thrown> {
    if from.is_null() {
        return Ok(false);
    }
    let bytes = env.elements::<i8>(from)?;
    Ok(bytes.len() >= SMALLEST && bytes.get(0) != NONE)
}

fn validate(env: &Env, from: Ref) -> Result<Peer<ChunkPeer>, Thrown> {
    let bytes: Box<[u8]> = env.read_array::<i8>(from)?.into_iter().map(|b| b as u8).collect();
    let patch = NinePatch::from_memory(&bytes);
    let patch = patch.ok_or_else(|| env.throw("java/lang/RuntimeException", "Array too small for chunk."))?;
    Ok(Peer::new(env, ChunkPeer { patch: Arc::new(patch), bytes }))
}

/// Puts an address into the field, where the app's libraries can read and write the data.
fn show(env: &Env, patch: Ref) -> Result<(), Thrown> {
    let Some(chunk) = Peer::<ChunkPeer>::from_raw(env, env.field(patch, FIELD)?) else { return Ok(()) };
    let Some(loan) = session(env).code.lend(chunk.bytes.to_vec()) else { return Ok(()) };
    let address = loan.address() as i64;
    let seen = Seen { patch: chunk.patch.clone(), _chunk: chunk.owned(), _bytes: loan };
    env.vm().extension::<Shown>().0.lock().insert(address, seen);
    env.set_field(patch, FIELD, address)
}

/// The data for the number in the field.
pub(super) fn patch(env: &Env, chunk: i64) -> Result<Arc<NinePatch>, Thrown> {
    if let Some(chunk) = Peer::<ChunkPeer>::from_raw(env, chunk) {
        return Ok(chunk.patch.clone());
    }
    let shown = env.vm().extension::<Shown>();
    let found = shown.0.lock().get(&chunk).map(|seen| seen.patch.clone());
    found.ok_or_else(|| env.throw("java/lang/NullPointerException", "the NinePatch has no data"))
}

fn finalize(env: &Env, chunk: i64) {
    match Peer::<ChunkPeer>::from_raw(env, chunk) {
        Some(chunk) => chunk.free(),
        None => drop(env.vm().extension::<Shown>().0.lock().remove(&chunk)),
    }
}

/// The parts of the picture that show nothing, or 0 when all of them do.
fn transparent(env: &Env, b: Peer<BitmapPeer>, chunk: i64, at: Ref) -> Result<i64, Thrown> {
    let bitmap = b.live(env)?;
    let to = read_rect(env, at)?.to_rect();
    let patch = patch(env, chunk)?;
    let region: Region = patch.transparent_region(bitmap.width() as i32, bitmap.height() as i32, &to);
    if region.is_empty() {
        return Ok(0);
    }
    Ok(Peer::new(env, RegionPeer(Mutex::new(region))).raw())
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/graphics/NinePatch")
        .method("isNinePatchChunk", "([B)Z", is_chunk)
        .method("validateNinePatchChunk", "([B)J", validate)
        .method("nativeFinalize", "(J)V", finalize)
        .method("nativeGetTransparentRegion", "(JJLandroid/graphics/Rect;)J", transparent)
        .shown(FIELD, show);
}
