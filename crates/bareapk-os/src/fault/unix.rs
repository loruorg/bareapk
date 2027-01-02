//! Signals of the host.

use std::cell::Cell;
use std::sync::OnceLock;

use super::{Fault, Kind};

/// The registers of a thread at a fault. They can be changed.
pub struct Context<'a> {
    raw: &'a mut libc::ucontext_t,
}

#[cfg(all(target_arch = "aarch64", any(target_os = "linux", target_os = "android")))]
impl Context<'_> {
    pub fn pc(&self) -> u64 {
        self.raw.uc_mcontext.pc
    }

    pub fn set_pc(&mut self, v: u64) {
        self.raw.uc_mcontext.pc = v;
    }

    /// `x0` to `x30`, and the stack pointer as 31.
    pub fn register(&self, i: usize) -> u64 {
        if i == 31 { self.raw.uc_mcontext.sp } else { self.raw.uc_mcontext.regs[i] }
    }

    pub fn set_register(&mut self, i: usize, v: u64) {
        if i == 31 { self.raw.uc_mcontext.sp = v } else { self.raw.uc_mcontext.regs[i] = v }
    }

    /// Condition flags in bits 28 to 31.
    pub fn flags(&self) -> u64 {
        self.raw.uc_mcontext.pstate
    }

    /// The start of the vector registers, or null.
    pub fn vectors(&self) -> *const u128 {
        // The records behind the registers begin with a number and a size. The vectors have this number.
        const FPSIMD: u32 = 0x4650_8001;
        let base = (&raw const self.raw.uc_mcontext).cast::<u8>();
        let start = size_of_val(&self.raw.uc_mcontext) - 4096;
        // SAFETY: the kernel writes a list of records into the last 4096 bytes and ends it with a zero.
        unsafe {
            let mut at = base.add(start);
            loop {
                let (magic, size) = (at.cast::<u32>().read(), at.cast::<u32>().add(1).read());
                if magic == FPSIMD {
                    return at.add(16).cast();
                }
                if magic == 0 || size == 0 {
                    return std::ptr::null();
                }
                at = at.add(size as usize);
            }
        }
    }

    /// The status word of the vector unit.
    pub fn vector_status(&self) -> u32 {
        let v = self.vectors();
        // SAFETY: the record has the status and the control word in the 8 bytes before the registers.
        if v.is_null() { 0 } else { unsafe { v.cast::<u32>().sub(2).read() } }
    }

    pub fn set_argument(&mut self, v: u64) {
        self.set_register(0, v);
    }
}

#[cfg(all(target_arch = "aarch64", target_vendor = "apple"))]
impl Context<'_> {
    fn state(&self) -> &libc::__darwin_arm_thread_state64 {
        // SAFETY: the system passes a pointer to the registers with every signal.
        unsafe { &(*self.raw.uc_mcontext).__ss }
    }

    fn state_mut(&mut self) -> &mut libc::__darwin_arm_thread_state64 {
        // SAFETY: as in `state`.
        unsafe { &mut (*self.raw.uc_mcontext).__ss }
    }

    pub fn pc(&self) -> u64 {
        self.state().__pc
    }

    pub fn set_pc(&mut self, v: u64) {
        self.state_mut().__pc = v;
    }

    /// `x0` to `x30`, and the stack pointer as 31.
    pub fn register(&self, i: usize) -> u64 {
        let s = self.state();
        match i {
            29 => s.__fp,
            30 => s.__lr,
            31 => s.__sp,
            _ => s.__x[i],
        }
    }

    pub fn set_register(&mut self, i: usize, v: u64) {
        let s = self.state_mut();
        match i {
            29 => s.__fp = v,
            30 => s.__lr = v,
            31 => s.__sp = v,
            _ => s.__x[i] = v,
        }
    }

    /// Condition flags in bits 28 to 31.
    pub fn flags(&self) -> u64 {
        self.state().__cpsr as u64
    }

    /// The start of the vector registers, or null.
    pub fn vectors(&self) -> *const u128 {
        // SAFETY: as in `state`.
        unsafe { (&raw const (*self.raw.uc_mcontext).__ns.__v).cast() }
    }

    /// The status word of the vector unit.
    pub fn vector_status(&self) -> u32 {
        // SAFETY: as in `state`.
        unsafe { (*self.raw.uc_mcontext).__ns.__fpsr }
    }

    /// Whether the address does not fit the size of the access. The signal alone does not tell this from a closed page here.
    pub(super) fn is_misaligned(&self) -> bool {
        // The lowest bits of the syndrome say what was wrong, and this is the number of the architecture for it.
        const STATUS: u32 = 0x3f;
        const ALIGNMENT: u32 = 0x21;
        // SAFETY: as in `state`.
        unsafe { (*self.raw.uc_mcontext).__es.__esr & STATUS == ALIGNMENT }
    }

    pub fn set_argument(&mut self, v: u64) {
        self.set_register(0, v);
    }
}

