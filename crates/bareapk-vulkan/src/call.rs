//! Passes a call of the app on.

/// No function of Vulkan has more arguments.
const NUMBERS: usize = 12;

/// The arguments of a call. A function takes the first ones, as many as it has.
#[derive(Clone, Copy, Default, Debug)]
pub struct Arguments {
    /// Whole numbers, addresses and handles in their order. Smaller numbers are in the lower part.
    pub numbers: [u64; NUMBERS],
    /// Numbers with a point in their order.
    pub floats: [f32; 3],
}

impl Arguments {
    /// A handle, a size or a number of 64 bits.
    pub fn wide(&self, i: usize) -> u64 {
        self.numbers[i]
    }

    /// The same arguments with another one in its place.
    pub fn with(mut self, i: usize, value: u64) -> Self {
        self.numbers[i] = value;
        self
    }

    pub fn number(&self, i: usize) -> u32 {
        self.numbers[i] as u32
    }

    /// An address in the memory of the app.
    pub fn address<T>(&self, i: usize) -> *mut T {
        self.numbers[i] as usize as *mut T
    }
}

/// Functions with numbers that have a point, and how many. All others have none.
pub fn floats_of(name: &str) -> usize {
    match name {
        "vkCmdSetLineWidth" | "vkCmdSetExtraPrimitiveOverestimationSizeEXT" => 1,
        "vkCmdSetDepthBounds" => 2,
        "vkCmdSetDepthBias" => 3,
        _ => 0,
    }
}

/// Calls a function of the computer. The caller cleans the stack in each calling convention of a 64-bit system, and each argument
/// has a place of its own. So a function never sees those that it does not have.
///
/// # Safety
///
/// `address` is a function of Vulkan with `floats` numbers that have a point, and `a` has what it needs.
pub unsafe fn call(address: usize, floats: usize, a: &Arguments) -> u64 {
    type Whole = unsafe extern "system" fn(u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64) -> u64;
    let n = &a.numbers;
    let [x, y, z] = a.floats;
    let address = address as *const ();
    // SAFETY: the types say what the function is, by the promise of the caller.
    unsafe {
        match floats {
            0 => {
                let f: Whole = std::mem::transmute(address);
                f(n[0], n[1], n[2], n[3], n[4], n[5], n[6], n[7], n[8], n[9], n[10], n[11])
            }
            1 => {
                let f: unsafe extern "system" fn(u64, f32) = std::mem::transmute(address);
                f(n[0], x);
                0
            }
            2 => {
                let f: unsafe extern "system" fn(u64, f32, f32) = std::mem::transmute(address);
                f(n[0], x, y);
                0
            }
            _ => {
                let f: unsafe extern "system" fn(u64, f32, f32, f32) = std::mem::transmute(address);
                f(n[0], x, y, z);
                0
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "system" fn eleven(
        a: u64,
        b: u32,
        c: *const u32,
        d: u32,
        e: u32,
        f: u32,
        g: *const u32,
        h: u32,
        i: *const u32,
        j: u32,
        k: *const u32,
    ) -> i32 {
        // SAFETY: the test gives addresses of numbers.
        let [c, g, i, k] = [c, g, i, k].map(|p| unsafe { p.read() });
        assert_eq!((a, b, c, d, e, f, g, h, i, j, k), (1 << 40, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11));
        -4
    }

    unsafe extern "system" fn bias(a: u64, x: f32, y: f32, z: f32) {
        assert_eq!((a, x, y, z), (7, 0.5, -1.0, 2.0));
    }

    #[test]
    fn arguments_have_their_places() {
        let numbers = [3u32, 7, 9, 11];
        let at = |i: usize| (&raw const numbers[i]) as u64;
        // The upper half of a small number can have anything.
        let junk = 0xdead_beef << 32;
        let numbers = [1 << 40, 2 | junk, at(0), 4, 5 | junk, 6, at(1), 8, at(2), 10 | junk, at(3), junk];
        let a = Arguments { numbers, ..Arguments::default() };
        // SAFETY: the function takes these.
        let result = unsafe { call(eleven as *const () as usize, 0, &a) };
        assert_eq!(result as i32, -4);
        let a = Arguments { numbers: [7; NUMBERS], floats: [0.5, -1.0, 2.0] };
        // SAFETY: as above.
        unsafe { call(bias as *const () as usize, floats_of("vkCmdSetDepthBias"), &a) };
    }
}
