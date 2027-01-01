//! `Region` and `RegionIterator`.

use bareapk_gfx::geom::IRect;
use bareapk_gfx::path::{Region, RegionOp};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::peers::{PathPeer, RegionPeer, read_rect, write_rect};
use crate::natives::os::parcel;

type R = Peer<RegionPeer>;

fn new(env: &Env, region: Region) -> R {
    Peer::new(env, RegionPeer(Mutex::new(region)))
}

fn op_of(number: i32) -> RegionOp {
    match number {
        0 => RegionOp::Difference,
        1 => RegionOp::Intersect,
        2 => RegionOp::Union,
        3 => RegionOp::Xor,
        4 => RegionOp::ReverseDifference,
        _ => RegionOp::Replace,
    }
}

/// Stores a result. True when something is left.
fn store(to: &RegionPeer, region: Region) -> bool {
    let filled = !region.is_empty();
    *to.0.lock() = region;
    filled
}

/// The region of an object, for the methods that are not static.
fn region(env: &Env, this: Ref) -> Result<Region, Thrown> {
    Ok(peer(env, this)?.0.lock().clone())
}

fn peer(env: &Env, this: Ref) -> Result<R, Thrown> {
    let raw = env.field::<i64>(this, "mNativeRegion")?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("the region was freed"))
}

fn bounds(env: &Env, r: R, to: Ref) -> Result<bool, Thrown> {
    let r = r.0.lock().clone();
    write_rect(env, to, r.bounds())?;
    Ok(!r.is_empty())
}

fn op_rect_region(env: &Env, to: R, rect: Ref, other: R, op: i32) -> Result<bool, Thrown> {
    let rect = Region::from(read_rect(env, rect)?);
    let other = other.0.lock().clone();
    Ok(store(&to, rect.op(&other, op_of(op))))
}

fn op_regions(_: &Env, to: R, a: R, b: R, op: i32) -> bool {
    let (a, b) = (a.0.lock().clone(), b.0.lock().clone());
    store(&to, a.op(&b, op_of(op)))
}

fn set_path(_: &Env, to: R, path: Peer<PathPeer>, clip: R) -> bool {
    let clip = clip.0.lock().clone();
    store(&to, Region::from_path(&path.get(), &clip))
}

fn boundary(_: &Env, r: R, to: Peer<PathPeer>) -> bool {
    let r = r.0.lock().clone();
    to.change(|to| {
        let fill = to.fill;
        *to = r.boundary_path();
        to.fill = fill;
    });
    !r.is_empty()
}

fn text(_: &Env, r: R) -> String {
    let region = r.0.lock();
    let rects = region.rects().map(|r| format!("({},{},{},{})", r.left, r.top, r.right, r.bottom));
    format!("SkRegion({})", rects.collect::<String>())
}

/// Reads a vector of numbers, four for each rectangle. 0 when there is no region.
fn read_parcel(env: &Env, from: Ref) -> Result<i64, Thrown> {
    if from.is_null() {
        return Ok(0);
    }
    let parcel = parcel::of_object(env, from)?;
    let count = parcel.read_i32();
    if count < 0 || count % 4 != 0 {
        return Ok(0);
    }
    let mut region = Region::default();
    for _ in 0..count / 4 {
        let [left, top, right, bottom] = std::array::from_fn(|_| parcel.read_i32());
        region = region.op_rect(IRect::new(left, top, right, bottom), RegionOp::Union);
    }
    Ok(new(env, region).raw())
}

fn write_parcel(env: &Env, r: R, to: Ref) -> Result<bool, Thrown> {
    if to.is_null() {
        return Ok(false);
    }
    let parcel = parcel::of_object(env, to)?;
    let rects: Vec<IRect> = r.0.lock().rects().collect();
    parcel.write_i32(rects.len() as i32 * 4);
    rects.iter().flat_map(|r| [r.left, r.top, r.right, r.bottom]).for_each(|n| parcel.write_i32(n));
    Ok(true)
}

/// Stores the changed region in another object, or in the same one.
fn change(env: &Env, this: Ref, to: Ref, f: impl FnOnce(Region) -> Region) -> Result<(), Thrown> {
    let made = f(region(env, this)?);
    *peer(env, to.non_null().unwrap_or(this))?.0.lock() = made;
    Ok(())
}

/// The rectangles that are left, the next one last.
struct Rects(Mutex<Vec<IRect>>);

