//! `VectorDrawable`, `AnimatedVectorDrawable` and `PathParser`.

use std::sync::Arc;

use bareapk_gfx::canvas::Op;
use bareapk_gfx::path::{Cap, Join, PathData};
use bareapk_gfx::vector::{
    Change, Clip, Group, Part, Repeat, Track, Vector, VectorAnimator, VectorDraw, VectorPath,
};
use bareapk_vm::{Env, Owned, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::animator::{CurvePeer, callback};
use super::canvas::CanvasPeer;
use super::peers::{ColorFilterPeer, PathPeer, ShaderPeer, read_rect};

/// The whole picture of a `VectorDrawable`. It owns its root group. Java code frees only the picture.
struct TreePeer {
    picture: Arc<Vector>,
    _root: Owned,
}
/// A group, a path or a clip, and the parts that a group owns.
struct PartPeer(Part, Mutex<Vec<Owned>>);
/// `PathParser.PathData`.
struct DataPeer(Mutex<Arc<PathData>>);
/// `VectorDrawableAnimatorRT`.
pub(super) struct VectorAnimatorPeer(pub Arc<VectorAnimator>);
/// The values of one property, before they are given to an animator.
struct HolderPeer(Mutex<Change>);

type T = Peer<TreePeer>;
type P = Peer<PartPeer>;
type D = Peer<DataPeer>;
const CLASS: &str = "android/graphics/drawable/VectorDrawable";

fn wrong(env: &Env) -> Thrown {
    env.throw_argument("this part of a vector picture is of another kind")
}

fn group(env: &Env, part: &PartPeer) -> Result<Arc<Group>, Thrown> {
    if let Part::Group(g) = &part.0 { Ok(g.clone()) } else { Err(wrong(env)) }
}

fn path(env: &Env, part: &PartPeer) -> Result<Arc<VectorPath>, Thrown> {
    if let Part::Path(p) = &part.0 { Ok(p.clone()) } else { Err(wrong(env)) }
}

fn tree(env: &Env, picture: Arc<Vector>, root: &P) -> T {
    Peer::new(env, TreePeer { picture, _root: root.owned() })
}

fn new_part(env: &Env, part: Part) -> P {
    Peer::new(env, PartPeer(part, Mutex::default()))
}

fn parse(env: &Env, text: &str) -> Result<Arc<PathData>, Thrown> {
    PathData::parse(text).map(Arc::new).map_err(|e| env.throw_argument(&e.to_string()))
}

/// The first `length` letters of a string with path data.
fn prefix(text: &str, length: i32) -> &str {
    let end = usize::try_from(length).unwrap_or(0).min(text.len());
    text.get(..end).unwrap_or(text)
}

fn draw(
    env: &Env,
    tree: T,
    canvas: Peer<CanvasPeer>,
    filter: Option<Peer<ColorFilterPeer>>,
    at: Ref,
    mirrored: bool,
    _reuse: bool,
) -> Result<i32, Thrown> {
    let bounds = read_rect(env, at)?.to_rect();
    let filter = filter.map(|f| f.0.clone());
    let Some(pixels) = tree.picture.place(&canvas.matrix(), &bounds, filter) else { return Ok(0) };
    canvas.draw_at(
        &bounds,
        mirrored,
        || Op::Live(Arc::new(VectorDraw::new(tree.picture.clone()))),
        |painter| {
            tree.picture.draw_staged(painter);
        },
    );
    Ok(pixels as i32)
}

fn register_tree(reg: &mut Registry) {
    reg.class(CLASS)
        .method("nCreateTree", "(J)J", |env: &Env, root: P| {
            Ok::<T, Thrown>(tree(env, Vector::new(group(env, &root)?), &root))
        })
        .method("nCreateTreeFromCopy", "(JJ)J", |env: &Env, from: T, root: P| {
            Ok::<T, Thrown>(tree(env, from.picture.copy(group(env, &root)?), &root))
        })
        .method("nSetRendererViewportSize", "(JFF)V", |_: &Env, tree: T, width: f32, height: f32| {
            tree.picture.set_viewport(width, height);
        })
        .method("nSetRootAlpha", "(JF)Z", |_: &Env, tree: T, alpha: f32| tree.picture.set_alpha(alpha))
        .method("nGetRootAlpha", "(J)F", |_: &Env, tree: T| tree.picture.alpha())
        .method("nSetAntiAlias", "(JZ)V", |_: &Env, tree: T, on: bool| tree.picture.set_anti_alias(on))
        .method("nSetAllowCaching", "(JZ)V", |_: &Env, _: T, _: bool| {})
        .method("nDraw", "(JJJLandroid/graphics/Rect;ZZ)I", draw);
}

fn register_parts(reg: &mut Registry) {
    reg.class(CLASS)
        .method("nCreateGroup", "()J", |env: &Env| new_part(env, Part::Group(Arc::default())))
        .method("nCreateGroup", "(J)J", |env: &Env, from: P| {
            Ok::<P, Thrown>(new_part(env, Part::Group(Arc::new(group(env, &from)?.copy()))))
        })
        .method("nCreateFullPath", "()J", |env: &Env| new_part(env, Part::Path(Arc::default())))
        .method("nCreateFullPath", "(J)J", |env: &Env, from: P| {
            Ok::<P, Thrown>(new_part(env, Part::Path(Arc::new(path(env, &from)?.copy()))))
        })
        .method("nCreateClipPath", "()J", |env: &Env| new_part(env, Part::Clip(Arc::default())))
        .method("nCreateClipPath", "(J)J", |env: &Env, from: P| {
            let Part::Clip(clip) = &from.0 else { return Err(wrong(env)) };
            let copy: Clip = clip.copy();
            Ok(new_part(env, Part::Clip(Arc::new(copy))))
        })
        .method("nSetName", "(JLjava/lang/String;)V", |_: &Env, _: P, _: Option<String>| {})
        .method("nAddChild", "(JJ)V", |env: &Env, to: P, part: P| {
            group(env, &to)?.add(part.0.clone());
            to.1.lock().push(part.owned());
            Ok::<(), Thrown>(())
        })
        .method(
            "nSetPathString",
            "(JLjava/lang/String;I)V",
            |env: &Env, part: P, text: String, length: i32| {
                part.0.set_data(parse(env, prefix(&text, length))?);
                Ok::<(), Thrown>(())
            },
        )
        .method("nSetPathData", "(JJ)V", |_: &Env, part: P, data: D| {
            part.0.set_data(data.0.lock().clone());
        });
}

/// Numbers of a group, by the index in Java.
macro_rules! group_numbers {
    ($reg:expr, $($get:literal, $set:literal => $index:literal;)*) => {{
        let mut class = $reg.class(CLASS);
        $(class
            .method($get, "(J)F", |env: &Env, part: P| {
                Ok::<f32, Thrown>(group(env, &part)?.read(|g| g.numbers()[$index]))
            })
            .method($set, "(JF)V", |env: &Env, part: P, v: f32| {
                group(env, &part)?.update(|g| g.set($index, v));
                Ok::<(), Thrown>(())
            });)*
    }};
}

/// Numbers of a path.
macro_rules! path_numbers {
    ($reg:expr, $($get:literal, $set:literal => |$p:ident| $place:expr;)*) => {{
        let mut class = $reg.class(CLASS);
        $(class
            .method($get, "(J)F", |env: &Env, part: P| {
                Ok::<f32, Thrown>(path(env, &part)?.read(|$p| $place))
            })
            .method($set, "(JF)V", |env: &Env, part: P, v: f32| {
                path(env, &part)?.update(|$p| $place = v);
                Ok::<(), Thrown>(())
            });)*
    }};
}

fn caps(number: i32) -> Cap {
    [Cap::Butt, Cap::Round, Cap::Square].get(number as usize).copied().unwrap_or(Cap::Butt)
}

fn joins(number: i32) -> Join {
    [Join::Miter, Join::Round, Join::Bevel].get(number as usize).copied().unwrap_or(Join::Miter)
}

fn update_path(
    env: &Env,
    part: P,
    width: f32,
    stroke: i32,
    stroke_alpha: f32,
    fill: i32,
    fill_alpha: f32,
    start: f32,
    end: f32,
    offset: f32,
    miter: f32,
    cap: i32,
    join: i32,
    fill_type: i32,
) -> Result<(), Thrown> {
    path(env, &part)?.update(|p| {
        (p.stroke_width, p.stroke_color, p.stroke_alpha) = (width, stroke as u32, stroke_alpha);
        (p.fill_color, p.fill_alpha, p.trim) = (fill as u32, fill_alpha, [start, end, offset]);
        (p.miter, p.cap, p.join, p.even_odd) = (miter, caps(cap), joins(join), fill_type == 1);
    });
    Ok(())
}

/// Writes the twelve values of a path as bytes, in the order of `VFullPath`.
fn read_path(env: &Env, part: P, to: Ref, length: i32) -> Result<bool, Thrown> {
    let words = path(env, &part)?.read(|p| {
        let f = f32::to_bits;
        let [start, end, offset] = p.trim.map(f);
        let numbers = [f(p.stroke_width), p.stroke_color, f(p.stroke_alpha), p.fill_color, f(p.fill_alpha)];
        let rest = [start, end, offset, p.cap as u32, p.join as u32, f(p.miter), u32::from(p.even_odd)];
        [&numbers[..], &rest].concat()
    });
    let bytes: Vec<i8> = words.iter().flat_map(|w| w.to_ne_bytes()).map(|b| b as i8).collect();
    if length as usize != bytes.len() {
        return Err(env.throw_argument("the properties of a path need 48 bytes"));
    }
    env.array_range::<i8>(to, 0, length)?.write(0, &bytes);
    Ok(true)
}

fn read_group(env: &Env, part: P, to: Ref, length: i32) -> Result<bool, Thrown> {
    let numbers = group(env, &part)?.read(|g| g.numbers());
    if length as usize != numbers.len() {
        return Err(env.throw_argument("a group has 7 properties"));
    }
    env.array_range::<f32>(to, 0, length)?.write(0, &numbers);
    Ok(true)
}

fn update_group(
    env: &Env,
    part: P,
    rotation: f32,
    px: f32,
    py: f32,
    sx: f32,
    sy: f32,
    tx: f32,
    ty: f32,
) -> Result<(), Thrown> {
    group(env, &part)?.update(|g| {
        (g.rotation, g.pivot, g.scale, g.translation) = (rotation, (px, py), (sx, sy), (tx, ty));
    });
    Ok(())
}

fn register_properties(reg: &mut Registry) {
    group_numbers!(reg,
        "nGetRotation", "nSetRotation" => 0;
        "nGetPivotX", "nSetPivotX" => 1;
        "nGetPivotY", "nSetPivotY" => 2;
        "nGetScaleX", "nSetScaleX" => 3;
        "nGetScaleY", "nSetScaleY" => 4;
        "nGetTranslateX", "nSetTranslateX" => 5;
        "nGetTranslateY", "nSetTranslateY" => 6;
    );
    path_numbers!(reg,
        "nGetStrokeWidth", "nSetStrokeWidth" => |p| p.stroke_width;
        "nGetStrokeAlpha", "nSetStrokeAlpha" => |p| p.stroke_alpha;
        "nGetFillAlpha", "nSetFillAlpha" => |p| p.fill_alpha;
        "nGetTrimPathStart", "nSetTrimPathStart" => |p| p.trim[0];
        "nGetTrimPathEnd", "nSetTrimPathEnd" => |p| p.trim[1];
        "nGetTrimPathOffset", "nSetTrimPathOffset" => |p| p.trim[2];
    );
    type S = Option<Peer<ShaderPeer>>;
    reg.class(CLASS)
        .method("nGetFullPathProperties", "(J[BI)Z", read_path)
        .method("nGetGroupProperties", "(J[FI)Z", read_group)
        .method("nUpdateFullPathProperties", "(JFIFIFFFFFIII)V", update_path)
        .method("nUpdateGroupProperties", "(JFFFFFFF)V", update_group)
        .method("nGetStrokeColor", "(J)I", |env: &Env, part: P| {
            Ok::<i32, Thrown>(path(env, &part)?.read(|p| p.stroke_color as i32))
        })
        .method("nSetStrokeColor", "(JI)V", |env: &Env, part: P, color: i32| {
            path(env, &part)?.update(|p| p.stroke_color = color as u32);
            Ok::<(), Thrown>(())
        })
        .method("nGetFillColor", "(J)I", |env: &Env, part: P| {
            Ok::<i32, Thrown>(path(env, &part)?.read(|p| p.fill_color as i32))
        })
        .method("nSetFillColor", "(JI)V", |env: &Env, part: P, color: i32| {
            path(env, &part)?.update(|p| p.fill_color = color as u32);
            Ok::<(), Thrown>(())
        })
        .method("nUpdateFullPathFillGradient", "(JJ)V", |env: &Env, part: P, shader: S| {
            path(env, &part)?.update(|p| p.fill = shader.map(|s| s.0.clone()));
            Ok::<(), Thrown>(())
        })
        .method("nUpdateFullPathStrokeGradient", "(JJ)V", |env: &Env, part: P, shader: S| {
            path(env, &part)?.update(|p| p.stroke = shader.map(|s| s.0.clone()));
            Ok::<(), Thrown>(())
        });
}

fn holder(env: &Env, change: Change) -> Peer<HolderPeer> {
    Peer::new(env, HolderPeer(Mutex::new(change)))
}

fn index(number: i32) -> usize {
    number.max(0) as usize
}

fn add_animator(
    _: &Env,
    set: Peer<VectorAnimatorPeer>,
    holder: Peer<HolderPeer>,
    curve: Peer<CurvePeer>,
    delay: i64,
    duration: i64,
    repeats: i32,
    mode: i32,
) {
    // `ValueAnimator.REVERSE`
    let repeat = if mode == 2 { Repeat::Reverse } else { Repeat::Restart };
    set.0.add(Track {
        change: holder.0.lock().clone(),
        curve: curve.0.clone(),
        delay,
        duration,
        repeats: u32::try_from(repeats).ok(),
        repeat,
    });
    // Java code gives both away with this call.
    holder.free();
    curve.free();
}

fn start(env: &Env, set: &VectorAnimatorPeer, animator: Ref, id: i32, backward: bool) {
    const RT: &str = "android/graphics/drawable/AnimatedVectorDrawable$VectorDrawableAnimatorRT";
    let listener = callback(env, animator, move |env, animator| {
        env.call_static(RT, "callOnFinished", &format!("(L{RT};I)V"), (animator, id))
    });
    if let Some(old) = set.0.start(listener, backward) {
        old();
    }
}

fn set_floats(env: &Env, holder: Peer<HolderPeer>, from: Ref, length: i32) -> Result<(), Thrown> {
    let data = env.array_range::<f32>(from, 0, length)?.to_vec();
    match &mut *holder.0.lock() {
        Change::Group(_, _, values) | Change::Path(_, _, values) | Change::Alpha(_, values) => *values = data,
        Change::Color(..) | Change::Data(..) => {}
    }
    Ok(())
}

fn set_ints(env: &Env, holder: Peer<HolderPeer>, from: Ref, length: i32) -> Result<(), Thrown> {
    let data = env.array_range::<i32>(from, 0, length)?.to_vec();
    if let Change::Color(_, _, values) = &mut *holder.0.lock() {
        *values = data.into_iter().map(|c| c as u32).collect();
    }
    Ok(())
}

fn register_animated(reg: &mut Registry) {
    type A = Peer<VectorAnimatorPeer>;
    const START: &str = "(JLandroid/graphics/drawable/AnimatedVectorDrawable$VectorDrawableAnimatorRT;I)V";
    reg.class("android/graphics/drawable/AnimatedVectorDrawable")
        .method("nCreateAnimatorSet", "()J", |env: &Env| Peer::new(env, VectorAnimatorPeer(Arc::default())))
        .method("nSetVectorDrawableTarget", "(JJ)V", |_: &Env, _: A, _: T| {})
        .method("nAddAnimator", "(JJJJJII)V", add_animator)
        .method("nSetPropertyHolderData", "(J[FI)V", set_floats)
        .method("nSetPropertyHolderData", "(J[II)V", set_ints)
        .method(
            "nCreateGroupPropertyHolder",
            "(JIFF)J",
            |env: &Env, part: P, property: i32, from: f32, to: f32| {
                let change = Change::Group(group(env, &part)?, index(property), vec![from, to]);
                Ok::<Peer<HolderPeer>, Thrown>(holder(env, change))
            },
        )
        .method(
            "nCreatePathPropertyHolder",
            "(JIFF)J",
            |env: &Env, part: P, property: i32, from: f32, to: f32| {
                let change = Change::Path(path(env, &part)?, index(property), vec![from, to]);
                Ok::<Peer<HolderPeer>, Thrown>(holder(env, change))
            },
        )
        .method(
            "nCreatePathColorPropertyHolder",
            "(JIII)J",
            |env: &Env, part: P, property: i32, from: i32, to: i32| {
                let values = vec![from as u32, to as u32];
                let change = Change::Color(path(env, &part)?, index(property), values);
                Ok::<Peer<HolderPeer>, Thrown>(holder(env, change))
            },
        )
        .method("nCreatePathDataPropertyHolder", "(JJJ)J", |env: &Env, part: P, from: D, to: D| {
            let (from, to) = (from.0.lock().clone(), to.0.lock().clone());
            holder(env, Change::Data(part.0.clone(), from, to))
        })
        .method("nCreateRootAlphaPropertyHolder", "(JFF)J", |env: &Env, tree: T, from: f32, to: f32| {
            holder(env, Change::Alpha(tree.picture.clone(), vec![from, to]))
        })
        .method("nStart", START, |env: &Env, set: A, animator: Ref, id: i32| {
            start(env, &set, animator, id, false);
        })
        .method("nReverse", START, |env: &Env, set: A, animator: Ref, id: i32| {
            start(env, &set, animator, id, true);
        })
        .method("nEnd", "(J)V", |_: &Env, set: A| set.0.end())
        .method("nReset", "(J)V", |_: &Env, set: A| set.0.reset());
}

fn register_parser(reg: &mut Registry) {
    let data = |env: &Env, data: Arc<PathData>| Peer::new(env, DataPeer(Mutex::new(data)));
    reg.class("android/util/PathParser")
        .method(
            "nParseStringForPath",
            "(JLjava/lang/String;I)V",
            |env: &Env, to: Peer<PathPeer>, text: String, length: i32| {
                let shape = parse(env, prefix(&text, length))?.to_path();
                to.set(Arc::new(shape));
                Ok::<(), Thrown>(())
            },
        )
        .method(
            "nCreatePathDataFromString",
            "(Ljava/lang/String;I)J",
            move |env: &Env, text: String, length: i32| {
                Ok::<D, Thrown>(data(env, parse(env, prefix(&text, length))?))
            },
        )
        .method("nCreateEmptyPathData", "()J", move |env: &Env| data(env, Arc::default()))
        .method("nCreatePathData", "(J)J", move |env: &Env, from: D| data(env, from.0.lock().clone()))
        .method("nCreatePathFromPathData", "(JJ)V", |_: &Env, to: Peer<PathPeer>, from: D| {
            to.set(Arc::new(from.0.lock().to_path()));
        })
        .method("nSetPathData", "(JJ)V", |_: &Env, to: D, from: D| {
            let from = from.0.lock().clone();
            *to.0.lock() = from;
        })
        .method("nCanMorph", "(JJ)Z", |_: &Env, a: D, b: D| {
            let a = a.0.lock().clone();
            a.can_morph(&b.0.lock())
        })
        .method("nInterpolatePathData", "(JJJF)Z", |_: &Env, to: D, from: D, goal: D, part: f32| {
            let (from, goal) = (from.0.lock().clone(), goal.0.lock().clone());
            let made = from.interpolate(&goal, part);
            let done = made.is_some();
            made.into_iter().for_each(|m| *to.0.lock() = Arc::new(m));
            done
        })
        .method("nFinalize", "(J)V", |_: &Env, data: D| data.free());
}

pub(super) fn register(reg: &mut Registry) {
    register_tree(reg);
    register_parts(reg);
    register_properties(reg);
    register_animated(reg);
    register_parser(reg);
}
