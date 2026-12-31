//! The pages of files that the start of an app needs: of the program, of the images and of DEX files. A session writes them
//! down, and in the next one a thread of its own brings them into the memory of the process. Each of them costs the main
//! thread a fault otherwise.

use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bareapk_os::patiently;

use super::format::Key;
use super::key;
use crate::Vm;
use crate::mem::present::{self, Page, Program};
use crate::mem::space::{Area, CELLS_APP, Source, Space};
use crate::mem::sys;

const MAGIC: &[u8; 8] = b"pages 2\n";
/// The magic, two keys, three numbers of 64 bits and three of 32.
const HEAD: usize = 8 + 32 + 32 + 3 * 8 + 3 * 4;
/// The bit of a count that says that the process has written to the pages.
const OWN: u32 = 1 << 31;

/// Pages in a row, by their numbers from the start of the program or of the range of the runtime.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Run {
    first: u32,
    count: u32,
    is_own: bool,
}

/// What pages an app needs besides those of the platform.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) struct App {
    /// The key of its files.
    pub key: Key,
    /// The date of its image, which can change for the same files. Zero without one.
    pub image: u64,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct List {
    /// The key of the start image.
    pub platform: Key,
    /// The session ran 32-bit code.
    pub is_small: bool,
    app: App,
    /// The length and the date of the program.
    program: [u64; 2],
    of_program: Vec<Run>,
    of_range: Vec<Run>,
}

/// The states of pages from `first` on, as runs.
fn runs(first: u32, pages: &[Page]) -> Vec<Run> {
    let mut out = Vec::new();
    let mut at = first;
    for run in pages.chunk_by(|a, b| a == b) {
        if let Some(is_own) = run[0] {
            out.push(Run { first: at, count: run.len() as u32, is_own });
        }
        at += run.len() as u32;
    }
    out
}

impl List {
    fn write(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend(self.platform);
        out.extend(self.app.key);
        [self.app.image, self.program[0], self.program[1]].iter().for_each(|n| out.extend(n.to_le_bytes()));
        let mut number = |n: u32| out.extend(n.to_le_bytes());
        number(self.is_small.into());
        number(self.of_program.len() as u32);
        number(self.of_range.len() as u32);
        for run in self.of_program.iter().chain(&self.of_range) {
            number(run.first);
            number(run.count | if run.is_own { OWN } else { 0 });
        }
        out
    }

    /// None if the bytes are no whole list.
    fn read(bytes: &[u8]) -> Option<List> {
        let (head, rest) = bytes.split_at_checked(HEAD)?;
        let mut head = head.strip_prefix(MAGIC)?;
        let mut take = |n: usize| {
            let (now, rest) = head.split_at(n);
            head = rest;
            now
        };
        let platform = take(32).try_into().ok()?;
        let key = take(32).try_into().ok()?;
        let mut long = || take(8).try_into().map(u64::from_le_bytes).ok();
        let (image, program) = (long()?, [long()?, long()?]);
        let mut count = || take(4).try_into().map(u32::from_le_bytes).ok();
        let is_small = count()? != 0;
        let (of_program, of_range) = (count()? as usize, count()? as usize);
        let (all, []) = rest.as_chunks::<8>() else { return None };
        let run = |bytes: &[u8; 8]| {
            let [first, count] = [0, 4].map(|at| u32::from_le_bytes([0, 1, 2, 3].map(|i| bytes[at + i])));
            Run { first, count: count & !OWN, is_own: count & OWN != 0 }
        };
        let runs: Vec<Run> = all.iter().map(run).collect();
        if of_program.checked_add(of_range) != Some(runs.len()) {
            return None;
        }
        let (a, b) = runs.split_at(of_program);
        Some(List {
            platform,
            is_small,
            app: App { key, image },
            program,
            of_program: a.to_vec(),
            of_range: b.to_vec(),
        })
    }

    fn open(file: &Path) -> Option<List> {
        List::read(&patiently(|| std::fs::read(file)).ok()?)
    }

    /// Brings the pages of the program from a thread of its own.
    pub fn bring_program_aside(&self) {
        let list = List { of_range: Vec::new(), ..self.clone() };
        aside(move || bring_program(&list));
    }

