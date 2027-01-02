//! The JARs of the system. The image has only the DEX files of each, and an app that opens one finds an archive with them.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use bareapk_apk::crc32;
use bareapk_os::{Errno, MadeFile, Os, Result};
use parking_lot::Mutex;

use crate::image::{BootJar, Image};

/// Puts the JARs of the image where a phone has them.
pub(crate) fn show(os: &Os, image: &Image, boot: Vec<BootJar>) -> Result<()> {
    let of_apps = image.libraries.iter().map(|library| (&library.jar, &library.files));
    for (at, files) in boot.iter().map(|jar| (&jar.at, &jar.files)).chain(of_apps) {
        if !files.is_empty() {
            let files = files.iter().map(|file| image.path(file)).collect();
            os.add_made_file(at, Arc::new(Jar::new(files)))?;
        }
    }
    Ok(())
}

/// Bytes of a header of a ZIP file without the name.
const LOCAL: usize = 30;
const CENTRAL: usize = 46;
const END: usize = 22;

/// 1 January 2009, as all files of a system, in the form of MS-DOS.
const DATE: u16 = (2009 - 1980) << 9 | 1 << 5 | 1;

/// An archive with DEX files as they are, each at an address that can be mapped.
struct Jar {
    parts: Vec<Part>,
    /// The start of each part, and the length of the archive. The sizes of the files say it.
    places: OnceLock<(Vec<Place>, u64)>,
    /// The headers hold a sum of all contents, so they are made when somebody reads the archive.
    headers: OnceLock<Headers>,
}

struct Part {
    name: String,
    path: PathBuf,
    /// Opened by the first reader.
    file: Mutex<Option<File>>,
}

#[derive(Clone, Copy)]
struct Place {
    /// Where its header begins.
    header: u64,
    /// Where its contents begin.
    data: u64,
    len: u64,
}

struct Headers {
    /// In front of each part.
    local: Vec<Vec<u8>>,
    /// Behind the last one.
    list: Vec<u8>,
}

fn failed(error: &std::io::Error) -> Errno {
    if error.kind() == std::io::ErrorKind::NotFound { Errno::ENOENT } else { Errno::EIO }
}

impl Jar {
    fn new(files: Vec<PathBuf>) -> Self {
        let part = |(i, path): (usize, PathBuf)| {
            let name = if i == 0 { "classes.dex".to_owned() } else { format!("classes{}.dex", i + 1) };
            Part { name, path, file: Mutex::new(None) }
        };
        let parts = files.into_iter().enumerate().map(part).collect();
        Self { parts, places: OnceLock::new(), headers: OnceLock::new() }
    }

    fn places(&self) -> Result<&(Vec<Place>, u64)> {
        if let Some(known) = self.places.get() {
            return Ok(known);
        }
        let mut places = Vec::with_capacity(self.parts.len());
        let (mut at, mut list) = (0, END as u64);
        for part in &self.parts {
            let len = std::fs::metadata(&part.path).map_err(|e| failed(&e))?.len();
            // The archive has no form for larger ones.
            u32::try_from(at + len).map_err(|_| Errno::EFBIG)?;
            let data = (at + (LOCAL + part.name.len()) as u64).next_multiple_of(4);
            places.push(Place { header: at, data, len });
            at = data + len;
            list += (CENTRAL + part.name.len()) as u64;
        }
        Ok(self.places.get_or_init(|| (places, at + list)))
    }

    fn headers(&self) -> Result<&Headers> {
        if let Some(known) = self.headers.get() {
            return Ok(known);
        }
        let (places, _) = self.places()?;
        let (mut local, mut list) = (Vec::with_capacity(places.len()), Vec::<u8>::new());
        for (part, place) in self.parts.iter().zip(places) {
            let contents = std::fs::read(&part.path).map_err(|e| failed(&e))?;
            if contents.len() as u64 != place.len {
                return Err(Errno::EIO);
            }
            let (sum, len, name) = (crc32(&contents), (place.len as u32).to_le_bytes(), part.name.as_bytes());
            drop(contents);
            // From the version that can read it to the length of the name. The contents are stored, without flags.
            let mut common = Vec::<u8>::with_capacity(24);
            common.extend([10, 0, 0, 0, 0, 0, 0, 0]);
            common.extend(DATE.to_le_bytes());
            common.extend(sum.to_le_bytes());
            common.extend([len, len].concat());
            common.extend((name.len() as u16).to_le_bytes());
            let filler = (place.data - place.header) as usize - LOCAL - name.len();
            let mut header = b"PK\x03\x04".to_vec();
            header.extend(&common);
            header.extend((filler as u16).to_le_bytes());
            header.extend(name);
            header.resize(header.len() + filler, 0);
            local.push(header);
            list.extend(b"PK\x01\x02\x0a\0");
            list.extend(&common);
            // No extra field, no comment, first disk, no attributes.
            list.extend([0; 12]);
            list.extend((place.header as u32).to_le_bytes());
            list.extend(name);
        }
        let start = places.last().map_or(0, |last| last.data + last.len) as u32;
        let (count, len) = ((places.len() as u16).to_le_bytes(), (list.len() as u32).to_le_bytes());
        list.extend(b"PK\x05\x06\0\0\0\0");
        list.extend([count, count].concat());
        list.extend(len);
        list.extend(start.to_le_bytes());
        list.extend([0; 2]);
        Ok(self.headers.get_or_init(|| Headers { local, list }))
    }
}

