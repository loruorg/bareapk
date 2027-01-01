//! Classes that are made at run time, with a Rust value for each object.

use std::sync::atomic::AtomicI32;
use std::sync::atomic::Ordering::Relaxed;

use bareapk_vm::{Env, Kind, Options, Ref, Registry, Service, This, Thrown, Vm};

const COUNTER: &str = "com/bareapk/test/Counter";

/// An iterator that counts down, with a method for which the interface has code already.
fn check(env: &Env) -> Result<(), Thrown> {
    type C = This<AtomicI32>;
    Kind::ensure(env, COUNTER, || {
        Kind::new(COUNTER, "java/lang/Object", &["java/util/Iterator"])
            .method("hasNext", |c: &C, _: &Env| c.load(Relaxed) > 0)
            .method("next", |c: &C, env: &Env| env.new_string(&c.fetch_sub(1, Relaxed).to_string()))
            .method("remove", |c: &C, _: &Env| c.store(0, Relaxed))
    })?;
    let object = env.new_of_kind(COUNTER, "()V", (), AtomicI32::new(5))?;
    let next = || env.string(env.call(object, "next", "()Ljava/lang/Object;", ())?);
    assert_eq!((next()?, next()?), ("5".into(), "4".into()));
    assert!(env.call::<bool>(object, "hasNext", "()Z", ())?);
    // The interface itself would throw.
    env.call::<()>(object, "remove", "()V", ())?;
    assert!(!env.call::<bool>(object, "hasNext", "()Z", ())?);

    let wrong = Kind::<()>::new("com/bareapk/test/Wrong", "java/lang/Object", &["java/util/Iterator"])
        .method("hasNxt", |_: &This<()>, _: &Env| Ref::NULL)
        .build(env);
    let thrown = env.catch(wrong.expect_err("no method has this name"));
    assert!(env.describe(thrown).contains("no such method"));
    a_service_completes_its_superclass(env)
}

/// What the class above leaves open belongs to the service, as the methods of its interfaces do.
fn a_service_completes_its_superclass(env: &Env) -> Result<(), Thrown> {
    let list = Service::new("com/bareapk/test/Numbers", "java/util/AbstractList", &[], 3)
        .method("size", |count: &i32, _: &Env| *count)
        .method("get", |_: &i32, env: &Env, at: i32| env.new_string(&at.to_string()))
        .build(env)?;
    let text = env.string(env.call(list, "toString", "()Ljava/lang/String;", ())?)?;
    assert_eq!(text, "[0, 1, 2]");
    Ok(())
}

#[test]
fn methods_are_rust_functions() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(std::path::PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    let os = bareapk_vm::plain_os(&image, vec![]).unwrap();
    let env = Vm::start(Options::new(image, os), registry).unwrap_or_else(|e| panic!("{e}"));
    if let Err(thrown) = check(&env) {
        let thrown = env.catch(thrown);
        panic!("{}", env.describe(thrown));
    }
}
