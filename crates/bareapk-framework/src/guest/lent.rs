//! What a guest with 32 bits needs in the place of numbers and addresses that it cannot have.

use std::collections::HashMap;

use bareapk_gfx::bitmap::Bitmap;
use bareapk_native::{Loan, Thread};
use parking_lot::Mutex;

use super::Guest;

/// Short names for objects that Java code has as a `long`.
#[derive(Default)]
pub(super) struct Numbers(Mutex<Vec<i64>>);

/// Copies of pixels in the memory of the guest, with the number of their users. The key is the place of the originals.
#[derive(Default)]
pub(super) struct Pixels(Mutex<HashMap<usize, (Loan, usize)>>);

/// Names look like addresses.
const STEP: u64 = 16;

impl Guest {
    /// The name of an object of Java code. It is the number itself when the guest has room for it.
    pub(super) fn name_of(&self, is_wide: bool, number: i64) -> u64 {
        if is_wide || number == 0 {
            return number as u64;
        }
        let mut all = self.numbers.0.lock();
        let at = all.iter().position(|n| *n == number).unwrap_or_else(|| {
            all.push(number);
            all.len() - 1
        });
        (at as u64 + 1) * STEP
    }

    /// The number behind a name.
    pub(super) fn number_of(&self, t: &Thread, name: u64) -> i64 {
        if t.abi().is_wide() || name == 0 {
            return name as i64;
        }
        self.numbers.0.lock().get((name / STEP) as usize - 1).copied().unwrap_or(0)
    }

    /// The address at which the guest can work on the pixels. It needs [`take_pixels`](Self::take_pixels) when it is done.
    pub(super) fn lend_pixels(&self, t: &Thread, bitmap: &Bitmap) -> bareapk_os::Result<u64> {
        let place = bitmap.address();
        if t.abi().is_wide() {
            return Ok(place as u64);
        }
        let mut all = self.pixels.0.lock();
        if let Some((copy, users)) = all.get_mut(&place.addr()) {
            *users += 1;
            return Ok(copy.address());
        }
        let copy = t.lend(bitmap.read().bytes()[..bitmap.byte_count()].to_vec())?;
        let at = copy.address();
        all.insert(place.addr(), (copy, 1));
        Ok(at)
    }

    /// Takes over what the guest has changed.
    pub(super) fn take_pixels(&self, bitmap: &Bitmap) {
        let mut all = self.pixels.0.lock();
        let place = bitmap.address().addr();
        let Some((copy, users)) = all.get_mut(&place) else { return bitmap.notify_changed() };
        // The memory belongs to the process, so it is there as long as the loan is.
        if let Ok(new) = copy.read() {
            let mut pixels = bitmap.write();
            let len = new.len().min(pixels.bytes().len());
            pixels.bytes_mut()[..len].copy_from_slice(&new[..len]);
        }
        *users -= 1;
        if *users == 0 {
            all.remove(&place);
        }
    }
}
