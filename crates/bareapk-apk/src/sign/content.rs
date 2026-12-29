//! Digests over a whole APK, for the schemes from v2 on: everything but the signing block itself.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::algorithm::Digest;

const CHUNK: usize = 1 << 20;
const PAGE: usize = 4096;
const VERITY_SALT: [u8; 8] = [0; 8];

/// The parts of an APK that are signed. In the end record, the position of the central directory counts as that of the
/// signing block.
pub(super) struct Contents<'a> {
    pub before: &'a [u8],
    pub directory: &'a [u8],
    pub end: Vec<u8>,
}

impl Contents<'_> {
    fn sections(&self) -> [&[u8]; 3] {
        [self.before, self.directory, &self.end]
    }

    /// The digest of the digests of chunks of 1 MB.
    pub fn chunked(&self, digest: Digest) -> Vec<u8> {
        let chunks: Vec<&[u8]> = self.sections().into_iter().flat_map(|s| s.chunks(CHUNK)).collect();
        let digests =
            in_parallel(&chunks, |chunk| digest.of(&[&[0xa5], &(chunk.len() as u32).to_le_bytes(), chunk]));
        digest.of(&[&[0x5a], &(chunks.len() as u32).to_le_bytes(), &digests.concat()])
    }

    /// The root of a hash tree over pages of 4 KB, followed by the length.
    pub fn verity(&self) -> Vec<u8> {
        let hash = |pages: &[u8]| Digest::Sha256.of(&[&VERITY_SALT, pages]);
        // Pages go over the borders of the sections, so what is behind the last whole page is put together.
        let len: usize = self.sections().iter().map(|s| s.len()).sum();
        let mut tail = self.before.chunks_exact(PAGE).remainder().to_vec();
        let whole: Vec<&[u8]> = self.before.chunks_exact(PAGE).collect();
        tail.extend_from_slice(self.directory);
        tail.extend_from_slice(&self.end);
        tail.resize(tail.len().next_multiple_of(PAGE), 0);
        let mut level = in_parallel(&whole, |page| hash(page)).concat();
        level.extend(tail.chunks_exact(PAGE).flat_map(hash));
        while level.len() > PAGE {
            level.resize(level.len().next_multiple_of(PAGE), 0);
            level = level.chunks_exact(PAGE).flat_map(hash).collect();
        }
        level.resize(PAGE, 0);
        let mut out = hash(&level);
        out.extend((len as u64).to_le_bytes());
        out
    }
}

/// Runs a function on all items, on several processor cores where there are any.
fn in_parallel<T: Sync, R: Send>(items: &[T], run: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(items.len() / 4).min(8);
    if threads < 2 {
        return items.iter().map(run).collect();
    }
    let step = (items.len() / threads / 4).max(1);
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, Vec<R>)> = std::thread::scope(|scope| {
        let work = || {
            let mut out = Vec::new();
            loop {
                let from = next.fetch_add(step, Ordering::Relaxed);
                let Some(part) = items.get(from..items.len().min(from + step)).filter(|p| !p.is_empty())
                else {
                    return out;
                };
                out.push((from, part.iter().map(&run).collect()));
            }
        };
        let handles: Vec<_> = (1..threads).map(|_| scope.spawn(work)).collect();
        let mut done = work();
        for handle in handles {
            match handle.join() {
                Ok(part) => done.extend(part),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        done
    });
    done.sort_by_key(|(from, _)| *from);
    done.into_iter().flat_map(|(_, part)| part).collect()
}
