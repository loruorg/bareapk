//! What the collector takes for a reference on the stack of the host.

use std::hint::black_box;

use bareapk_vm::{Env, Options, Registry, Thrown, Vm, Weak};

/// Words of an array with its head.
const LENGTH: u32 = 8;
const BYTES: u32 = 16 + LENGTH * 4;

/// Makes an object that nobody refers to, the last one of its block. Gives a word that lies so far behind its start. The place of
/// the object itself must not stay on the stack.
#[inline(never)]
fn last_object(env: &Env, distance: u32) -> Result<(Weak, u32), Thrown> {
    env.round(|| {
        let object = env.new_array_from(&[7i32; LENGTH as usize])?;
        Ok((env.weak(object), object.offset() + distance))
    })
}

/// The same with the whole address of its end, where another object begins. None if the heap has put that elsewhere.
#[inline(never)]
fn object_before(env: &Env) -> Result<Option<(Weak, usize)>, Thrown> {
    env.round(|| {
        let object = env.new_array_from(&[7i32; LENGTH as usize])?;
        let behind = env.new_array_from(&[8i32; LENGTH as usize])?;
        let end = env.elements::<i32>(object)?.as_ptr() as usize + LENGTH as usize * 4;
        Ok((behind.offset() == object.offset() + BYTES).then(|| (env.weak(object), end)))
    })
}

/// Writes over what the calls before have left below the stack of the caller.
#[inline(never)]
fn clear_stack() {
    black_box([0u64; 2048]);
}

/// How many of 50 objects live on when the stack has a word that lies so far behind the start of each.
fn kept_by(env: &Env, distance: u32) -> Result<usize, Thrown> {
    let mut kept = 0;
    for _ in 0..50 {
        let (weak, word) = last_object(env, distance)?;
        let word = black_box([word; 4]);
        clear_stack();
        env.collect_garbage();
        black_box(&word);
        kept += usize::from(env.round(|| weak.get(env).is_some()));
    }
    Ok(kept)
}

#[test]
fn only_a_word_in_an_object_keeps_it() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(std::path::PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    let os = bareapk_vm::plain_os(&image, vec![]).unwrap();
    let env = Vm::start(Options::new(image, os), registry).unwrap_or_else(|e| panic!("{e}"));
    let kept = [0, BYTES - 4, BYTES, BYTES + 64, 4096].map(|distance| {
        kept_by(&env, distance).unwrap_or_else(|thrown| panic!("{}", env.describe(env.catch(thrown))))
    });
    eprintln!("kept by a word at the start, at the end, behind it: {kept:?}");
    assert_eq!(kept[..2], [50; 2], "compiled code can have such a word alone");
    // An old word on the stack can still look like a reference to one of them.
    assert!(kept[2..].iter().all(|count| *count < 10), "{kept:?}");
    let mut tried = 0;
    for _ in 0..50 {
        let Some((weak, end)) = object_before(&env).unwrap_or_else(|_| panic!("no memory")) else { continue };
        tried += 1;
        let end = black_box([end; 2]);
        clear_stack();
        env.collect_garbage();
        black_box(&end);
        assert!(env.round(|| weak.get(&env).is_some()), "a loop can have the end of an array alone");
    }
    assert!(tried > 20, "only {tried} objects had a neighbor");
}