/// Numbers of the x86 registers as instructions have them: rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi, r8 to r15.
#[cfg(all(target_arch = "x86_64", any(target_os = "linux", target_os = "android")))]
const ORDER: [i32; 16] = [
    libc::REG_RAX,
    libc::REG_RCX,
    libc::REG_RDX,
    libc::REG_RBX,
    libc::REG_RSP,
    libc::REG_RBP,
    libc::REG_RSI,
    libc::REG_RDI,
    libc::REG_R8,
    libc::REG_R9,
    libc::REG_R10,
    libc::REG_R11,
    libc::REG_R12,
    libc::REG_R13,
    libc::REG_R14,
    libc::REG_R15,
];

#[cfg(all(target_arch = "x86_64", any(target_os = "linux", target_os = "android")))]
impl Context<'_> {
    pub fn pc(&self) -> u64 {
        self.raw.uc_mcontext.gregs[libc::REG_RIP as usize] as u64
    }

    pub fn set_pc(&mut self, v: u64) {
        self.raw.uc_mcontext.gregs[libc::REG_RIP as usize] = v as i64;
    }

    /// Registers in the order of their numbers in instructions.
    pub fn register(&self, i: usize) -> u64 {
        self.raw.uc_mcontext.gregs[ORDER[i] as usize] as u64
    }

    pub fn set_register(&mut self, i: usize, v: u64) {
        self.raw.uc_mcontext.gregs[ORDER[i] as usize] = v as i64;
    }

    pub fn flags(&self) -> u64 {
        self.raw.uc_mcontext.gregs[libc::REG_EFL as usize] as u64
    }

    /// The state of the floating point and vector units, or null.
    fn state(&self) -> *const u8 {
        // SAFETY: the kernel puts a pointer to it behind the 23 general registers. C libraries have different names for it.
        unsafe { (&raw const self.raw.uc_mcontext).cast::<*const u8>().add(23).read() }
    }

    /// The start of the XMM registers, or null.
    pub fn vectors(&self) -> *const u128 {
        let state = self.state();
        // SAFETY: the kernel stores at least 512 bytes behind this pointer.
        if state.is_null() { std::ptr::null() } else { unsafe { state.add(160).cast() } }
    }

    pub fn set_flags(&mut self, v: u64) {
        self.raw.uc_mcontext.gregs[libc::REG_EFL as usize] = v as i64;
    }

    /// The state of the floating point and vector units as `XSAVE` stores it. `None` when the kernel gives only the old part.
    pub fn extended(&self) -> Option<&[u8]> {
        // Words that the kernel puts into a free part of the old state.
        const PLACE: usize = 464;
        const MAGIC: u32 = 0x4650_5853;
        let state = self.state();
        if state.is_null() {
            return None;
        }
        // SAFETY: the kernel stores at least the 512 bytes of the old state, and with this number as many as it says.
        unsafe {
            let word = |at: usize| state.add(PLACE + at).cast::<u32>().read_unaligned();
            (word(0) == MAGIC).then(|| std::slice::from_raw_parts(state, word(16) as usize))
        }
    }

    /// The control and status word of the vector unit.
    pub fn vector_control(&self) -> u32 {
        let state = self.state();
        // SAFETY: as in `vectors`.
        if state.is_null() { 0 } else { unsafe { state.add(24).cast::<u32>().read_unaligned() } }
    }

    pub fn set_argument(&mut self, v: u64) {
        self.set_register(7, v);
    }
}

