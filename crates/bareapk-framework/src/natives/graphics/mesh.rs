//! `Mesh` and `MeshSpecification`: triangles whose corners and pixels run programs of the app.

use std::sync::Arc;

use bareapk_gfx::bitmap::AlphaType;
use bareapk_gfx::canvas::Op;
use bareapk_gfx::color::ColorSpace;
use bareapk_gfx::shader::runtime::{Attribute, AttributeKind, MeshProgram, ProgramMesh, UniformKind};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

use super::canvas::CanvasPeer;
use super::paint::{PaintRef, paint_or_default};
use super::peers::{SpacePeer, blend_mode};
use super::shader::check_uniform;
use super::streams::BufferPart;

/// The Rust side of a `MeshSpecification`.
struct ProgramPeer(Arc<MeshProgram>);
/// The Rust side of a `Mesh`.
struct MeshPeer(Arc<ProgramMesh>);

type P = Peer<ProgramPeer>;
type M = Peer<MeshPeer>;
type Space = Option<Peer<SpacePeer>>;

const BYTES: i32 = 4;
const STRIP: i32 = 1;

fn fields<T>(
    env: &Env,
    list: Ref,
    read: impl Fn(Ref, String, i32) -> Result<T, Thrown>,
) -> Result<Vec<T>, Thrown> {
    let mut out = Vec::new();
    for object in env.read_array::<Ref>(list)? {
        let name: Ref = env.field(object, "mName")?;
        out.push(read(object, env.string(name)?, env.field(object, "mType")?)?);
    }
    Ok(out)
}

fn new_program(
    env: &Env,
    attributes: Ref,
    stride: i32,
    passed: Ref,
    corner: String,
    pixel: String,
    space: Space,
    alpha: i32,
) -> Result<P, Thrown> {
    let attributes = fields(env, attributes, |object, name, kind| {
        let kind =
            if kind == BYTES { AttributeKind::Bytes } else { AttributeKind::Floats(kind as usize % 4 + 1) };
        let offset = env.field::<i32>(object, "mOffset")?.max(0) as usize;
        Ok(Attribute { name, kind, offset })
    })?;
    // Numbers with half of the bits come after those with all of them. Here they are the same.
    let passed = fields(env, passed, |_, name, kind| Ok((name, kind as usize % 4 + 1)))?;
    let alpha = match alpha {
        1 => AlphaType::Opaque,
        3 => AlphaType::Unpremultiplied,
        _ => AlphaType::Premultiplied,
    };
    let space = space.map_or(ColorSpace::SRGB, |s| s.0);
    let made = MeshProgram::new(attributes, stride.max(0) as usize, &passed, &corner, &pixel, space, alpha);
    let made = made.map_err(|text| env.throw_argument(&text))?;
    Ok(Peer::new(env, ProgramPeer(Arc::new(made))))
}

/// `count` pieces of a buffer from its start.
fn copied(
    env: &Env,
    buffer: Ref,
    count: i32,
    size: usize,
    start: i32,
    what: &str,
) -> Result<Vec<u8>, Thrown> {
    let bytes = BufferPart::between(env, buffer, 0, i32::MAX)?.to_vec();
    let wanted = count.max(0) as usize * size;
    if start != 0 || bytes.len() < wanted {
        let text =
            format!("The {what} buffer offset and {what} count reads beyond the end of the {what} buffer.");
        return Err(env.throw_argument(&text));
    }
    Ok(bytes[..wanted].to_vec())
}

fn check_count(env: &Env, mode: i32, count: i32, what: &str) -> Result<(), Thrown> {
    const LEAST: i32 = 3;
    if count >= LEAST {
        return Ok(());
    }
    let mode = if mode == STRIP { "triangle-strip" } else { "triangles" };
    Err(env
        .throw_argument(&format!("{mode} mode requires at least {LEAST} {what} but the count is {count}.")))
}

fn new_mesh(
    env: &Env,
    program: P,
    mode: i32,
    corners: Ref,
    _direct: bool,
    count: i32,
    start: i32,
    _left: f32,
    _top: f32,
    _right: f32,
    _bottom: f32,
) -> Result<M, Thrown> {
    let corners = copied(env, corners, count, program.0.stride(), start, "vertex")?;
    check_count(env, mode, count, "vertices")?;
    Ok(Peer::new(env, MeshPeer(Arc::new(ProgramMesh::new(program.0.clone(), corners, None, mode == STRIP)))))
}

