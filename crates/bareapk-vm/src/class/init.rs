//! Static initializers: once for each class, and other threads wait.

use std::sync::atomic::Ordering::*;

use bareapk_dex::Value as DexValue;

use super::{Class, Implements, Status, flag};
use crate::image::make::Maker;
use crate::object::Ref;
use crate::{Env, Thrown};

impl Env {
    /// Runs the static initializer of a class if that has not happened yet.
    #[inline(always)]
    pub(crate) fn initialize(&self, class: &'static Class) -> Result<(), Thrown> {
        if class.is_initialized() { Ok(()) } else { self.initialize_slow(class) }
    }

    #[cold]
    #[inline(never)]
    fn initialize_slow(&self, class: &'static Class) -> Result<(), Thrown> {
        if let Some(maker) = &self.vm().maker {
            return self.initialize_ahead(maker, class);
        }
        self.initialize_now(class)
    }

    /// The same while a start image is made.
    fn initialize_ahead(&self, maker: &Maker, class: &'static Class) -> Result<(), Thrown> {
        if class.status() == Status::Initializing {
            return Ok(());
        }
        let is_aside = class.loader().is_boot() && self.vm().natives().is_aside(class.desc());
        maker.enter(class, is_aside).map_err(|why| self.throw("java/lang/InternalError", &why))?;
        let Err(thrown) = self.initialize_now(class) else {
            maker.leave(class, None);
            maker.end_aside(self.vm(), class);
            return Ok(());
        };
        let exception = self.catch(thrown);
        let text = self.describe(exception);
        // The last cause, and the place where it was thrown.
        let cause = text.rsplit("Caused by: ").next().unwrap_or(&text);
        let why = cause.lines().take(2).map(str::trim).collect::<Vec<_>>().join(" ");
        maker.leave(class, Some(why));
        maker.end_aside(self.vm(), class);
        Err(self.throw_object(exception))
    }

    fn initialize_now(&self, class: &'static Class) -> Result<(), Thrown> {
        let me = self.tid();
        let gate = &self.vm().init_gate;
        loop {
            let guard = gate.0.lock().unwrap_or_else(|e| e.into_inner());
            match class.status() {
                Status::Initialized => return Ok(()),
                Status::Failed => {
                    drop(guard);
                    let text = format!("Could not initialize class {}", class.name());
                    return Err(self.throw("java/lang/NoClassDefFoundError", &text));
                }
                Status::Initializing if class.init_thread.load(Relaxed) == me => return Ok(()),
                Status::Initializing => {
                    let before = *guard;
                    drop(guard);
                    // Outside of managed code nobody may look at the class, because the runtime can sleep.
                    self.blocking(|| {
                        let guard = gate.0.lock().unwrap_or_else(|e| e.into_inner());
                        drop(gate.1.wait_while(guard, |ends| *ends == before));
                    });
                }
                Status::Linked => {
                    class.init_thread.store(me, Relaxed);
                    class.status.store(Status::Initializing as u8, Release);
                    break;
                }
            }
        }
        let run = || self.run_initializer(class);
        // A class of the platform would stay without a start for all when the app of this thread ends now.
        let result = if class.loader().is_boot() { self.shielded(run) } else { run() };
        let status = if result.is_ok() { Status::Initialized } else { Status::Failed };
        if result.is_ok()
            && class.flags & (flag::FINALIZABLE | flag::STRING | flag::CLASS) == 0
            && !class.is_abstract()
        {
            class.quick_size.store(class.object_size, Release);
        }
        let mut ends = gate.0.lock().unwrap_or_else(|e| e.into_inner());
        class.status.store(status as u8, Release);
        *ends += 1;
        drop(ends);
        gate.1.notify_all();
        result
    }

    fn run_initializer(&self, class: &'static Class) -> Result<(), Thrown> {
        if !class.is_interface() {
            if let Some(s) = class.parent() {
                self.initialize(s)?;
            }
            // Interfaces are initialized only if they have code that a class can inherit.
            for i in class.rows().iter().map(Implements::interface) {
                let has_code = |c: &Class| c.virtual_methods().iter().any(|m| !m.is_abstract());
                if !i.is_initialized() && has_code(i) {
                    self.initialize(i)?;
                }
            }
        }
        self.set_first_values(class)?;
        let Some(m) = class.direct_methods().iter().find(|m| m.name_bytes() == b"<clinit>") else {
            return Ok(());
        };
        let Err(thrown) = self.invoke_raw(m, &[]) else { return Ok(()) };
        let e = self.catch(thrown);
        if self.class_of(e).is_subclass_of(self.vm().known().error) {
            return Err(self.throw_object(e));
        }
        let wrapped =
            self.new_object("java/lang/ExceptionInInitializerError", "(Ljava/lang/Throwable;)V", (e,))?;
        Err(self.throw_object(wrapped))
    }

    /// Static fields with a constant get it from the DEX file.
    fn set_first_values(&self, class: &'static Class) -> Result<(), Thrown> {
        let Some(file) = class.file() else { return Ok(()) };
        let bad = |e: bareapk_dex::Error| self.throw("java/lang/ClassFormatError", &e.to_string());
        let def = file.dex.class_def(class.def_index).map_err(bad)?;
        let values = file.dex.static_values(&def).map_err(bad)?;
        let object = class.object();
        for (field, value) in class.fields()[..class.static_count as usize].iter().zip(values.iter()) {
            let at = field.offset;
            let store = |v: i32| match field.letter() {
                b'Z' | b'B' => self.store_at(object, at, v as i8, Relaxed),
                b'C' | b'S' => self.store_at(object, at, v as i16, Relaxed),
                _ => self.store_at(object, at, v, Relaxed),
            };
            match value.map_err(bad)? {
                DexValue::Boolean(v) => store(v.into()),
                DexValue::Byte(v) => store(v.into()),
                DexValue::Short(v) => store(v.into()),
                DexValue::Char(v) => store(v.into()),
                DexValue::Int(v) => store(v),
                DexValue::Float(v) => self.store_at(object, at, v, Relaxed),
                DexValue::Long(v) => self.store_at(object, at, v, Relaxed),
                DexValue::Double(v) => self.store_at(object, at, v, Relaxed),
                DexValue::String(i) => {
                    let s = self.resolve_string(file, i)?;
                    self.store_at(object, at, s, Relaxed);
                }
                DexValue::Type(i) => {
                    let c = self.resolve_type(class, i)?;
                    self.store_at(object, at, c.object(), Relaxed);
                }
                DexValue::Null => self.store_at(object, at, Ref::NULL, Relaxed),
                other => {
                    let text = format!("static field {field:?} has a first value of a wrong kind: {other:?}");
                    return Err(self.throw("java/lang/ClassFormatError", &text));
                }
            }
        }
        Ok(())
    }
}
