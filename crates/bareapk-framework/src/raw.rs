//! Raw arguments of native methods that have more of them than a Rust function can bind.

use bareapk_vm::{Env, NativeCode, Peer, Ref, Registry, Thrown};

/// Reads arguments in their order. One word is 32 bits; `long` and `double` take two.
pub(crate) struct Words<'a>(&'a [u32]);

impl<'a> Words<'a> {
    pub fn new(words: &'a [u32]) -> Self {
        Self(words)
    }

    fn word(&mut self) -> u32 {
        let (first, rest) = self.0.split_first().map_or((0, self.0), |(f, r)| (*f, r));
        self.0 = rest;
        first
    }

    pub fn int(&mut self) -> i32 {
        self.word() as i32
    }

    pub fn float(&mut self) -> f32 {
        f32::from_bits(self.word())
    }

    pub fn long(&mut self) -> i64 {
        let low = u64::from(self.word());
        (low | u64::from(self.word()) << 32) as i64
    }

    pub fn object(&mut self) -> Ref {
        Ref::from_offset(self.word())
    }

    #[allow(dead_code)] // The natives of the canvas call it.
    pub fn peer<T: Send + Sync + 'static>(&mut self, env: &Env) -> Result<Peer<T>, Thrown> {
        let raw = self.long();
        Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("a native object was freed"))
    }
}

/// Methods that do nothing here, because the thing that they change does not exist on this device. They give zero.
pub(crate) fn nothing(reg: &mut Registry, class: &str, methods: &[(&'static str, &'static str)]) {
    for (name, descriptor) in methods {
        reg.class(class).raw(name, descriptor, NativeCode::raw(|_, _, _| Ok(0)));
    }
}