fn new_indexed(
    env: &Env,
    program: P,
    mode: i32,
    corners: Ref,
    _direct: bool,
    count: i32,
    start: i32,
    indices: Ref,
    _indices_direct: bool,
    index_count: i32,
    index_start: i32,
    _left: f32,
    _top: f32,
    _right: f32,
    _bottom: f32,
) -> Result<M, Thrown> {
    let corners = copied(env, corners, count, program.0.stride(), start, "vertex")?;
    let indices = copied(env, indices, index_count, 2, index_start, "index")?;
    check_count(env, mode, index_count, "indices")?;
    let indices: Vec<u16> = indices.as_chunks::<2>().0.iter().map(|b| u16::from_ne_bytes(*b)).collect();
    let mesh = ProgramMesh::new(program.0.clone(), corners, Some(&indices), mode == STRIP);
    Ok(Peer::new(env, MeshPeer(Arc::new(mesh))))
}

fn set(env: &Env, mesh: &ProgramMesh, name: &str, kind: UniformKind, values: &[f32]) -> Result<(), Thrown> {
    check_uniform(env, mesh.uniform(name), name, kind, values, || mesh.set(name, kind, values))
}

fn draw(_: &Env, canvas: Peer<CanvasPeer>, mesh: M, mode: i32, paint: PaintRef) {
    let paint = canvas.paint(paint_or_default(paint));
    canvas.op(Op::Mesh(mesh.0.clone(), blend_mode(mode), Arc::new(paint)));
}

pub(super) fn register(reg: &mut Registry) {
    /// Descriptors of methods live as long as the program.
    macro_rules! descriptor {
        ($end:literal) => {
            concat!(
                "([Landroid/graphics/MeshSpecification$Attribute;I",
                "[Landroid/graphics/MeshSpecification$Varying;Ljava/lang/String;Ljava/lang/String;",
                $end
            )
        };
    }
    const PREMULTIPLIED: i32 = 2;
    reg.class("android/graphics/MeshSpecification")
        .method("nativeGetFinalizer", "()J", |env: &Env| Peer::<ProgramPeer>::finalizer(env))
        .method(
            "nativeMake",
            descriptor!(")J"),
            |env: &Env, attributes: Ref, stride: i32, passed: Ref, corner: String, pixel: String| {
                new_program(env, attributes, stride, passed, corner, pixel, None, PREMULTIPLIED)
            },
        )
        .method(
            "nativeMakeWithCS",
            descriptor!("J)J"),
            |env: &Env,
             attributes: Ref,
             stride: i32,
             passed: Ref,
             corner: String,
             pixel: String,
             space: Space| {
                new_program(env, attributes, stride, passed, corner, pixel, space, PREMULTIPLIED)
            },
        )
        .method("nativeMakeWithAlpha", descriptor!("JI)J"), new_program);
    reg.class("android/graphics/Mesh")
        .method("nativeGetFinalizer", "()J", |env: &Env| Peer::<MeshPeer>::finalizer(env))
        .method("nativeMake", "(JILjava/nio/Buffer;ZIIFFFF)J", new_mesh)
        .method("nativeMakeIndexed", "(JILjava/nio/Buffer;ZIILjava/nio/ShortBuffer;ZIIFFFF)J", new_indexed)
        .method(
            "nativeUpdateUniforms",
            "(JLjava/lang/String;FFFFI)V",
            |env: &Env, m: M, name: String, a: f32, b: f32, c: f32, d: f32, count: i32| {
                let values = [a, b, c, d];
                set(env, &m.0, &name, UniformKind::Float, &values[..count.clamp(0, 4) as usize])
            },
        )
        .method(
            "nativeUpdateUniforms",
            "(JLjava/lang/String;IIIII)V",
            |env: &Env, m: M, name: String, a: i32, b: i32, c: i32, d: i32, count: i32| {
                let values = [a, b, c, d].map(|v| v as f32);
                set(env, &m.0, &name, UniformKind::Int, &values[..count.clamp(0, 4) as usize])
            },
        )
        .method(
            "nativeUpdateUniforms",
            "(JLjava/lang/String;[FZ)V",
            |env: &Env, m: M, name: String, values: Ref, color: bool| {
                let kind = if color { UniformKind::Color } else { UniformKind::Float };
                set(env, &m.0, &name, kind, &env.read_array::<f32>(values)?)
            },
        )
        .method(
            "nativeUpdateUniforms",
            "(JLjava/lang/String;[I)V",
            |env: &Env, m: M, name: String, values: Ref| {
                let values: Vec<f32> = env.read_array::<i32>(values)?.into_iter().map(|v| v as f32).collect();
                set(env, &m.0, &name, UniformKind::Int, &values)
            },
        );
    for class in ["android/graphics/BaseCanvas", "android/graphics/BaseRecordingCanvas"] {
        reg.class(class).method("nDrawMesh", "(JJIJ)V", draw);
    }
}
