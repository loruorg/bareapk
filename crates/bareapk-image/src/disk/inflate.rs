//! Random access to a deflate stream, so that a compressed disk needs no unpacked copy.
//!
//! The stream is unpacked in chunks. The state of the decoder is kept at every [`POINT_EVERY`]th chunk, so a read behind
//! the current position or before it starts from the nearest state. The last chunks stay in memory.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use bytes::Bytes;
use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};

use super::Source;
use crate::{Error, Result};

const CHUNK: usize = 1 << 20;
const WINDOW: usize = 32 << 10;
const POINT_EVERY: usize = 4;
const CACHED: usize = 64;

pub struct Inflate {
    data: Bytes,
    len: u64,
    state: Mutex<State>,
}

struct State {
    decoder: Decoder,
    points: Vec<Decoder>,
    cache: HashMap<usize, (u64, Arc<[u8]>)>,
    clock: u64,
}

/// A decoder that stands at the start of a chunk.
#[derive(Clone)]
struct Decoder {
    inner: Box<DecompressorOxide>,
    /// The last bytes before the chunk.
    window: Box<[u8]>,
    chunk: usize,
    read: usize,
}

impl Inflate {
    /// `data` is a raw deflate stream that holds `len` bytes.
    pub fn new(data: Bytes, len: u64) -> Self {
        let decoder =
            Decoder { inner: Box::default(), window: vec![0; WINDOW].into_boxed_slice(), chunk: 0, read: 0 };
        let state = State {
            points: vec![decoder.clone()],
            decoder,
            cache: HashMap::with_capacity(CACHED + 1),
            clock: 0,
        };
        Self { data, len, state: Mutex::new(state) }
    }

    fn chunk(&self, chunk: usize) -> Result<Arc<[u8]>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let state = &mut *state;
        state.clock += 1;
        if let Some((used, data)) = state.cache.get_mut(&chunk) {
            *used = state.clock;
            return Ok(data.clone());
        }
        let point = chunk / POINT_EVERY;
        if state.decoder.chunk > chunk
            || state.decoder.chunk / POINT_EVERY < point.min(state.points.len() - 1)
        {
            state.decoder = state.points[point.min(state.points.len() - 1)].clone();
        }
        loop {
            let at = state.decoder.chunk;
            let data = state.decoder.next(&self.data, self.len)?;
            let next = state.decoder.chunk;
            if next.is_multiple_of(POINT_EVERY) && next / POINT_EVERY == state.points.len() {
                state.points.push(state.decoder.clone());
            }
            if at == chunk {
                if state.cache.len() >= CACHED
                    && let Some(oldest) =
                        state.cache.iter().min_by_key(|(_, (used, _))| *used).map(|(n, _)| *n)
                {
                    state.cache.remove(&oldest);
                }
                state.cache.insert(at, (state.clock, data.clone()));
                return Ok(data);
            }
        }
    }
}

impl Decoder {
    /// Unpacks the chunk at which the decoder stands.
    fn next(&mut self, data: &[u8], len: u64) -> Result<Arc<[u8]>> {
        let at = self.chunk as u64 * CHUNK as u64;
        let want = CHUNK.min(usize::try_from(len.saturating_sub(at)).unwrap_or(CHUNK));
        let mut out = vec![0; WINDOW + want];
        out[..WINDOW].copy_from_slice(&self.window);
        let mut filled = WINDOW;
        while filled < out.len() {
            let input = data.get(self.read..).unwrap_or_default();
            let flags = inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
            let (status, read, wrote) = decompress(&mut self.inner, input, &mut out, filled, flags);
            self.read += read;
            filled += wrote;
            let more = matches!(status, TINFLStatus::HasMoreOutput) && (read > 0 || wrote > 0);
            if filled < out.len() && !more {
                let position = at + (filled - WINDOW) as u64;
                return Err(Error::malformed(
                    "deflate stream",
                    format!("it ends at {position} of {len} bytes"),
                ));
            }
        }
        self.window.copy_from_slice(&out[out.len() - WINDOW..]);
        self.chunk += 1;
        Ok(out[WINDOW..].into())
    }
}

impl Source for Inflate {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        if offset.checked_add(buf.len() as u64).is_none_or(|end| end > self.len) {
            return Err(super::outside(offset, buf.len(), self.len));
        }
        let mut done = 0;
        while done < buf.len() {
            let at = offset + done as u64;
            let data = self.chunk((at / CHUNK as u64) as usize)?;
            let part = &data[(at % CHUNK as u64) as usize..];
            let take = part.len().min(buf.len() - done);
            buf[done..done + take].copy_from_slice(&part[..take]);
            done += take;
        }
        Ok(())
    }
}