impl Part {
    fn read(&self, buf: &mut [u8], at: u64) -> Result<usize> {
        let mut own = self.file.lock();
        let file = match &mut *own {
            Some(file) => file,
            none => none.insert(File::open(&self.path).map_err(|e| failed(&e))?),
        };
        file.seek(SeekFrom::Start(at)).and_then(|_| file.read(buf)).map_err(|e| failed(&e))
    }
}

/// The bytes of a piece that begins at `from`, as many as fit.
fn copy(piece: &[u8], from: u64, buf: &mut [u8], at: u64) -> usize {
    let rest = usize::try_from(at - from).ok().and_then(|skip| piece.get(skip..)).unwrap_or_default();
    let count = rest.len().min(buf.len());
    buf[..count].copy_from_slice(&rest[..count]);
    count
}

impl MadeFile for Jar {
    fn parts(&self) -> Vec<PathBuf> {
        self.parts.iter().map(|part| part.path.clone()).collect()
    }

    fn size(&self) -> Result<u64> {
        Ok(self.places()?.1)
    }

    fn read(&self, buf: &mut [u8], at: u64) -> Result<usize> {
        let (places, size) = self.places()?;
        if at >= *size {
            return Ok(0);
        }
        let headers = self.headers()?;
        let mut done = 0;
        while done < buf.len() {
            let (now, rest) = (at + done as u64, &mut buf[done..]);
            let number = places.partition_point(|place| place.header <= now).saturating_sub(1);
            let place = places.get(number).copied().unwrap_or(Place { header: 0, data: 0, len: 0 });
            let end = place.data + place.len;
            let count = if now < place.data {
                copy(&headers.local[number], place.header, rest, now)
            } else if now < end {
                let most = rest.len().min(usize::try_from(end - now).unwrap_or(usize::MAX));
                self.parts[number].read(&mut rest[..most], now - place.data)?
            } else {
                copy(&headers.list, end, rest, now)
            };
            if count == 0 {
                break;
            }
            done += count;
        }
        Ok(done)
    }
}

#[cfg(test)]
mod tests {
    use bareapk_apk::zip::Archive;

    use super::*;

    #[test]
    fn a_jar_is_an_archive_with_all_dex_files() {
        let folder = std::env::temp_dir().join(format!("bareapk-jars-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let contents: Vec<Vec<u8>> =
            [1, 4099, 20_000].map(|len: u32| (0..len).map(|i| (i % 251) as u8).collect()).into();
        let files: Vec<PathBuf> = (0..contents.len()).map(|i| folder.join(format!("{i}.dex"))).collect();
        files.iter().zip(&contents).for_each(|(path, bytes)| std::fs::write(path, bytes).unwrap());
        let jar = Jar::new(files);
        let size = jar.size().unwrap() as usize;
        let (mut whole, mut pieces) = (vec![0; size + 9], Vec::new());
        assert_eq!(jar.read(&mut whole, 0), Ok(size));
        whole.truncate(size);
        let mut piece = [0; 777];
        while let Ok(count @ 1..) = jar.read(&mut piece, pieces.len() as u64) {
            pieces.extend_from_slice(&piece[..count]);
        }
        assert!(whole == pieces, "pieces make another file than one call");
        assert_eq!(jar.read(&mut piece, size as u64), Ok(0));
        assert_eq!(jar.parts().len(), 3);
        let archive = Archive::new(whole.into()).unwrap();
        for (name, bytes) in ["classes.dex", "classes2.dex", "classes3.dex"].iter().zip(&contents) {
            assert!(archive.read_name(name).unwrap() == bytes[..], "{name}");
        }
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(Jar::new(vec![folder.join("none.dex")]).size(), Err(Errno::ENOENT));
    }
}
