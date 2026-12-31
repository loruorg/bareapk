//! Computations that can panic.

/// Runs `f`, and gives `None` when it panics. The text of the panic goes to the error output.
///
/// This is for pure computations of libraries that check themselves with assertions. On the web nothing goes up through the
/// calls after a panic: the host ends the call, and everything stays as it was at that moment. So `f` must hold no lock,
/// touch no object of the Java heap, and call no code of the runtime. The memory that it has at that moment is lost, and
/// [`std::thread::panicking`] stays true in that thread. Nobody may use a value again that `f` was changing.
///
/// ```
/// assert_eq!(bareapk_mem::attempt(|| 6 * 7), Some(42));
/// ```
pub fn attempt<R>(f: impl FnOnce() -> R) -> Option<R> {
    #[cfg(target_os = "wasi")]
    return web::attempt(f);
    #[cfg(not(target_os = "wasi"))]
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok()
}

#[cfg(target_os = "wasi")]
mod web {
    use std::ffi::c_void;

    #[link(wasm_import_module = "bareapk")]
    unsafe extern "C" {
        /// Calls `f` with `data`. The host catches a trap in it, which is how a panic ends, sets the stack pointer back to its
        /// value before the call, and answers 0. Else it answers 1.
        #[link_name = "attempt"]
        fn call_by_host(f: extern "C" fn(*mut c_void), data: *mut c_void) -> i32;
    }

    struct Call<F, R> {
        f: Option<F>,
        result: Option<R>,
    }

    impl<F: FnOnce() -> R, R> Call<F, R> {
        extern "C" fn run(this: *mut c_void) {
            // SAFETY: the function below gives a value of this type, and uses it again only after the call.
            let this = unsafe { &mut *this.cast::<Self>() };
            this.result = this.f.take().map(|f| f());
        }
    }

    pub fn attempt<F: FnOnce() -> R, R>(f: F) -> Option<R> {
        let mut call = Call { f: Some(f), result: None };
        // SAFETY: `run` gets the type that it expects, and the value lives through the call.
        let is_done = unsafe { call_by_host(Call::<F, R>::run, (&raw mut call).cast()) } != 0;
        if is_done { call.result } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::attempt;

    fn sum(numbers: &[u32], depth: u32) -> u32 {
        assert!(numbers.len() > 2, "too few numbers");
        if depth == 0 { numbers.iter().sum() } else { sum(numbers, depth - 1) + 1 }
    }

    fn rounds() {
        for round in 0..100 {
            assert_eq!(attempt(|| sum(&[1, 2, 3], round)), Some(6 + round));
            let text = attempt(|| {
                let numbers = vec![round; 2];
                sum(&numbers, round).to_string()
            });
            assert_eq!(text, None);
        }
    }

    #[test]
    fn a_panic_gives_none() {
        // The tests change the hook for panics, which a thread that has had one cannot do on the web.
        assert!(std::thread::spawn(rounds).join().is_ok());
    }
}
