//! What differs between the processor types of guest programs: names, stubs, and the rules for calls.
//!
//! All types keep their registers in one [`Cpu`]. 32-bit Arm has `r0` to `r14` in `x[0]` to `x[14]`. x86-64 has its registers
//! there by their numbers in instructions, from `rax` as 0 to `r15`, and `xmm0` to `xmm15` in the vector registers. The stack
//! pointer of these two is one of the general registers.

use bareapk_os::Errno;

use crate::cpu::Cpu;
use crate::user;

/// A processor type of guest programs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Abi {
    #[default]
    Arm64,
    X86_64,
    Arm32,
}

/// On x86-64, the stub with this number has the address where the way out of guest code begins.
pub(crate) const LEAVE: u16 = 3;

/// Numbers of x86 registers.
pub mod x86 {
    pub const RAX: usize = 0;
    pub const RCX: usize = 1;
    pub const RDX: usize = 2;
    pub const RSP: usize = 4;
    pub const RBP: usize = 5;
    pub const RSI: usize = 6;
    pub const RDI: usize = 7;
    pub const R10: usize = 10;
}

/// Registers that have the first arguments of a function.
const ARM64: &[usize] = &[0, 1, 2, 3, 4, 5, 6, 7];
const X86_64: &[usize] = &[x86::RDI, x86::RSI, x86::RDX, x86::RCX, 8, 9];
const ARM32: &[usize] = &[0, 1, 2, 3];
/// As many arguments with floating point numbers are in vector registers, except on 32-bit Arm, where they are integers.
pub const VECTORS: usize = 8;

impl Abi {
    pub const ALL: [Abi; 3] = [Abi::Arm64, Abi::X86_64, Abi::Arm32];

