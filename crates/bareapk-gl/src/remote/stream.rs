//! Calls as numbers in memory, on their way to whoever draws.
//!
//! A block begins with five words: 0 until its calls are done, the number of its words, two words for the result of its last
//! call, and the address of the next block of the same frame, which the other side writes. After that come the calls. A call
//! is the number of its function, the number of its words with these two, and its arguments: one word for each, two for `q`,
//! and for an address one of these:
//!
//! - 0 and a number: a place in a buffer, or nothing.
//! - 1, a number of bytes, and the bytes, up to a whole word.
//! - 2, the address in two words, and the number of bytes there. The caller waits, so they stay as they are.

use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// Whoever runs the calls.
pub trait Page: Send + Sync {
    /// Starts to run a block of `words` numbers for a context, after all blocks before it. The memory stays as it is until its
    /// first word is not 0. `before` is the block before this one when that has not ended its frame, so the other side
    /// waits for the address of this one there. False when nobody can draw.
    fn send(&self, context: u32, block: *mut u32, words: usize, before: Option<*mut u32>) -> bool;

    /// Waits until the first word of a block is not 0. False when that never happens.
    fn wait(&self, block: *mut u32) -> bool;

    /// The app asks for something that nobody here has. It gets an error, and many apps end after that. Then this is the reason.
    fn lacks(&self, what: &str) {
        let _ = what;
    }
}

/// Words before the calls.
pub const HEAD: usize = 5;
const RESULT: usize = 2;
/// A block with more words is sent at once.
const FULL: usize = 1 << 16;
/// More bytes than this are not copied. The caller waits until the other side has read them.
pub(super) const LARGE: usize = 1 << 16;
/// Frames that the other side may still work on when the app starts the next one.
const AHEAD: usize = 1;

/// Memory that both sides use. Nobody has a reference to it while it is away.
struct Block {
    at: *mut u32,
    words: usize,
    room: usize,
    ends_frame: bool,
}

// SAFETY: the block owns its memory, and only the holder of the block gives it to somebody else.
unsafe impl Send for Block {}

impl Block {
    fn new(words: Vec<u32>, ends_frame: bool) -> Self {
        let mut words = ManuallyDrop::new(words);
        Self { at: words.as_mut_ptr(), words: words.len(), room: words.capacity(), ends_frame }
    }

    fn is_done(&self) -> bool {
        // SAFETY: the word lies in memory of this block, at a multiple of its size.
        unsafe { AtomicU32::from_ptr(self.at) }.load(Ordering::Acquire) != 0
    }

    fn result(&self) -> u64 {
        // SAFETY: a block has at least the words of its head, and the other side has written them before it said so.
        let word = |i: usize| u64::from(unsafe { self.at.add(RESULT + i).read() });
        word(0) | word(1) << 32
    }

    /// The memory for a new block.
    fn into_words(self) -> Vec<u32> {
        let own = ManuallyDrop::new(self);
        // SAFETY: these are the parts of the list that `new` took.
        unsafe { Vec::from_raw_parts(own.at, own.words, own.room) }
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        // SAFETY: as in `into_words`, and nobody uses the block after this.
        drop(unsafe { Vec::from_raw_parts(self.at, self.words, self.room) });
    }
}

/// The calls of one context.
pub(super) struct Stream {
    page: Arc<dyn Page>,
    context: u32,
    words: Vec<u32>,
    /// Where the call begins that is written now.
    call: usize,
    /// Blocks that the other side may still read, the oldest first.
    away: VecDeque<Block>,
    spare: Vec<Vec<u32>>,
    /// The other side does not answer any more.
    pub is_lost: bool,
}

impl Stream {
    pub fn new(page: Arc<dyn Page>, context: u32) -> Self {
        let words = vec![0; HEAD];
        Self { page, context, words, call: 0, away: VecDeque::new(), spare: Vec::new(), is_lost: false }
    }

    pub fn begin(&mut self, number: u32) {
        self.call = self.words.len();
        self.words.extend([number, 0]);
    }

    pub fn put(&mut self, word: u32) {
        self.words.push(word);
    }

    pub fn put_place(&mut self, place: u32) {
        self.words.extend([0, place]);
    }

    pub fn put_bytes(&mut self, bytes: &[u8]) {
        self.words.extend([1, bytes.len() as u32]);
        let (whole, rest) = bytes.as_chunks::<4>();
        self.words.extend(whole.iter().map(|c| u32::from_le_bytes(*c)));
        if !rest.is_empty() {
            let mut last = [0; 4];
            last[..rest.len()].copy_from_slice(rest);
            self.words.push(u32::from_le_bytes(last));
        }
    }

    pub fn put_address(&mut self, address: u64, room: usize) {
        let room = u32::try_from(room).unwrap_or(u32::MAX);
        self.words.extend([2, address as u32, (address >> 32) as u32, room]);
    }

    /// Ends the call. The other side runs it at some time after this.
    pub fn end(&mut self) {
        self.words[self.call + 1] = (self.words.len() - self.call) as u32;
        if self.words.len() > FULL {
            self.send(false);
        }
    }

    /// Ends the call and waits for its result.
    pub fn end_and_wait(&mut self) -> u64 {
        self.words[self.call + 1] = (self.words.len() - self.call) as u32;
        self.finish();
        match self.away.back() {
            Some(last) if !self.is_lost => last.result(),
            _ => 0,
        }
    }

    /// Starts everything that was called.
    pub fn send(&mut self, ends_frame: bool) {
        self.collect();
        if self.words.len() <= HEAD {
            return;
        }
        let mut next = self.spare.pop().unwrap_or_default();
        next.clear();
        next.resize(HEAD, 0);
        let mut words = std::mem::replace(&mut self.words, next);
        words[1] = words.len() as u32;
        let block = Block::new(words, ends_frame);
        let before = self.away.back().filter(|b| !b.ends_frame).map(|b| b.at);
        if !self.is_lost {
            self.is_lost = !self.page.send(self.context, block.at, block.words, before);
        }
        self.away.push_back(block);
    }

    /// Ends a frame. The caller does not get far ahead of the other side.
    pub fn end_frame(&mut self) {
        self.words[self.call + 1] = (self.words.len() - self.call) as u32;
        self.send(true);
        let open: Vec<usize> = (0..self.away.len()).filter(|i| self.away[*i].ends_frame).collect();
        if let Some(i) = open.len().checked_sub(1 + AHEAD) {
            self.wait_for(open[i]);
        }
    }

    /// Waits until all calls are done.
    pub fn finish(&mut self) {
        self.send(false);
        if !self.away.is_empty() {
            self.wait_for(self.away.len() - 1);
        }
    }

    fn wait_for(&mut self, i: usize) {
        if !self.is_lost && !self.away[i].is_done() {
            self.is_lost = !self.page.wait(self.away[i].at);
        }
    }

    /// Takes back the blocks that the other side does not need. It looks into a block until it has the next one, so the last
    /// one always stays.
    fn collect(&mut self) {
        while !self.is_lost && self.away.len() > 1 && self.away[0].is_done() && self.away[1].is_done() {
            if let Some(block) = self.away.pop_front()
                && self.spare.len() < 2
            {
                self.spare.push(block.into_words());
            }
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.finish();
        if self.is_lost {
            // Somebody may still write there, so this memory is never used again.
            self.away.drain(..).for_each(std::mem::forget);
        }
    }
}
