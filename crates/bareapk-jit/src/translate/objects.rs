//! Objects that need no memory: their fields are variables.

use bareapk_dex::Insn;
use cranelift_codegen::ir::{InstBuilder, Value, types::*};
use cranelift_frontend::Variable;

use super::{Translator, bank_type};
use crate::Refused;
use crate::objects::Use;
use crate::operands::Bank;

/// What the register of such an object has. It is not null, and nothing else about it matters.
const SOME_OBJECT: u32 = 8;

impl Translator<'_> {
    /// Does the work of an instruction if everything is known about its object. False if it needs the normal way.
    pub(super) fn known_object(&mut self, n: usize, i: &Insn) -> Result<bool, Refused> {
        let site = match self.scope.body.known.get(&n) {
            Some(Use::Site(s)) if !self.sites[*s].escapes => *s,
            Some(Use::Is(answer)) => {
                // A cast that fits does nothing, and a test has a result.
                if i.code == 0x20 {
                    let v = self.int(u32::from(*answer));
                    self.set(n, Bank::Int, v);
                }
                return Ok(true);
            }
            _ => return Ok(false),
        };
        match i.code {
            0x22 => {
                let fields: Vec<(u32, u8)> = self.sites[site].fields.iter().map(|(o, l)| (*o, *l)).collect();
                for (offset, letter) in fields {
                    let zero = self.zero(Bank::of(letter));
                    let field = self.field(site, offset, letter);
                    self.b.def_var(field, zero);
                }
                let object = self.int(SOME_OBJECT);
                self.set(n, Bank::Int, object);
            }
            0x52..=0x5f => {
                let write = i.code >= 0x59;
                let Some(place) = self.names.field(&self.scope.body.source, i.index, false, write) else {
                    return Err(Refused::Damaged);
                };
                let field = self.field(site, place.offset, place.letter);
                let bank = Bank::of(place.letter);
                if write {
                    let value = self.get(i.a, bank);
                    let value = self.narrow(place.letter, value);
                    self.b.def_var(field, value);
                } else {
                    let value = self.b.use_var(field);
                    self.set(n, bank, value);
                }
            }
            // No other thread can have the lock.
            _ => {}
        }
        Ok(true)
    }

    fn field(&mut self, site: usize, offset: u32, letter: u8) -> Variable {
        let b = &mut self.b;
        *self.fields.entry((site, offset)).or_insert_with(|| b.declare_var(bank_type(Bank::of(letter))))
    }

    /// What a load gives after the store of a value to a field of a small type.
    fn narrow(&mut self, letter: u8, value: Value) -> Value {
        let (small, has_sign) = match letter {
            b'Z' | b'B' => (I8, true),
            b'S' => (I16, true),
            b'C' => (I16, false),
            _ => return value,
        };
        let value = self.b.ins().ireduce(small, value);
        if has_sign { self.b.ins().sextend(I32, value) } else { self.b.ins().uextend(I32, value) }
    }
}