    /// The name of the folder with libraries in an APK.
    pub fn name(self) -> &'static str {
        match self {
            Abi::Arm64 => "arm64-v8a",
            Abi::X86_64 => "x86_64",
            Abi::Arm32 => "armeabi-v7a",
        }
    }

    pub fn from_name(name: &str) -> Option<Abi> {
        match name {
            "armeabi" => Some(Abi::Arm32),
            _ => Abi::ALL.into_iter().find(|a| a.name() == name),
        }
    }

    /// True when addresses have 64 bits.
    pub fn is_wide(self) -> bool {
        self != Abi::Arm32
    }

    /// An address as guest code has it, from one of this program.
    pub fn address(self, at: u64) -> u64 {
        if self.is_wide() { at } else { at & 0xffff_ffff }
    }

    /// The bytes of a row of numbers that have the size of an address.
    pub fn words(self, all: &[u64]) -> Vec<u8> {
        all.iter().flat_map(|w| w.to_le_bytes().into_iter().take(self.word() as usize)).collect()
    }

    /// Bytes of an address.
    pub fn word(self) -> u64 {
        if self.is_wide() { 8 } else { 4 }
    }

    /// The number of the processor type in ELF files.
    pub fn machine(self) -> u16 {
        match self {
            Abi::Arm64 => crate::elf::EM_AARCH64,
            Abi::X86_64 => crate::elf::EM_X86_64,
            Abi::Arm32 => crate::elf::EM_ARM,
        }
    }

    /// The name that the kernel gives the processor.
    pub(crate) fn platform(self) -> &'static str {
        match self {
            Abi::Arm64 => "aarch64",
            Abi::X86_64 => "x86_64",
            Abi::Arm32 => "v7l",
        }
    }

    /// Folder of the libraries of the platform.
    pub(crate) fn library_folder(self) -> &'static str {
        if self.is_wide() { "/system/lib64" } else { "/system/lib" }
    }

    pub(crate) fn linker(self) -> &'static str {
        if self.is_wide() { "/system/bin/linker64" } else { "/system/bin/linker" }
    }

    pub(crate) fn program(self) -> &'static str {
        if self.is_wide() { "/system/bin/app_process64" } else { "/system/bin/app_process32" }
    }

    /// Bytes of the stub of a function of the host.
    pub(crate) fn stub_size(self) -> u64 {
        if self == Abi::X86_64 { 16 } else { 8 }
    }

    pub(crate) fn sp(self, cpu: &Cpu) -> u64 {
        match self {
            Abi::Arm64 => cpu.sp,
            Abi::X86_64 => cpu.x[x86::RSP],
            Abi::Arm32 => user::host(cpu.x[13]),
        }
    }

    pub(crate) fn set_sp(self, cpu: &mut Cpu, v: u64) {
        match self {
            Abi::Arm64 => cpu.sp = v,
            Abi::X86_64 => cpu.x[x86::RSP] = v,
            Abi::Arm32 => cpu.x[13] = v as u32 as u64,
        }
    }

    /// Registers with the first arguments of a function.
    pub(crate) fn arguments(self) -> &'static [usize] {
        match self {
            Abi::Arm64 => ARM64,
            Abi::X86_64 => X86_64,
            Abi::Arm32 => ARM32,
        }
    }

    /// Bytes below the stack pointer that a function may use without moving it.
    pub(crate) fn red_zone(self) -> u64 {
        if self.is_wide() { 128 } else { 0 }
    }

    /// The registers beside the stack pointer that [`start_call`](Self::start_call) changes and that belong to the caller.
    pub(crate) fn around_call(self) -> [usize; 2] {
        match self {
            Abi::Arm64 => [29, 30],
            Abi::X86_64 => [x86::RBP, x86::RBP],
            Abi::Arm32 => [14, 14],
        }
    }

    /// Sets the registers for a call of `function` that comes back to `back`. The arguments are in their places already.
    pub(crate) fn start_call(self, cpu: &mut Cpu, function: u64, back: u64) -> Result<(), Errno> {
        match self {
            Abi::Arm64 => (cpu.x[30], cpu.x[29]) = (back, 0),
            Abi::X86_64 => {
                cpu.x[x86::RSP] -= 8;
                user::write(cpu.x[x86::RSP], back)?;
                // A function with variable arguments finds here how many vector registers have some.
                cpu.x[x86::RAX] = VECTORS as u64;
                cpu.x[x86::RBP] = 0;
            }
            Abi::Arm32 => cpu.x[14] = back as u32 as u64,
        }
        cpu.pc = if self.is_wide() { function } else { function as u32 as u64 };
        Ok(())
    }

    /// Leaves a function of the host that guest code has called: the program goes on behind the call.
    #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
    pub(crate) fn return_from_host(self, cpu: &mut Cpu) {
        match self {
            Abi::Arm64 => cpu.pc = cpu.x[30],
            // An address that cannot be read is one where nothing runs either.
            Abi::X86_64 => {
                cpu.pc = user::read(cpu.x[x86::RSP]).unwrap_or(0);
                cpu.x[x86::RSP] += 8;
            }
            Abi::Arm32 => cpu.pc = cpu.x[14],
        }
    }

    /// The code that leads to function `n` of the host.
    pub(crate) fn stub(self, n: u16) -> Vec<u8> {
        match self {
            // `hlt #n; ret`.
            Abi::Arm64 => [0xd440_0000 | (n as u32) << 5, 0xd65f_03c0].map(u32::to_le_bytes).concat(),
            // `mov r11d, n; jmp [address]`. The address of the way out is in the place of a stub that nobody uses.
            Abi::X86_64 => {
                let distance = (LEAVE as i32 - n as i32) * 16 - 12;
                let mut code = vec![0x41, 0xbb];
                code.extend((n as u32).to_le_bytes());
                code.extend([0xff, 0x25]);
                code.extend(distance.to_le_bytes());
                code
            }
            // `udf #n`. Nothing runs it: the engine looks at the address before.
            Abi::Arm32 => (0xe7f0_00f0 | (n as u32 & 0xfff0) << 4 | n as u32 & 15).to_le_bytes().into(),
        }
    }
}

/// An argument for a guest function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Argument {
    /// An integer in the size of an address or less, or an address.
    Word(u64),
    /// An integer of 64 bits.
    Long(u64),
}

impl From<u64> for Argument {
    fn from(v: u64) -> Argument {
        Argument::Word(v)
    }
}

/// Puts arguments where a guest function looks for them.
pub struct Writer<'a> {
    abi: Abi,
    cpu: &'a mut Cpu,
    general: usize,
    vector: usize,
    /// Arguments for which no register is left, in words of the guest.
    stack: Vec<u64>,
}