#[cfg(all(target_arch = "x86_64", target_vendor = "apple"))]
impl Context<'_> {
    fn slot(&self, i: usize) -> *mut u64 {
        // SAFETY: the system passes a pointer to the registers with every signal.
        let s = unsafe { &mut (*self.raw.uc_mcontext).__ss };
        match i {
            0 => &mut s.__rax,
            1 => &mut s.__rcx,
            2 => &mut s.__rdx,
            3 => &mut s.__rbx,
            4 => &mut s.__rsp,
            5 => &mut s.__rbp,
            6 => &mut s.__rsi,
            7 => &mut s.__rdi,
            8 => &mut s.__r8,
            9 => &mut s.__r9,
            10 => &mut s.__r10,
            11 => &mut s.__r11,
            12 => &mut s.__r12,
            13 => &mut s.__r13,
            14 => &mut s.__r14,
            15 => &mut s.__r15,
            16 => &mut s.__rip,
            _ => &mut s.__rflags,
        }
    }

    pub fn pc(&self) -> u64 {
        self.register(16)
    }

    pub fn set_pc(&mut self, v: u64) {
        self.set_register(16, v);
    }

    /// Registers in the order of their numbers in instructions.
    pub fn register(&self, i: usize) -> u64 {
        // SAFETY: `slot` gives a place in the state of this signal.
        unsafe { *self.slot(i) }
    }

    pub fn set_register(&mut self, i: usize, v: u64) {
        // SAFETY: as in `register`.
        unsafe { *self.slot(i) = v }
    }

    pub fn flags(&self) -> u64 {
        self.register(17)
    }

    /// The start of the XMM registers, or null.
    pub fn vectors(&self) -> *const u128 {
        // SAFETY: as in `slot`.
        unsafe { (&raw const (*self.raw.uc_mcontext).__fs.__fpu_xmm0).cast() }
    }

    /// The control and status word of the vector unit.
    pub fn vector_control(&self) -> u32 {
        // SAFETY: as in `slot`.
        unsafe { (*self.raw.uc_mcontext).__fs.__fpu_mxcsr }
    }

    pub fn set_argument(&mut self, v: u64) {
        self.set_register(7, v);
    }
}

/// The registers have their numbers from instructions, and the place of the zero register has the program counter.
#[cfg(all(target_arch = "riscv64", target_os = "linux"))]
impl Context<'_> {
    pub fn pc(&self) -> u64 {
        self.raw.uc_mcontext.__gregs[0]
    }

    pub fn set_pc(&mut self, v: u64) {
        self.raw.uc_mcontext.__gregs[0] = v;
    }

    pub fn set_argument(&mut self, v: u64) {
        self.raw.uc_mcontext.__gregs[10] = v;
    }
}

#[cfg(all(target_arch = "loongarch64", target_os = "linux"))]
impl Context<'_> {
    pub fn pc(&self) -> u64 {
        self.raw.uc_mcontext.__pc
    }

    pub fn set_pc(&mut self, v: u64) {
        self.raw.uc_mcontext.__pc = v;
    }

    pub fn set_argument(&mut self, v: u64) {
        self.raw.uc_mcontext.__gregs[4] = v;
    }
}

#[cfg(not(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_arch = "riscv64",
    target_arch = "loongarch64"
)))]
impl Context<'_> {
    pub fn pc(&self) -> u64 {
        // Nothing on such a host reads the registers.
        let _ = &self.raw;
        0
    }
}

#[cfg(not(all(target_arch = "x86_64", target_os = "linux")))]
const SIGNALS: [i32; 5] = [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE, libc::SIGTRAP];
/// The last two are for guests that run directly: a call of the kernel, and the wish of another thread. Programs that do not
/// know the second one lose nothing, because the system ignores it.
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
const SIGNALS: [i32; 7] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGILL,
    libc::SIGFPE,
    libc::SIGTRAP,
    libc::SIGSYS,
    super::redirect::INTERRUPT,
];
static BEFORE: OnceLock<[libc::sigaction; SIGNALS.len()]> = OnceLock::new();