    /// Brings the pages that lie in these parts of the range.
    pub fn bring(&self, space: &Space, areas: &[Area]) {
        /// The main thread needs the pages soon, and it needs a processor too.
        const THREADS: usize = 3;
        /// Not worth another thread.
        const FEW: usize = 64;
        let runs = areas.iter().flat_map(|area| within(&self.of_range, pages_of(area)));
        let (own, others): (Vec<Run>, Vec<Run>) = runs.partition(|run| run.is_own);
        let work = |n: usize, of: usize| {
            // A read brings the pages around along. To copy one of them afterwards would interrupt each thread of the process,
            // so the pages that the session writes to come first.
            for runs in [&own, &others] {
                for run in &runs[n * runs.len() / of..(n + 1) * runs.len() / of] {
                    // SAFETY: the areas are mapped as long as `space` lives.
                    unsafe { bring(space.at(0), *run) }
                }
            }
        };
        let threads = if own.len() + others.len() < FEW { 1 } else { THREADS };
        std::thread::scope(|scope| {
            for n in 1..threads {
                let thread = std::thread::Builder::new().name("read ahead".into());
                // Without the thread its pages come one by one.
                let _ = thread.spawn_scoped(scope, move || work(n, threads));
            }
            work(0, threads);
        });
    }
}

/// The list of the last session of this program with the app, or with any app. `app` is the folder of the images of the app,
/// and `images` that of the start images.
pub(super) fn last_list(app: &Path, images: &Path) -> Option<List> {
    let program = identity(&present::program()?).ok()?;
    let fits = |file: &Path| List::open(file).filter(|list| list.program == program);
    fits(&list_in(app)).or_else(|| {
        let files = std::fs::read_dir(images).ok()?.flatten().map(|e| e.path());
        files.filter(|p| p.extension().is_some_and(|e| e == "pages")).find_map(|p| fits(&p))
    })
}

/// The parts of runs that lie in some pages.
fn within(runs: &[Run], pages: Range<u32>) -> impl Iterator<Item = Run> {
    let cut = move |run: &Run| {
        let (first, end) = (run.first.max(pages.start), run.first.saturating_add(run.count).min(pages.end));
        (first < end).then(|| Run { first, count: end - first, ..*run })
    };
    runs.iter().filter_map(cut)
}

/// # Safety
/// The pages are mapped behind `base`, which is the start of a page.
unsafe fn bring(base: *mut u8, run: Run) {
    let size = sys::page_size();
    let (p, len) = (base.wrapping_add(run.first as usize * size), run.count as usize * size);
    // SAFETY: passed on to the caller.
    unsafe { if run.is_own { present::bring_own(p, len) } else { present::bring(p, len) } }
}

fn pages_of(area: &Area) -> Range<u32> {
    let size = sys::page_size() as u32;
    area.start / size..(area.start + area.length).div_ceil(size)
}

fn identity(program: &Program) -> io::Result<[u64; 2]> {
    let file = program.path.metadata()?;
    Ok([file.len(), date(&file)])
}

pub(super) fn date(file: &std::fs::Metadata) -> u64 {
    let changed = file.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    changed.map_or(0, |d| d.as_nanos() as u64)
}

fn bring_program(list: &List) {
    let Some(program) = present::program().filter(|p| identity(p).is_ok_and(|id| id == list.program)) else {
        return;
    };
    let size = sys::page_size();
    let base = program.parts[0].0;
    for (start, len) in &program.parts {
        let first = ((start - base) / size) as u32;
        for run in within(&list.of_program, first..first + (len / size) as u32) {
            // SAFETY: the part of the program is mapped as long as its code runs.
            unsafe { bring(std::ptr::with_exposed_provenance_mut(base), run) };
        }
    }
}

/// The list of an app in the folder of its images.
fn list_in(folder: &Path) -> PathBuf {
    folder.join("start.pages")
}

/// Without the thread the pages come one by one.
fn aside(work: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name("read ahead".into()).spawn(work);
}

impl Vm {
    /// Brings the pages of the files that were mapped since the last call, as far as the last start needed them.
    pub(crate) fn read_ahead(&self) {
        let areas = self.space().new_areas();
        let Some(platform) = self.start_image_key().copied().filter(|_| !areas.is_empty()) else { return };
        let app = self.app_image.get().map(|image| image.pages_key());
        let files: Vec<PathBuf> = self.lists_of_pages(&platform).into_iter().flatten().collect();
        let space: Arc<Space> = self.share_space();
        aside(move || {
            let list = files.iter().filter_map(|f| List::open(f)).find(|list| list.platform == platform);
            let list = list.filter(|list| app.is_none_or(|app| list.app == app));
            if let Some(list) = &list {
                return list.bring(&space, &areas);
            }
            // The image of an app is small. A start image is so large that a list from this session is better.
            let is_worth =
                |a: &&Area| a.of == Source::AppImage || a.of == Source::StartImage && !present::KNOWS;
            for area in areas.iter().filter(is_worth) {
                let pages = pages_of(area);
                let whole = Run { first: pages.start, count: pages.len() as u32, is_own: false };
                // SAFETY: the area is mapped as long as `space` lives.
                unsafe { bring(space.at(0), whole) }
            }
        });
    }