impl<'a> Writer<'a> {
    pub fn new(abi: Abi, cpu: &'a mut Cpu) -> Writer<'a> {
        Writer { abi, cpu, general: 0, vector: 0, stack: vec![] }
    }

    pub fn put(&mut self, v: Argument) {
        match v {
            Argument::Word(v) => self.integer(v),
            Argument::Long(v) => self.long(v),
        }
    }

    /// An integer of up to 32 bits, or an address.
    pub fn integer(&mut self, v: u64) {
        match self.abi.arguments().get(self.general) {
            Some(r) => {
                self.cpu.x[*r] = if self.abi.is_wide() { v } else { v as u32 as u64 };
                self.general += 1;
            }
            None => self.stack.push(v),
        }
    }

    pub fn long(&mut self, v: u64) {
        if self.abi.is_wide() {
            return self.integer(v);
        }
        // Two words, the first one at an even place.
        self.general = self.general.next_multiple_of(2);
        if self.general >= self.abi.arguments().len() && self.stack.len() % 2 != 0 {
            self.stack.push(0);
        }
        self.integer(v & 0xffff_ffff);
        self.integer(v >> 32);
    }

    /// The bits of a `float`.
    pub fn float(&mut self, bits: u64) {
        if !self.abi.is_wide() {
            self.integer(bits);
        } else if self.vector < VECTORS {
            self.cpu.v[self.vector] = bits as u128;
            self.vector += 1;
        } else {
            self.stack.push(bits);
        }
    }

    pub fn double(&mut self, bits: u64) {
        if self.abi.is_wide() { self.float(bits) } else { self.long(bits) }
    }

    /// Puts the rest on the stack, below the stack pointer of now.
    pub fn finish(self) -> Result<(), Errno> {
        if self.stack.is_empty() {
            return Ok(());
        }
        let word = self.abi.word() as usize;
        let sp = (self.abi.sp(self.cpu) - (word * self.stack.len()) as u64) & !15;
        let bytes: Vec<u8> = self.stack.iter().flat_map(|w| w.to_le_bytes().into_iter().take(word)).collect();
        user::write_bytes(sp, &bytes)?;
        self.abi.set_sp(self.cpu, sp);
        Ok(())
    }
}

/// Reads arguments in their order, from registers and then from memory.
pub struct Reader {
    abi: Abi,
    general: [u64; 8],
    vector: [u64; VECTORS],
    next_general: usize,
    next_vector: usize,
    /// Number of general registers with arguments.
    count: usize,
    stack: u64,
}

impl Reader {
    /// The arguments of the function of the host that guest code has called, from number `first` on.
    pub fn direct(abi: Abi, cpu: &Cpu, first: usize) -> Reader {
        let registers = abi.arguments();
        let mut general = [0; 8];
        for (to, r) in general.iter_mut().zip(registers) {
            *to = cpu.x[*r];
        }
        let vector = std::array::from_fn(|i| cpu.v[i] as u64);
        let (count, stack) = (registers.len(), abi.sp(cpu));
        // Arguments before the first one that count as registers but lie on the stack.
        let over = first.saturating_sub(count) as u64;
        Reader {
            abi,
            general,
            vector,
            next_general: first.min(count),
            next_vector: 0,
            count,
            stack: stack + over * abi.word(),
        }
    }

    /// The arguments of a `va_list`.
    pub fn list(abi: Abi, at: u64) -> Result<Reader, Errno> {
        let mut r = Reader {
            abi,
            general: [0; 8],
            vector: [0; VECTORS],
            next_general: 0,
            next_vector: 0,
            count: abi.arguments().len(),
            stack: at,
        };
        match abi {
            // The list is an address: all arguments lie in memory.
            Abi::Arm32 => (r.next_general, r.next_vector) = (r.count, VECTORS),
            // The list has the stack, the ends of two areas with registers, and the distance of the next argument to each.
            Abi::Arm64 => {
                let w: [u64; 4] = user::read(at)?;
                let left = |distance: i32, size: u32| (distance.min(0).unsigned_abs() / size).min(8) as usize;
                let (n, m) = (left(w[3] as i32, 8), left((w[3] >> 32) as i32, 16));
                (r.next_general, r.next_vector, r.stack) = (8 - n, 8 - m, w[0]);
                for i in r.next_general..8 {
                    r.general[i] = user::read(w[1].wrapping_sub(8 * (8 - i) as u64))?;
                }
                for i in r.next_vector..8 {
                    r.vector[i] = user::read(w[2].wrapping_sub(16 * (8 - i) as u64))?;
                }
            }
            // Distances of the next arguments in the area with registers, the stack, that area.
            Abi::X86_64 => {
                let w: [u64; 3] = user::read(at)?;
                let (general, vector) = (w[0] as u32 as usize, (w[0] >> 32) as usize);
                (r.next_general, r.stack) = ((general / 8).min(6), w[1]);
                r.next_vector = (vector.saturating_sub(48) / 16).min(VECTORS);
                for i in r.next_general..6 {
                    r.general[i] = user::read(w[2] + 8 * i as u64)?;
                }
                for i in r.next_vector..VECTORS {
                    r.vector[i] = user::read(w[2] + 48 + 16 * i as u64)?;
                }
            }
        }
        Ok(r)
    }

