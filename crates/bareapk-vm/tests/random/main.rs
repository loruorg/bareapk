//! Compares machine code with the interpreter, bit for bit, for methods made of random numbers: results, exceptions, fields
//! and arrays.
//!
//! `BAREAPK_IMAGE` names the platform image. `BAREAPK_SEEDS=FIRST,COUNT` picks other programs than those of each run.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use bareapk_jit::Options as Jit;
use bareapk_vm::{Class, Env, JavaType, Options, Ref, Thrown, Vm};

#[path = "../common/mod.rs"]
mod common;
mod program;
#[path = "../../../bareapk-dex/tests/support/mod.rs"]
#[allow(dead_code)]
mod support;

use program::{ARRAYS, FIELDS, FUEL, NAMES, PARAMS, STATICS, returns};

/// Elements of each array.
const LENGTH: usize = 8;

/// The bits of a number. All kinds of "not a number" are equal, because processors differ there.
trait Bits: JavaType {
    fn bits(self) -> i64;
    fn some(n: i64) -> Self;
}
macro_rules! bits {
    ($($t:ty, |$v:ident| $bits:expr, |$n:ident| $some:expr;)*) => {$(
        impl Bits for $t {
            fn bits(self) -> i64 { let $v = self; $bits }
            fn some($n: i64) -> Self { $some }
        }
    )*};
}
bits! {
    i32, |v| v.into(), |n| (n as i32).wrapping_mul(77).wrapping_sub(100);
    i64, |v| v, |n| n.wrapping_mul(0x1_2345_6789).wrapping_sub(7);
    i8, |v| v.into(), |n| (n as i8).wrapping_mul(31);
    i16, |v| v.into(), |n| (n as i16).wrapping_mul(7777);
    u16, |v| v.into(), |n| (n as u16).wrapping_mul(9999);
    bool, |v| v.into(), |n| n % 2 == 1;
    f32, |v| if v.is_nan() { 1 } else { v.to_bits().into() }, |n| n as f32 * 1.25 - 3.0;
    f64, |v| if v.is_nan() { 1 } else { v.to_bits() as i64 }, |n| n as f64 * 1e5 - 0.5;
}

/// Runs `$f::<T>` for the Rust type of a descriptor.
macro_rules! typed {
    ($ty:expr, $f:ident($($arg:expr),*)) => {
        match $ty {
            "I" => $f::<i32>($($arg),*),
            "J" => $f::<i64>($($arg),*),
            "F" => $f::<f32>($($arg),*),
            "D" => $f::<f64>($($arg),*),
            "Z" => $f::<bool>($($arg),*),
            "B" => $f::<i8>($($arg),*),
            "C" => $f::<u16>($($arg),*),
            "S" => $f::<i16>($($arg),*),
            other => panic!("no number: {other}"),
        }
    };
}

/// The classes and objects of one program.
struct World<'a> {
    env: &'a Env,
    g: &'a Class,
    methods: &'a Class,
    objects: Ref,
}

fn set_static<T: Bits>(w: &World, name: &str, n: i64) -> Result<(), Thrown> {
    let id = w.env.static_field_id::<T>(w.g, name)?;
    w.env.set(Ref::NULL, id, T::some(n));
    Ok(())
}
fn set_field<T: Bits>(w: &World, object: Ref, name: &str, n: i64) -> Result<(), Thrown> {
    w.env.set_field(object, name, T::some(n))
}
fn set_array<T: Bits>(w: &World, name: &str, n: i64) -> Result<(), Thrown> {
    let values: Vec<T> = (0..LENGTH as i64).map(|i| T::some(i + n)).collect();
    let array = w.env.new_array_from(&values)?;
    w.env.set(Ref::NULL, w.env.static_field_id::<Ref>(w.g, name)?, array);
    Ok(())
}
fn get_static<T: Bits>(w: &World, name: &str) -> Result<i64, Thrown> {
    Ok(w.env.get(Ref::NULL, w.env.static_field_id::<T>(w.g, name)?).bits())
}
fn get_field<T: Bits>(w: &World, object: Ref, name: &str) -> Result<i64, Thrown> {
    Ok(w.env.field::<T>(object, name)?.bits())
}
fn read_array<T: Bits>(w: &World, array: Ref) -> Result<Vec<i64>, Thrown> {
    if array.is_null() {
        return Ok(vec![-1]);
    }
    Ok(w.env.read_array::<T>(array)?.into_iter().map(T::bits).collect())
}
fn invoke<T: Bits>(w: &World, method: usize, args: Arguments) -> Result<i64, Thrown> {
    let descriptor = format!("({}){}", PARAMS.concat(), returns(method));
    let m = w.env.method(w.methods, NAMES[method], &descriptor)?;
    Ok(w.env.invoke::<T>(m, Ref::NULL, args)?.bits())
}