fn register_iterator(reg: &mut Registry) {
    reg.class("android/graphics/RegionIterator")
        .method("nativeConstructor", "(J)J", |env: &Env, r: R| {
            let mut rects: Vec<IRect> = r.0.lock().rects().collect();
            rects.reverse();
            Peer::new(env, Rects(Mutex::new(rects)))
        })
        .method("nativeDestructor", "(J)V", |_: &Env, rects: Peer<Rects>| rects.free())
        .method("nativeNext", "(JLandroid/graphics/Rect;)Z", |env: &Env, rects: Peer<Rects>, to: Ref| {
            let next = rects.0.lock().pop();
            let Some(next) = next else { return Ok(false) };
            write_rect(env, to, next)?;
            Ok::<bool, Thrown>(true)
        });
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/graphics/Region")
        .method("nativeConstructor", "()J", |env: &Env| new(env, Region::default()))
        // Zero for an object whose constructor did not get to its end, because its thread ended.
        .method("nativeDestructor", "(J)V", |_: &Env, r: Option<R>| r.map_or((), R::free))
        .method("nativeSetRegion", "(JJ)V", |_: &Env, to: R, from: R| {
            let from = from.0.lock().clone();
            store(&to, from);
        })
        .method("nativeSetRect", "(JIIII)Z", |_: &Env, to: R, l: i32, t: i32, r: i32, b: i32| {
            store(&to, Region::from(IRect::new(l, t, r, b)))
        })
        .method("nativeSetPath", "(JJJ)Z", set_path)
        .method("nativeGetBounds", "(JLandroid/graphics/Rect;)Z", bounds)
        .method("nativeGetBoundaryPath", "(JJ)Z", boundary)
        .method("nativeOp", "(JIIIII)Z", |_: &Env, to: R, l: i32, t: i32, r: i32, b: i32, op: i32| {
            let own = to.0.lock().clone();
            store(&to, own.op_rect(IRect::new(l, t, r, b), op_of(op)))
        })
        .method("nativeOp", "(JLandroid/graphics/Rect;JI)Z", op_rect_region)
        .method("nativeOp", "(JJJI)Z", op_regions)
        .method("nativeEquals", "(JJ)Z", |_: &Env, a: R, b: R| {
            let a = a.0.lock().clone();
            a == *b.0.lock()
        })
        .method("nativeToString", "(J)Ljava/lang/String;", text)
        .method("nativeCreateFromParcel", "(Landroid/os/Parcel;)J", read_parcel)
        .method("nativeWriteToParcel", "(JLandroid/os/Parcel;)Z", write_parcel)
        .method("isEmpty", "()Z", |env: &Env, this: Ref| region(env, this).map(|r| r.is_empty()))
        .method("isRect", "()Z", |env: &Env, this: Ref| region(env, this).map(|r| r.is_rect()))
        .method("isComplex", "()Z", |env: &Env, this: Ref| region(env, this).map(|r| r.is_complex()))
        .method("contains", "(II)Z", |env: &Env, this: Ref, x: i32, y: i32| {
            region(env, this).map(|r| r.contains(x, y))
        })
        .method("quickContains", "(IIII)Z", |env: &Env, this: Ref, l: i32, t: i32, r: i32, b: i32| {
            region(env, this).map(|own| own.quick_contains(&IRect::new(l, t, r, b)))
        })
        .method("quickReject", "(IIII)Z", |env: &Env, this: Ref, l: i32, t: i32, r: i32, b: i32| {
            region(env, this).map(|own| own.quick_reject(&IRect::new(l, t, r, b)))
        })
        .method("quickReject", "(Landroid/graphics/Region;)Z", |env: &Env, this: Ref, other: Ref| {
            let (own, other) = (region(env, this)?, region(env, other)?);
            Ok::<bool, Thrown>(
                own.is_empty() || other.is_empty() || !own.bounds().intersects(&other.bounds()),
            )
        })
        .method(
            "translate",
            "(IILandroid/graphics/Region;)V",
            |env: &Env, this: Ref, x: i32, y: i32, to: Ref| {
                change(env, this, to, |mut r| {
                    r.translate(x, y);
                    r
                })
            },
        )
        .method("scale", "(FLandroid/graphics/Region;)V", |env: &Env, this: Ref, scale: f32, to: Ref| {
            change(env, this, to, |r| r.scaled(scale))
        });
    register_iterator(reg);
}
