//! `PdfDocument` and `PdfRenderer`.

use std::sync::Arc;

use bareapk_gfx::canvas::Recorder;
use bareapk_gfx::geom::{IRect, Matrix, Rect};
use bareapk_pdf::{Page, PdfError, PdfFile};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::bitmap::BitmapPeer;
use super::canvas::CanvasPeer;
use super::peers::{MatrixPeer, matrix};
use super::streams::{JavaOutput, read_file};

/// The Rust side of a `PdfDocument`.
#[derive(Default)]
struct Document {
    pages: Vec<Page>,
    /// The page that the app draws now, with the number of its canvas.
    open: Option<(Page, i64)>,
}

type D = Peer<Mutex<Document>>;

fn start_page(
    env: &Env,
    document: D,
    width: i32,
    height: i32,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> Peer<CanvasPeer> {
    let canvas = Peer::new(env, CanvasPeer::recording((right - left).max(1), (bottom - top).max(1)));
    let content = Rect::new(left as f32, top as f32, right as f32, bottom as f32);
    let page = Page { width, height, content, list: Arc::default() };
    document.lock().open = Some((page, canvas.raw()));
    canvas
}

fn finish_page(env: &Env, document: &Mutex<Document>) {
    let mut document = document.lock();
    let Some((mut page, canvas)) = document.open.take() else { return };
    let canvas = Peer::<CanvasPeer>::from_raw(env, canvas);
    if let Some(list) = canvas.and_then(|c| c.record(Recorder::finish)) {
        page.list = Arc::new(list);
    }
    document.pages.push(page);
}

fn write(env: &Env, document: D, stream: Ref, storage: Ref) -> Result<(), Thrown> {
    let pages = document.lock().pages.clone();
    let bytes = env.blocking(|| bareapk_pdf::write(&pages));
    let bytes = bytes.map_err(|error| env.throw_io(&error.to_string()))?;
    JavaOutput::new(env, stream, storage).write(&bytes)
}

fn register_document(reg: &mut Registry) {
    reg.class("android/graphics/pdf/PdfDocument")
        .method("nativeCreateDocument", "()J", |env: &Env, _: Ref| {
            Peer::new(env, Mutex::<Document>::default())
        })
        .method("nativeStartPage", "(JIIIIII)J", start_page)
        .method("nativeFinishPage", "(J)V", |env: &Env, _: Ref, document: D| finish_page(env, &document))
        .method(
            "nativeWriteTo",
            "(JLjava/io/OutputStream;[B)V",
            |env: &Env, _: Ref, document: D, stream: Ref, storage: Ref| write(env, document, stream, storage),
        )
        .method("nativeClose", "(J)V", |_: &Env, _: Ref, document: D| document.free());
}

type F = Peer<Arc<PdfFile>>;

/// The Rust side of a `PdfRenderer.Page`.
struct OpenPage(usize);

fn open(env: &Env, fd: i32, size: i64) -> Result<F, Thrown> {
    /// Numbers of the errors that apps see in the text.
    const FORMAT: i32 = 3;
    const PASSWORD: i32 = 4;
    let bytes = read_file(env, fd, usize::try_from(size).ok())?;
    let text = |number: i32| format!("cannot create document. Error: {number}");
    match env.blocking(|| PdfFile::open(bytes)) {
        Ok(file) => Ok(Peer::new(env, Arc::new(file))),
        Err(PdfError::Locked) => Err(env.throw("java/lang/SecurityException", &text(PASSWORD))),
        Err(_) => Err(env.throw_io(&text(FORMAT))),
    }
}

fn open_page(env: &Env, file: F, index: i32, size: Ref) -> Result<Peer<OpenPage>, Thrown> {
    let index = index.max(0) as usize;
    let found = env.blocking(|| file.page_size(index));
    let (width, height) = found.map_err(|_| env.throw_state("cannot load page"))?;
    env.set_field(size, "x", width as i32)?;
    env.set_field(size, "y", height as i32)?;
    Ok(Peer::new(env, OpenPage(index)))
}

fn draw_page(
    env: &Env,
    file: F,
    page: Peer<OpenPage>,
    to: Peer<BitmapPeer>,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    m: Option<Peer<MatrixPeer>>,
    _mode: i32,
) -> Result<(), Thrown> {
    let to = to.live(env)?;
    let m = matrix(m).unwrap_or(Matrix::IDENTITY);
    let drawn = env.blocking(|| file.draw(page.0, &to, &m, IRect::new(left, top, right, bottom)));
    drawn.map_err(|error| env.throw_state(&error.to_string()))
}

fn register_renderer(reg: &mut Registry) {
    reg.class("android/graphics/pdf/PdfRenderer")
        .method("nativeCreate", "(IJ)J", open)
        .method("nativeClose", "(J)V", |_: &Env, file: F| file.free())
        .method("nativeGetPageCount", "(J)I", |env: &Env, file: F| env.blocking(|| file.page_count()) as i32)
        // Files that ask for their own size on paper are rare, and nothing is printed here.
        .method("nativeScaleForPrinting", "(J)Z", |_: &Env, _: F| true)
        .method("nativeOpenPageAndGetSize", "(JILandroid/graphics/Point;)J", open_page)
        .method("nativeClosePage", "(J)V", |_: &Env, page: Peer<OpenPage>| page.free())
        .method("nativeRenderPage", "(JJJIIIIJI)V", draw_page);
}

pub(super) fn register(reg: &mut Registry) {
    register_document(reg);
    register_renderer(reg);
}
