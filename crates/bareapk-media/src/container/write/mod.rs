//! Writes files: packets go in, and any player reads what comes out.

mod mp4;
mod ogg;
mod web;

pub use mp4::Mp4;
pub use ogg::Ogg;
pub use web::Web;

use super::{BadMedia, Result, Track};

/// Where a file goes.
pub trait Sink: Send {
    fn write_at(&mut self, at: u64, data: &[u8]) -> std::io::Result<()>;
}

/// A file that is being written.
pub trait Output: Send {
    /// Adds a stream and returns its number. All of them come before the first packet.
    fn add(&mut self, track: Track) -> Result<usize>;
    /// Changes what a decoder must see first, which some encoders tell late.
    fn set_config(&mut self, n: usize, config: Vec<Vec<u8>>);
    /// Writes a packet of a stream. `time` is in microseconds.
    fn write(&mut self, n: usize, data: &[u8], time: i64, key: bool) -> Result<()>;
    /// Bytes that were written until now.
    fn size(&self) -> u64;
    /// Degrees by which the pictures must be turned to the right. Some kinds of files have no place for it.
    fn set_rotation(&mut self, _degrees: u32) {}
    /// Where it was recorded, in degrees north and east. Some kinds of files have no place for it.
    fn set_location(&mut self, _north: f32, _east: f32) {}
    /// Writes what is only known at the end, and closes the file.
    fn finish(self: Box<Self>) -> Result<()>;
}

/// The end of a file, where more is added.
struct Tail<S> {
    sink: S,
    at: u64,
}

impl<S: Sink> Tail<S> {
    fn put(&mut self, data: &[u8]) -> Result<()> {
        self.change(self.at, data)?;
        self.at += data.len() as u64;
        Ok(())
    }

    /// Writes over a part that is there already.
    fn change(&mut self, at: u64, data: &[u8]) -> Result<()> {
        self.sink.write_at(at, data).map_err(|e| BadMedia(format!("the file cannot be written: {e}")))
    }
}

#[cfg(test)]
impl Sink for Vec<u8> {
    fn write_at(&mut self, at: u64, data: &[u8]) -> std::io::Result<()> {
        let end = at as usize + data.len();
        if self.len() < end {
            self.resize(end, 0);
        }
        self[at as usize..end].copy_from_slice(data);
        Ok(())
    }
}
