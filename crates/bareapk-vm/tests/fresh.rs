//! New objects whose only reference is in a list on the Rust heap, where the collector does not look.

use std::sync::Mutex;

use bareapk_vm::{Env, Kind, Options, Ref, Registry, This, Thrown, Vm, Weak};

const KEEPER: &str = "com/bareapk/test/Keeper";
/// Boxes with small numbers are always there, so these are large.
const FIRST: i32 = 100_000;
const COUNT: i32 = 100;

/// Remembers the objects of a call without keeping them.
type Seen = This<Mutex<Vec<Weak>>>;

/// Makes objects in all ways, and collects garbage after each. Throws if one of them is gone or is another object.
fn keep(seen: &Seen, env: &Env) -> Result<Ref, Thrown> {
    let mut made: Vec<(i32, Ref)> = Vec::new();
    for n in FIRST..FIRST + COUNT {
        made.push((
            n,
            match n % 4 {
                0 => env.new_object("java/lang/Integer", "(I)V", (n,))?,
                1 => env.call_static("java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;", (n,))?,
                2 => env.new_array_from(&[n; 8])?,
                _ => env.catch(env.throw("java/lang/Exception", &n.to_string())),
            },
        ));
        if n % 10 == 0 {
            env.collect_garbage()
        } else {
            env.collect_new_garbage()
        }
        // These go to the places of objects that are gone.
        for _ in 0..200 {
            env.round(|| env.new_string("a text that nobody wants").map(drop))?;
        }
    }
    for (n, object) in made {
        let class = if env.is_object(object) { env.class_of(object).name() } else { "nothing".into() };
        let has = match class.as_str() {
            "java.lang.Integer" => env.field::<i32>(object, "value")?.to_string(),
            "int[]" => env.read_array::<i32>(object)?[7].to_string(),
            "java.lang.Exception" => env.string(env.field(object, "detailMessage")?)?,
            _ => class,
        };
        if has != n.to_string() {
            return Err(env.throw_state(&format!("object {} is lost, there is {has}", n - FIRST)));
        }
        seen.lock().unwrap().push(env.weak(object));
    }
    Ok(Ref::NULL)
}

fn check(env: &Env) -> Result<(), Thrown> {
    Kind::ensure(env, KEEPER, || {
        Kind::new(KEEPER, "java/lang/Object", &["java/util/concurrent/Callable"]).method("call", keep)
    })?;
    let object = env.new_of_kind(KEEPER, "()V", (), Mutex::<Vec<Weak>>::default())?;
    for _ in 0..3 {
        env.call::<Ref>(object, "call", "()Ljava/lang/Object;", ())?;
    }
    env.collect_garbage();
    let seen = env.value_of::<Mutex<Vec<Weak>>>(object)?.expect("the kind has this value");
    let seen = seen.lock().unwrap();
    let alive = seen.iter().filter(|w| env.round(|| w.get(env).is_some())).count();
    // An old word on the stack can look like a reference to one of them.
    assert!(seen.len() == 3 * COUNT as usize && alive < 10, "{alive} of {} are still there", seen.len());

    // Each round lets its objects go.
    let text = "0123456789abcdef".repeat(64);
    for _ in 0..200_000 {
        env.round(|| env.new_string(&text).map(drop))?;
    }
    let used = env.vm().java_heap_bytes();
    assert!(used < 64 << 20, "{used} bytes in use");
    Ok(())
}

#[test]
fn objects_live_until_the_native_returns() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(std::path::PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    let os = bareapk_vm::plain_os(&image, vec![]).unwrap();
    let env = Vm::start(Options::new(image, os), registry).unwrap_or_else(|e| panic!("{e}"));
    env.vm().check_collections();
    if let Err(thrown) = check(&env) {
        let thrown = env.catch(thrown);
        panic!("{}", env.describe(thrown));
    }
}