type Arguments = (i32, i64, f32, f64, Ref, Ref);

impl World<'_> {
    fn object(&self, n: usize) -> Ref {
        self.env.elements::<Ref>(self.objects).map_or(Ref::NULL, |e| e.get(n))
    }

    /// Which of the objects a reference is.
    fn name(&self, r: Ref) -> String {
        if r.is_null() {
            return "null".into();
        }
        let known = (0..LENGTH).find(|n| self.object(*n) == r);
        known.map_or_else(|| self.env.class_of(r).name(), |n| format!("#{n}"))
    }

    /// Gives all fields and arrays the values that they have before each call.
    fn reset(&self) -> Result<(), Thrown> {
        let refs = |name: &str, r: Ref| {
            self.env.static_field_id::<Ref>(self.g, name).map(|id| self.env.set(Ref::NULL, id, r))
        };
        for (n, (name, ty)) in STATICS.iter().enumerate() {
            match *ty {
                "LG;" => refs(name, self.object(2))?,
                ty => typed!(ty, set_static(self, name, n as i64))?,
            }
        }
        for (n, (name, ty)) in ARRAYS.iter().enumerate() {
            match &ty[1..] {
                "LG;" => {
                    let array = self.env.new_object_array(self.g, LENGTH)?;
                    let all = self.env.elements::<Ref>(array)?;
                    (0..LENGTH / 2).for_each(|i| all.set(i, self.object(i)));
                    refs(name, array)?;
                }
                ty => typed!(ty, set_array(self, name, n as i64))?,
            }
        }
        for object in 0..LENGTH {
            for (n, (name, ty)) in FIELDS.iter().enumerate() {
                match *ty {
                    "LG;" => {
                        self.env.set_field(self.object(object), name, self.object((object + 1) % LENGTH))?
                    }
                    ty => typed!(ty, set_field(self, self.object(object), name, (n + object) as i64))?,
                }
            }
        }
        self.env.set(Ref::NULL, self.env.static_field_id::<i32>(self.g, FUEL.0)?, 200);
        Ok(())
    }

    fn state(&self) -> Result<String, Thrown> {
        let mut out = String::new();
        let one =
            |name: &str| self.env.static_field_id::<Ref>(self.g, name).map(|id| self.env.get(Ref::NULL, id));
        for (name, ty) in STATICS.iter().chain(&[FUEL]) {
            out += &match *ty {
                "LG;" => self.name(one(name)?),
                ty => format!("{:x}", typed!(ty, get_static(self, name))?),
            };
            out.push(' ');
        }
        for (name, ty) in ARRAYS {
            out += &match &ty[1..] {
                "LG;" => {
                    let all = self.env.elements::<Ref>(one(name)?)?;
                    format!("{:?}", all.iter().map(|r| self.name(r)).collect::<Vec<_>>())
                }
                ty => format!("{:x?}", typed!(ty, read_array(self, one(name)?))?),
            };
        }
        for object in 0..LENGTH {
            for (name, ty) in FIELDS {
                out += &match ty {
                    "LG;" => self.name(self.env.field(self.object(object), name)?),
                    ty => format!("{:x}", typed!(ty, get_field(self, self.object(object), name))?),
                };
                out.push(' ');
            }
        }
        Ok(out)
    }

    fn call(&self, method: usize, args: Arguments) -> Result<String, Thrown> {
        self.reset()?;
        let result = match typed!(returns(method), invoke(self, method, args)) {
            Ok(bits) => format!("{bits:x}"),
            Err(thrown) => {
                let e = self.env.catch(thrown);
                self.env.describe(e).lines().take(2).collect::<Vec<_>>().join(" ")
            }
        };
        let array = read_array::<i32>(self, args.4)?;
        Ok(format!("{result}, {array:x?}, {}", self.state()?))
    }

    /// Calls all methods with several arguments. The second round finds everything that the first one has looked up.
    fn run(&self) -> Result<Vec<String>, Thrown> {
        let mut out = Vec::new();
        for round in 0..2 {
            for (method, name) in NAMES.iter().enumerate() {
                let array = |n: i32| self.env.new_array_from(&[n, 1, -5, 1 << 20, i32::MIN, 6, n * n, 9]);
                let all: [Arguments; 5] = [
                    (0, 0, 0.0, 0.0, array(3)?, self.object(0)),
                    (7, -1, 1.5, f64::NAN, array(-1)?, self.object(5)),
                    (i32::MIN, i64::MAX, f32::INFINITY, -2.5, Ref::NULL, self.object(1)),
                    (-3, 1 << 40, -0.0, 1e19, array(1000)?, Ref::NULL),
                    (100_000, i64::MIN, 3e9, 0.1, array(0)?, self.object(6)),
                ];
                for (n, args) in all.into_iter().enumerate() {
                    out.push(format!("round {round} {name} {n}: {}", self.call(method, args)?));
                }
            }
        }
        Ok(out)
    }
}

