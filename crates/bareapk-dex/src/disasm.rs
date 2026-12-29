use std::fmt::Write;

use crate::code::Code;
use crate::error::Result;
use crate::file::Dex;
use crate::insn::{Insn, Payload};
use crate::opcode::{Format, IndexKind};

/// The code of a method as text, one instruction on each line. Damaged parts are named in the text.
pub fn disassemble(dex: &Dex<'_>, code: &Code<'_>) -> String {
    let mut out = format!(".registers {} .ins {} .outs {}\n", code.registers, code.ins, code.outs);
    let lines = dex.debug_info(code.debug_info_off).ok().flatten().and_then(|d| d.positions().ok());
    let mut lines = lines.unwrap_or_default().into_iter().peekable();
    let mut pc = 0;
    while pc < code.insns.len() {
        while let Some(p) = lines.next_if(|p| p.address as usize <= pc) {
            let _ = writeln!(out, "  .line {}", p.line);
        }
        let head = code.insns[pc];
        if matches!(head, 0x0100 | 0x0200 | 0x0300) {
            match Payload::decode(code.insns, pc) {
                Ok(p) => {
                    let _ = writeln!(out, "  {pc:04x}: {}", payload(&p));
                    pc += p.units();
                    continue;
                }
                Err(e) => {
                    let _ = writeln!(out, "  {pc:04x}: ? {e}");
                    return out;
                }
            }
        }
        match Insn::decode(code.insns, pc) {
            Ok(i) => {
                let _ = writeln!(out, "  {pc:04x}: {}", instruction(dex, &i, pc));
                pc += i.units();
            }
            Err(e) => {
                let _ = writeln!(out, "  {pc:04x}: ? {e}");
                return out;
            }
        }
    }
    for t in code.tries() {
        let _ = write!(out, "  .try {:04x}..{:04x}", t.start, t.start + u32::from(t.count));
        for c in code.catches(&t).into_iter().flatten().flatten() {
            let ty = c.ty.map_or(Ok("*".into()), |ty| dex.type_name(ty).map(|n| n.to_string()));
            let _ = write!(out, " {} -> {:04x}", ty.unwrap_or_else(|e| format!("? {e}")), c.address);
        }
        out.push('\n');
    }
    out
}

fn payload(p: &Payload<'_>) -> String {
    match p {
        Payload::ArrayData { width, count, .. } => format!(".array-data {count} elements of {width} bytes"),
        switch => {
            let cases: Vec<_> = switch.cases().iter().map(|(k, o)| format!("{k}: {o:+}")).collect();
            format!(".switch-data {}", cases.join(", "))
        }
    }
}

fn instruction(dex: &Dex<'_>, i: &Insn, pc: usize) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (letter, register) in i.op.registers.chars().zip([i.a, i.b, i.c]) {
        debug_assert!(letter.is_ascii_alphabetic());
        parts.push(format!("v{register}"));
    }
    match i.op.format {
        Format::F35c | Format::F45cc | Format::F3rc | Format::F4rcc => {
            let args: Vec<_> = i.args().map(|r| format!("v{r}")).collect();
            parts.push(format!("{{{}}}", args.join(", ")));
        }
        Format::F11n
        | Format::F21s
        | Format::F21h
        | Format::F22b
        | Format::F22s
        | Format::F31i
        | Format::F51l => {
            parts.push(format!("#{}", i.literal));
        }
        Format::F10t | Format::F20t | Format::F30t | Format::F21t | Format::F22t | Format::F31t => {
            parts.push(format!("{:04x}", pc as i64 + i64::from(i.offset)));
        }
        _ => {}
    }
    if i.op.index != IndexKind::None {
        parts.push(index(dex, i).unwrap_or_else(|e| format!("? {e}")));
    }
    if matches!(i.op.format, Format::F45cc | Format::F4rcc) {
        parts.push(dex.proto_name(i.proto).unwrap_or_else(|e| format!("? {e}")));
    }
    if parts.is_empty() { i.op.name.to_string() } else { format!("{} {}", i.op.name, parts.join(", ")) }
}

fn index(dex: &Dex<'_>, i: &Insn) -> Result<String> {
    Ok(match i.op.index {
        IndexKind::None => String::new(),
        IndexKind::String => format!("{:?}", dex.string(i.index)?),
        IndexKind::Type => dex.type_name(i.index)?.to_string(),
        IndexKind::Field => dex.field_name(i.index)?,
        IndexKind::Method => dex.method_name(i.index)?,
        IndexKind::CallSite => format!("call_site_{}", i.index),
        IndexKind::MethodHandle => {
            let h = dex.method_handle(i.index)?;
            let member = if h.kind < 4 { dex.field_name(h.member)? } else { dex.method_name(h.member)? };
            format!("handle {}@{member}", h.kind)
        }
        IndexKind::Proto => dex.proto_name(i.index)?,
    })
}
