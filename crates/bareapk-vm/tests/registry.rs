//! Compares all native methods in the registry with the classes of the platform.

use bareapk_vm::{Options, Registry, Vm};

#[test]
fn entries_fit_the_platform() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(std::path::PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    let os = bareapk_vm::plain_os(&image, vec![]).unwrap();
    let env = Vm::start(Options::new(image, os), registry).unwrap_or_else(|e| panic!("{e}"));
    let wrong = Registry::check(&env);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
