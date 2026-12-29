//! Method handles, variable handles and call sites that are linked at run time.

use crate::class::Class;
use crate::object::Ref;
use crate::{Env, Thrown};

impl Env {
    fn not_written(&self, what: &str) -> Thrown {
        self.vm().note_missing(what);
        self.throw("java/lang/UnsupportedOperationException", what)
    }

    pub(super) fn invoke_polymorphic(
        &self,
        _from: &'static Class,
        _method: u32,
        _proto: u32,
        _args: &[u32],
    ) -> Result<u64, Thrown> {
        Err(self.not_written("invoke-polymorphic"))
    }

    pub(super) fn invoke_custom(
        &self,
        _from: &'static Class,
        _site: u32,
        _args: &[u32],
    ) -> Result<u64, Thrown> {
        Err(self.not_written("invoke-custom"))
    }

    pub(super) fn resolve_method_handle(&self, _from: &'static Class, _index: u32) -> Result<Ref, Thrown> {
        Err(self.not_written("const-method-handle"))
    }

    pub(super) fn resolve_method_type(&self, _from: &'static Class, _index: u32) -> Result<Ref, Thrown> {
        Err(self.not_written("const-method-type"))
    }
}