pub(super) extern "C" fn handle(signal: i32, info: *mut libc::siginfo_t, context: *mut std::ffi::c_void) {
    // SAFETY: the system passes valid pointers. The error number of the interrupted code is kept.
    unsafe {
        let saved = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        let mut c = Context { raw: &mut *context.cast() };
        let code = (*info).si_code;
        let kind = match signal {
            // macOS keeps the first 4 GB closed instead of empty.
            libc::SIGSEGV | libc::SIGBUS
                if cfg!(target_vendor = "apple") && ((*info).si_addr() as usize) < 1 << 32 =>
            {
                Kind::Unmapped
            }
            libc::SIGSEGV if code == 2 => Kind::Denied,
            libc::SIGSEGV => Kind::Unmapped,
            // macOS reports a page without permission this way.
            libc::SIGBUS if cfg!(target_vendor = "apple") && code == 2 => Kind::Denied,
            libc::SIGBUS => Kind::Bus,
            libc::SIGILL => Kind::Illegal,
            libc::SIGFPE => Kind::Arithmetic,
            #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
            libc::SIGSYS => Kind::SystemCall,
            #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
            super::redirect::INTERRUPT => Kind::Interrupt,
            _ => Kind::Trap,
        };
        let fault = Fault { address: (*info).si_addr() as usize, pc: c.pc() as usize, kind };
        let known = super::dispatch(&mut c, &fault);
        set_errno(saved);
        if known || kind == Kind::Interrupt {
            return;
        }
        // Somebody else's fault. The old handler gets it when the instruction runs again.
        let index = SIGNALS.iter().position(|&s| s == signal).unwrap_or(0);
        match BEFORE.get() {
            Some(old) => libc::sigaction(signal, &old[index], std::ptr::null_mut()),
            None => libc::signal(signal, libc::SIG_DFL) as i32,
        };
    }
}

unsafe fn set_errno(value: i32) {
    // SAFETY: each system gives the address of the thread's own error number.
    unsafe {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            *libc::__errno_location() = value;
        }
        #[cfg(target_vendor = "apple")]
        {
            *libc::__error() = value;
        }
        #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
        let _ = value;
    }
}

pub fn install() {
    // SAFETY: the structures are plain data, and the handler has the signature that `SA_SIGINFO` asks for.
    unsafe {
        let mut old: [libc::sigaction; SIGNALS.len()] = std::mem::zeroed();
        let mut new: libc::sigaction = std::mem::zeroed();
        new.sa_sigaction = handle as *const () as usize;
        #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
        if super::redirect::is_able() {
            new.sa_sigaction = super::redirect::entry as *const () as usize;
        }
        // Without `SA_NODEFER` a second fault after a jump out of the handler would end the process.
        new.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK | libc::SA_NODEFER | libc::SA_RESTART;
        libc::sigemptyset(&mut new.sa_mask);
        // In the middle of a handler, the registers of the thread are not those of the guest.
        #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
        libc::sigaddset(&mut new.sa_mask, super::redirect::INTERRUPT);
        for (signal, old) in SIGNALS.iter().zip(&mut old) {
            libc::sigaction(*signal, std::ptr::null(), old);
        }
        let _ = BEFORE.set(old);
        for signal in SIGNALS {
            libc::sigaction(signal, &new, std::ptr::null_mut());
        }
    }
}

const STACK: usize = 128 * 1024;

/// The stack for signals of a thread that had none, or a small one.
struct SignalStack(*mut std::ffi::c_void);

impl Drop for SignalStack {
    fn drop(&mut self) {
        // SAFETY: the memory was mapped in `prepare_thread`, and the system no longer uses it after the first call.
        unsafe {
            let mut off: libc::stack_t = std::mem::zeroed();
            off.ss_flags = libc::SS_DISABLE;
            off.ss_size = STACK;
            libc::sigaltstack(&off, std::ptr::null_mut());
            libc::munmap(self.0, STACK);
        }
    }
}

thread_local! {
    static READY: Cell<bool> = const { Cell::new(false) };
    static OWN: std::cell::OnceCell<SignalStack> = const { std::cell::OnceCell::new() };
}

/// Gives the thread a stack for signals, because the guest may fault with its own one used up.
pub fn prepare_thread() {
    if READY.replace(true) {
        return;
    }
    // SAFETY: plain calls with structures on this stack. The mapping stays until the thread ends.
    unsafe {
        let mut now: libc::stack_t = std::mem::zeroed();
        libc::sigaltstack(std::ptr::null(), &mut now);
        if now.ss_flags & libc::SS_DISABLE == 0 && now.ss_size >= STACK {
            return;
        }
        let p = libc::mmap(
            std::ptr::null_mut(),
            STACK,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        );
        if p == libc::MAP_FAILED {
            return;
        }
        let new = libc::stack_t { ss_sp: p, ss_flags: 0, ss_size: STACK };
        if libc::sigaltstack(&new, std::ptr::null_mut()) == 0 {
            OWN.with(|own| {
                let _ = own.set(SignalStack(p));
            });
        } else {
            libc::munmap(p, STACK);
        }
    }
}