fn outcomes(image: &Path, folder: &Path, file: &str, jit: Option<Jit>) -> Vec<String> {
    let os = common::session(image, folder, &common::Printed::default()).expect("a session");
    let env = Vm::start(Options::new(image, os), common::registry()).expect("a runtime");
    if let Some(jit) = jit {
        bareapk_jit::install(env.vm(), jit).expect("a compiler");
    }
    let work = || {
        let boot: Ref =
            env.call_static("java/lang/BootClassLoader", "getInstance", "()Ljava/lang/BootClassLoader;", ())?;
        let path = env.new_string(&format!("/data/app/test/{file}"))?;
        let init = "(Ljava/lang/String;Ljava/lang/ClassLoader;)V";
        let loader = env.new_object("dalvik/system/PathClassLoader", init, (path, boot))?;
        let [g, g2, methods] = ["G", "G2", "Gen"].map(|name| env.find_class_in(loader, name));
        let (g, g2) = (g?, g2?);
        let objects = env.new_object_array(g, LENGTH)?;
        for n in 0..LENGTH {
            // The later ones belong to the subclass.
            let object = env.alloc_object(if n < 4 { g } else { g2 })?;
            env.elements::<Ref>(objects)?.set(n, object);
        }
        World { env: &env, g, methods: methods?, objects }.run()
    };
    work().unwrap_or_else(|t: Thrown| panic!("{file}: {}", env.describe(env.catch(t))))
}

#[test]
fn machine_code_does_what_the_interpreter_does() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(std::path::PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let seeds = std::env::var("BAREAPK_SEEDS").unwrap_or("0,60".into());
    let (first, count) = seeds.split_once(',').expect("FIRST,COUNT");
    let (first, count): (u64, u64) = (first.parse().unwrap(), count.parse().unwrap());
    let folder = std::env::temp_dir().join(format!("bareapk-random-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (next, wrong) = (AtomicU64::new(first), Mutex::new(Vec::new()));
    let work = || {
        loop {
            let seed = next.fetch_add(1, Relaxed);
            if seed >= first + count {
                return;
            }
            let file = format!("{seed}.dex");
            std::fs::write(folder.join(&file), program::dex(seed)).unwrap();
            let want = outcomes(&image, &folder, &file, None);
            // Everything compiled at first use, half of it, and loops that are entered while they run.
            let late = Jit { threshold: 3, ..Jit::eager() };
            let modes = [("all", Jit::eager()), ("half", Jit::random(seed as u32)), ("late", late)];
            for (mode, jit) in modes {
                let got = outcomes(&image, &folder, &file, Some(jit));
                if let Some((a, b)) = want.iter().zip(&got).find(|(a, b)| a != b) {
                    wrong.lock().unwrap().push(format!("seed {seed}, {mode}\n  want {a}\n  got  {b}"));
                }
            }
        }
    };
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().div_ceil(2)).min(12);
    std::thread::scope(|s| {
        for _ in 0..threads {
            std::thread::Builder::new().stack_size(8 << 20).spawn_scoped(s, work).unwrap();
        }
    });
    std::fs::remove_dir_all(&folder).unwrap();
    let mut wrong = wrong.into_inner().unwrap();
    wrong.sort();
    for w in wrong.iter().take(12) {
        eprintln!("{w}");
    }
    assert!(wrong.is_empty(), "{} of {} runs differ", wrong.len(), count * 3);
}
