//! `AMediaDataSource`: a file that functions of the app read.

use std::io;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};

use bareapk_media::container::Source;
use bareapk_native::{Argument, Thread, user};
use parking_lot::Mutex;

use super::{Guest, Library, signed};

/// The functions of the app and their word.
#[derive(Clone, Copy, Default)]
struct Functions {
    word: u64,
    read: u64,
    size: u64,
    close: u64,
}

#[derive(Default)]
pub(in crate::guest) struct Custom(Mutex<Functions>);

/// Asks for a part of the file: where it starts, how long it is, and who waits for it.
type Wish = (u64, usize, Sender<Option<Vec<u8>>>);

/// The file. A thread of its own calls the functions, because any thread may read.
struct Reader {
    wishes: Mutex<Sender<Wish>>,
    size: Option<u64>,
}

impl Guest {
    /// The file behind the name of an `AMediaDataSource`.
    pub(super) fn custom_source(&self, t: &mut Thread, name: u64) -> Option<Arc<dyn Source>> {
        let f = *self.sources.get(name)?.0.lock();
        if f.read == 0 {
            return None;
        }
        let size = match f.size {
            0 => None,
            function => {
                let size = t.call(function, &[f.word]).ok()?;
                u64::try_from(signed(t, size)).ok()
            }
        };
        let (wishes, wished) = channel::<Wish>();
        let started = self.worker(t, "media source", move |t| {
            for (at, count, answer) in wished {
                let Ok(place) = t.lend(vec![0; count]) else { return };
                let arguments =
                    [f.word.into(), Argument::Long(at), place.address().into(), (count as u64).into()];
                let Ok(read) = t.call(f.read, &arguments) else { return };
                let read = signed(t, read);
                let size = usize::try_from(read).unwrap_or(0).min(count);
                let part = user::read_bytes(place.address(), size).ok().filter(|_| read >= -1);
                // Nobody waits any more when the reader has given up.
                let _ = answer.send(part);
            }
        });
        started.then(|| Arc::new(Reader { wishes: Mutex::new(wishes), size }) as Arc<dyn Source>)
    }
}

impl Source for Reader {
    fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<usize> {
        let ended = || io::Error::other("the app does not read its file");
        let (answer, answered) = channel();
        self.wishes.lock().send((at, out.len(), answer)).map_err(|_| ended())?;
        let part = answered.recv().ok().flatten().ok_or_else(ended)?;
        out[..part.len()].copy_from_slice(&part);
        Ok(part.len())
    }

    fn size(&self) -> Option<u64> {
        self.size
    }
}

fn set(g: &Guest, t: &Thread, f: impl FnOnce(&mut Functions, u64)) -> super::Answer {
    if let Some(s) = g.sources.get(t.argument(0)) {
        f(&mut s.0.lock(), t.argument(1));
    }
    Ok(0)
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("AMediaDataSource_new", |g, _| Ok(g.sources.lend(Arc::default()))),
        ("AMediaDataSource_delete", |g, t| Ok(g.sources.release(t.argument(0)).into())),
        ("AMediaDataSource_setUserdata", |g, t| set(g, t, |f, v| f.word = v)),
        ("AMediaDataSource_setReadAt", |g, t| set(g, t, |f, v| f.read = v)),
        ("AMediaDataSource_setGetSize", |g, t| set(g, t, |f, v| f.size = v)),
        ("AMediaDataSource_setClose", |g, t| set(g, t, |f, v| f.close = v)),
        // Nothing asks how much of the file is there already.
        ("AMediaDataSource_setGetAvailableSize", |_, _| Ok(0)),
        ("AMediaDataSource_close", |g, t| {
            let f = g.sources.get(t.argument(0)).map(|s| *s.0.lock()).unwrap_or_default();
            if f.close != 0 {
                t.call(f.close, &[f.word])?;
            }
            Ok(0)
        }),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_without_an_app_is_an_error() {
        let (wishes, wished) = channel::<Wish>();
        drop(wished);
        let r = Reader { wishes: Mutex::new(wishes), size: Some(3) };
        assert!(r.read_at(0, &mut [0; 2]).is_err());
        assert_eq!(r.size(), Some(3));
    }
}