    /// The files with the lists for this session: that of the app, and that for all apps without one.
    fn lists_of_pages(&self, platform: &Key) -> [Option<PathBuf>; 2] {
        let of_app = self.options.app_images.as_deref().map(list_in);
        let of_all = self.options.start_images.as_ref();
        [of_app, of_all.map(|images| key::image_in(&images.folder, platform).with_extension("pages"))]
    }

    /// Writes down which pages this session has, for the next start of the app. Good for a session that is a moment old. It
    /// does nothing if a list for the same files is there, or on a system that does not tell.
    pub fn keep_pages(&self) -> io::Result<()> {
        let (Some(platform), Some(image)) = (self.start_image_key(), self.app_image.get()) else {
            return Ok(());
        };
        let Some(program) = present::program() else { return Ok(()) };
        let list = List {
            platform: *platform,
            is_small: self.options.os.is_small(),
            app: image.pages_key(),
            program: identity(&program)?,
            of_program: Vec::new(),
            of_range: Vec::new(),
        };
        let is_new = |file: &Path| {
            List::open(file).is_none_or(|old| {
                (old.platform, old.app, old.program) != (list.platform, list.app, list.program)
            })
        };
        let [of_app, of_all] = self.lists_of_pages(platform);
        let of_app = of_app.filter(|file| is_new(file));
        let of_all = of_all.filter(|file| !file.exists());
        if of_app.is_none() && of_all.is_none() {
            return Ok(());
        }
        let (size, base) = (sys::page_size(), program.parts[0].0);
        let mut of_program = Vec::new();
        for (start, len) in &program.parts {
            of_program.extend(runs(((start - base) / size) as u32, &present::pages(*start, *len)?));
        }
        // The linker of the system has written to these already.
        of_program.retain(|run| !run.is_own);
        let of_areas = |areas: &[Area]| -> io::Result<Vec<Run>> {
            let mut out = Vec::new();
            for area in areas {
                let start = self.space().at(area.start) as usize;
                out.extend(runs(pages_of(area).start, &present::pages(start, area.length as usize)?));
            }
            Ok(out)
        };
        let areas = self.space().areas();
        if let Some(file) = of_app {
            write(&file, &List { of_program: of_program.clone(), of_range: of_areas(&areas)?, ..list })?;
        }
        if let Some(file) = of_all {
            // Which DEX files an app needs is its own matter, and so are the cells of its code.
            let of_start = |a: &Area| matches!(a.of, Source::StartImage | Source::Memory);
            let areas: Vec<Area> = areas.into_iter().filter(|a| of_start(a) && a.start < CELLS_APP).collect();
            write(&file, &List { app: App::default(), of_program, of_range: of_areas(&areas)?, ..list })?;
        }
        Ok(())
    }
}

/// Another session can read the file meanwhile, so it appears as a whole.
fn write(file: &Path, list: &List) -> io::Result<()> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let new = file.with_extension(format!("{}.new", bareapk_mem::process_id()));
    std::fs::write(&new, list.write())?;
    patiently(|| std::fs::rename(&new, file))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(first: u32, count: u32, is_own: bool) -> Run {
        Run { first, count, is_own }
    }

    #[test]
    fn runs_of_pages() {
        let (shared, own) = (Some(false), Some(true));
        let found = runs(10, &[None, shared, shared, own, None, None, own]);
        assert_eq!(found, [run(11, 2, false), run(13, 1, true), run(16, 1, true)]);
        let cut: Vec<_> = within(&found, 12..16).collect();
        assert_eq!(cut, [run(12, 1, false), run(13, 1, true)]);
    }

    #[test]
    fn a_list_comes_back_from_its_file() {
        let list = List {
            platform: [1; 32],
            is_small: true,
            app: App { key: [2; 32], image: 3 },
            program: [4, 5],
            of_program: vec![run(6, 7, false)],
            of_range: vec![run(8, 9, true), run(u32::MAX, OWN - 1, false)],
        };
        let bytes = list.write();
        assert_eq!(List::read(&bytes), Some(list));
        for n in 0..bytes.len() {
            assert_eq!(List::read(&bytes[..n]), None, "{n} bytes");
        }
        assert_eq!(List::read(&[&bytes[..], &[0; 8]].concat()), None);
    }
}
