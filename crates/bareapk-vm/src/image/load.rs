//! Starts a runtime from a start image.

use std::path::Path;
use std::sync::Arc;

use bareapk_dex::Dex;

use super::format::{self, ImageFile, Key, Kind, Refused};
use super::key;
use super::make::is_of_session;
use super::ready::Ready;
use super::roots::Roots;
use crate::class::dexfile::DexFile;
use crate::compiled::ahead::{self, Digest32, Part};
use crate::mem::heap::HeapImage;
use crate::mem::space::Space;
use crate::registry::Natives;
use crate::vm::{Memory, Options, StartImages, open_boot_files};

impl Roots {
    /// The parts of the heap that the image has.
    pub fn heap(&'static self) -> HeapImage {
        HeapImage { starts: self.starts, end: self.heap_end, large: self.large.get() }
    }
}

/// The memory of a runtime with an image from the folder that the options name, which is `ready` if that is the same. None if
/// there is none.
pub(crate) fn open(
    options: &Options,
    natives: &Natives,
    ready: Option<Ready>,
) -> Result<Option<Memory>, Refused> {
    let Some(images) = &options.start_images else { return Ok(None) };
    // The image can have what code has made of the other properties.
    if options.properties.iter().any(|(name, _)| !is_of_session(name)) {
        return Ok(None);
    }
    let key = key::of(options, natives, &images.target)?;
    if let Some(memory) = ready.and_then(|ready| ready.take(&key)) {
        return Ok(Some(memory));
    }
    find(images, key, &options.image, options.os.is_small(), options.lists_code)
}

/// Maps the image with a key, the boot files and the machine code. `lists_code` says that a profiler wants to read it.
pub(super) fn find(
    images: &StartImages,
    key: Key,
    platform: &Path,
    is_small: bool,
    lists_code: bool,
) -> Result<Option<Memory>, Refused> {
    let image = match format::open(&key::image_in(&images.folder, &key), &key) {
        Err(Refused::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let code = image.head.code;
    let mut memory = take(image, key, platform, is_small)?;
    if let Some(c) = code {
        // The methods of the image have entries into this file, so without it the image is useless.
        let name = Digest32 { digest: c.digest, length: c.length };
        let path = key::code_in(&images.folder, &key);
        let mapped = ahead::map(&memory.space, Part::Platform, &path, &key, Some(name), lists_code);
        memory.code = Some(mapped.map_err(|e| Refused::Io(std::io::Error::other(e.to_string())))?);
    }
    Ok(Some(memory))
}

/// Maps the image and the boot files at the places that they had for the maker.
fn take(image: ImageFile, key: Key, platform: &Path, is_small: bool) -> Result<Memory, Refused> {
    let place = |kind, what| image.head.section(kind).ok_or(Refused::Damaged(what));
    let (roots, tables) = (place(Kind::Roots, "the roots")?, place(Kind::Resolved, "the tables")?);
    if (roots.length as usize) < size_of::<Roots>() {
        return Err(Refused::Damaged("the roots"));
    }
    let space = Arc::new(Space::with_image(is_small, Some(&image))?);
    space.tables().set_space(&space);
    let files: Vec<(Dex<'static>, String)> =
        open_boot_files(&space, platform).map_err(|_| Refused::Old)?;
    if space.files_end() != tables.place {
        return Err(Refused::Old);
    }
    let files = DexFile::ahead(&space, files, tables.place, tables.place + tables.length);
    let files = files.ok_or(Refused::Old)?;
    // SAFETY: the section is long enough, and the maker wrote a value of this type there.
    let roots: &'static Roots = unsafe { &*space.at(roots.place).cast() };
    if !space.skip_files_to(roots.files_end) {
        return Err(Refused::Damaged("the end of the files"));
    }
    space.hold(image.file);
    Ok(Memory {
        space,
        files,
        tables: (tables.place, tables.place + tables.length),
        roots: Some(roots),
        key: Some(key),
        code: None,
    })
}