    fn next_on_stack(&mut self) -> Result<u64, u64> {
        let at = self.stack;
        self.stack += self.abi.word();
        if self.abi.is_wide() {
            user::read(at).map_err(|_| at)
        } else {
            user::read::<u32>(at).map(u64::from).map_err(|_| at)
        }
    }

    /// An integer of up to 32 bits, or an address. The error is the address that cannot be read.
    pub fn integer(&mut self) -> Result<u64, u64> {
        if self.next_general < self.count {
            self.next_general += 1;
            return Ok(self.general[self.next_general - 1]);
        }
        self.next_on_stack()
    }

    pub fn long(&mut self) -> Result<u64, u64> {
        if self.abi.is_wide() {
            return self.integer();
        }
        self.next_general = self.next_general.next_multiple_of(2);
        if self.next_general >= self.count {
            self.stack = self.stack.next_multiple_of(8);
        }
        let low = self.integer()?;
        Ok(low | self.integer()? << 32)
    }

    /// The bits of a `float`.
    pub fn float(&mut self) -> Result<u64, u64> {
        if self.abi.is_wide() && self.next_vector < VECTORS {
            self.next_vector += 1;
            return Ok(self.vector[self.next_vector - 1]);
        }
        if self.abi.is_wide() { self.next_on_stack() } else { self.integer() }
    }

    pub fn double(&mut self) -> Result<u64, u64> {
        if self.abi.is_wide() { self.float() } else { self.long() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_go_to_registers_and_then_to_the_stack() {
        for abi in [Abi::Arm64, Abi::X86_64] {
            let mut stack = vec![0u64; 64];
            let top = stack.as_mut_ptr() as u64 + 512;
            let mut cpu = Cpu::default();
            abi.set_sp(&mut cpu, top & !15);
            let mut w = Writer::new(abi, &mut cpu);
            for i in 0..10 {
                w.integer(100 + i);
                w.double(200 + i);
            }
            w.finish().unwrap();
            let sp = abi.sp(&cpu);
            assert_eq!((cpu.x[abi.arguments()[5]], cpu.v[7], sp % 16), (105, 207, 0));
            let mut r = Reader::direct(abi, &cpu, 0);
            for i in 0..10 {
                assert_eq!((r.integer(), r.double()), (Ok(100 + i), Ok(200 + i)), "{abi:?}");
            }
        }
    }

    #[test]
    fn names_lead_to_types_and_back() {
        for abi in Abi::ALL {
            assert_eq!(Abi::from_name(abi.name()), Some(abi));
        }
        assert_eq!((Abi::from_name("armeabi"), Abi::from_name("mips")), (Some(Abi::Arm32), None));
    }

    #[test]
    fn a_list_of_x86_has_two_distances() {
        let mut area = [0u64; 22];
        (area[4], area[5], area[6 + 14]) = (11, 12, 1.5f64.to_bits());
        let stack = [13u64, 2.5f64.to_bits()];
        let list = [32 | (48 + 7 * 16) << 32, stack.as_ptr() as u64, area.as_ptr() as u64];
        let mut r = Reader::list(Abi::X86_64, list.as_ptr() as u64).unwrap();
        assert_eq!((r.integer(), r.integer(), r.double()), (Ok(11), Ok(12), Ok(1.5f64.to_bits())));
        assert_eq!((r.integer(), r.double()), (Ok(13), Ok(2.5f64.to_bits())));
    }
}
