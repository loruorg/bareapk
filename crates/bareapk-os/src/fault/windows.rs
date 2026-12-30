//! Exceptions of Windows.

use windows_sys::Win32::Foundation::{
    EXCEPTION_ACCESS_VIOLATION, EXCEPTION_BREAKPOINT, EXCEPTION_DATATYPE_MISALIGNMENT,
    EXCEPTION_FLT_DENORMAL_OPERAND, EXCEPTION_FLT_DIVIDE_BY_ZERO, EXCEPTION_FLT_INEXACT_RESULT,
    EXCEPTION_FLT_INVALID_OPERATION, EXCEPTION_FLT_OVERFLOW, EXCEPTION_FLT_UNDERFLOW,
    EXCEPTION_ILLEGAL_INSTRUCTION, EXCEPTION_IN_PAGE_ERROR, EXCEPTION_INT_DIVIDE_BY_ZERO,
    EXCEPTION_INT_OVERFLOW, EXCEPTION_SINGLE_STEP, STATUS_FLOAT_MULTIPLE_FAULTS, STATUS_FLOAT_MULTIPLE_TRAPS,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, CONTEXT, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH,
    EXCEPTION_POINTERS,
};
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, VirtualQuery};

use super::{Fault, Kind};

/// The registers of a thread at a fault. They can be changed.
pub struct Context<'a> {
    raw: &'a mut CONTEXT,
}

#[cfg(target_arch = "x86_64")]
impl Context<'_> {
    pub fn pc(&self) -> u64 {
        self.raw.Rip
    }

    pub fn set_pc(&mut self, v: u64) {
        self.raw.Rip = v;
    }

    fn slot(&mut self, i: usize) -> &mut u64 {
        let c = &mut *self.raw;
        match i {
            0 => &mut c.Rax,
            1 => &mut c.Rcx,
            2 => &mut c.Rdx,
            3 => &mut c.Rbx,
            4 => &mut c.Rsp,
            5 => &mut c.Rbp,
            6 => &mut c.Rsi,
            7 => &mut c.Rdi,
            8 => &mut c.R8,
            9 => &mut c.R9,
            10 => &mut c.R10,
            11 => &mut c.R11,
            12 => &mut c.R12,
            13 => &mut c.R13,
            14 => &mut c.R14,
            _ => &mut c.R15,
        }
    }

    /// Registers in the order of their numbers in instructions.
    pub fn register(&self, i: usize) -> u64 {
        // The eight-byte fields from Rax on have the order of the numbers.
        // SAFETY: `i` is below 16, and the structure has 16 such fields in a row.
        unsafe { *(&raw const self.raw.Rax).add(i) }
    }

    pub fn set_register(&mut self, i: usize, v: u64) {
        *self.slot(i) = v;
    }

    pub fn flags(&self) -> u64 {
        self.raw.EFlags as u64
    }

    /// The start of the XMM registers.
    pub fn vectors(&self) -> *const u128 {
        // SAFETY: both views of the union are plain data.
        unsafe { (&raw const self.raw.Anonymous.FltSave.XmmRegisters).cast() }
    }

    /// The control and status word of the vector unit.
    pub fn vector_control(&self) -> u32 {
        self.raw.MxCsr
    }

    pub fn set_argument(&mut self, v: u64) {
        self.set_register(1, v);
    }
}

#[cfg(target_arch = "aarch64")]
impl Context<'_> {
    pub fn pc(&self) -> u64 {
        self.raw.Pc
    }

    pub fn set_pc(&mut self, v: u64) {
        self.raw.Pc = v;
    }

    /// `x0` to `x30`, and the stack pointer as 31.
    pub fn register(&self, i: usize) -> u64 {
        // SAFETY: both views of the union are plain data, and it has 31 registers.
        if i == 31 { self.raw.Sp } else { unsafe { self.raw.Anonymous.X[i] } }
    }

    pub fn set_register(&mut self, i: usize, v: u64) {
        if i == 31 {
            self.raw.Sp = v;
        } else {
            // SAFETY: as in `register`.
            unsafe { self.raw.Anonymous.X[i] = v }
        }
    }

    /// Condition flags in bits 28 to 31.
    pub fn flags(&self) -> u64 {
        self.raw.Cpsr as u64
    }

    /// The start of the vector registers.
    pub fn vectors(&self) -> *const u128 {
        (&raw const self.raw.V).cast()
    }

    /// The status word of the vector unit.
    pub fn vector_status(&self) -> u32 {
        self.raw.Fpsr
    }

    pub fn set_argument(&mut self, v: u64) {
        self.set_register(0, v);
    }
}

unsafe extern "system" fn handle(pointers: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system passes valid pointers.
    unsafe {
        let record = &*(*pointers).ExceptionRecord;
        let mut address = record.ExceptionInformation[1];
        let kind = match record.ExceptionCode {
            EXCEPTION_ACCESS_VIOLATION => {
                let mut i: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
                let known = VirtualQuery(address as *const _, &mut i, size_of::<MEMORY_BASIC_INFORMATION>());
                if known != 0 && i.State == MEM_COMMIT { Kind::Denied } else { Kind::Unmapped }
            }
            EXCEPTION_IN_PAGE_ERROR | EXCEPTION_DATATYPE_MISALIGNMENT => Kind::Bus,
            EXCEPTION_ILLEGAL_INSTRUCTION => Kind::Illegal,
            EXCEPTION_INT_DIVIDE_BY_ZERO
            | EXCEPTION_INT_OVERFLOW
            | EXCEPTION_FLT_DENORMAL_OPERAND
            | EXCEPTION_FLT_DIVIDE_BY_ZERO
            | EXCEPTION_FLT_INEXACT_RESULT
            | EXCEPTION_FLT_INVALID_OPERATION
            | EXCEPTION_FLT_OVERFLOW
            | EXCEPTION_FLT_UNDERFLOW
            | STATUS_FLOAT_MULTIPLE_FAULTS
            | STATUS_FLOAT_MULTIPLE_TRAPS => Kind::Arithmetic,
            EXCEPTION_BREAKPOINT | EXCEPTION_SINGLE_STEP => Kind::Trap,
            // Panics of Rust and C++ exceptions of the host come through here too.
            _ => return EXCEPTION_CONTINUE_SEARCH,
        };
        let mut c = Context { raw: &mut *(*pointers).ContextRecord };
        if !matches!(kind, Kind::Unmapped | Kind::Denied | Kind::Bus) {
            address = c.pc() as usize;
        }
        let fault = Fault { address, pc: c.pc() as usize, kind };
        if super::dispatch(&mut c, &fault) { EXCEPTION_CONTINUE_EXECUTION } else { EXCEPTION_CONTINUE_SEARCH }
    }
}

pub fn install() {
    // SAFETY: the handler has the right signature and lives for ever.
    unsafe { AddVectoredExceptionHandler(1, Some(handle)) };
}

/// Windows runs handlers on the stack of the thread.
pub fn prepare_thread() {}
