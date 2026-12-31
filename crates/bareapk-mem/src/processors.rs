//! How many threads can work at the same time.

/// Processors that this program may use, at least 1. On the web, the browser says it.
pub fn processors() -> usize {
    #[cfg(target_os = "wasi")]
    {
        #[link(wasm_import_module = "bareapk")]
        unsafe extern "C" {
            #[link_name = "processors"]
            safe fn of_host() -> i32;
        }
        usize::try_from(of_host()).unwrap_or(1).max(1)
    }
    #[cfg(not(target_os = "wasi"))]
    std::thread::available_parallelism().map_or(1, usize::from)
}

#[cfg(test)]
mod tests {
    #[test]
    fn there_is_a_processor() {
        assert!((1..100_000).contains(&super::processors()));
    }
}
