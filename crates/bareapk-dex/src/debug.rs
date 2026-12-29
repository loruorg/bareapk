use crate::error::Result;
use crate::file::Dex;
use crate::reader::Reader;

/// The debug information of one method: line numbers, parameter names and local variables.
#[derive(Clone, Debug)]
pub struct DebugInfo<'a> {
    r: Reader<'a>,
    pub line_start: u32,
    params: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub address: u32,
    pub line: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalVariable {
    pub register: u32,
    pub start: u32,
    pub end: u32,
    pub name: Option<u32>,
    pub ty: Option<u32>,
    pub signature: Option<u32>,
}

const FIRST_SPECIAL: u8 = 0x0a;
const LINE_BASE: i32 = -4;
const LINE_RANGE: i32 = 15;

enum Step {
    Position(Position),
    Start(LocalVariable),
    End(u32),
    Restart(u32),
    Done(u32),
}

impl<'a> Dex<'a> {
    /// The debug information at an offset that [`Code`](crate::Code) has. None if the method has none.
    pub fn debug_info(&self, off: u32) -> Result<Option<DebugInfo<'a>>> {
        if off == 0 {
            return Ok(None);
        }
        let mut r = Reader::new(self.data(), off as usize, "debug information");
        let line_start = r.uleb()?;
        let params = r.uleb()?;
        Ok(Some(DebugInfo { r, line_start, params }))
    }
}

impl DebugInfo<'_> {
    /// String indexes of the parameter names.
    pub fn parameter_names(&self) -> Result<Vec<Option<u32>>> {
        let mut r = self.r;
        let mut names = Vec::new();
        for _ in 0..self.params {
            names.push(r.uleb_p1()?);
        }
        Ok(names)
    }

    fn run(&self, mut visit: impl FnMut(Step) -> bool) -> Result<()> {
        let mut r = self.r;
        for _ in 0..self.params {
            r.uleb()?;
        }
        let (mut address, mut line) = (0u32, self.line_start);
        loop {
            let go_on = match r.u8()? {
                0x00 => {
                    visit(Step::Done(address));
                    return Ok(());
                }
                0x01 => {
                    address = address.wrapping_add(r.uleb()?);
                    true
                }
                0x02 => {
                    line = line.wrapping_add_signed(r.sleb()?);
                    true
                }
                op @ (0x03 | 0x04) => {
                    let register = r.uleb()?;
                    let (name, ty) = (r.uleb_p1()?, r.uleb_p1()?);
                    let signature = if op == 0x04 { r.uleb_p1()? } else { None };
                    visit(Step::Start(LocalVariable {
                        register,
                        start: address,
                        end: address,
                        name,
                        ty,
                        signature,
                    }))
                }
                0x05 => visit(Step::End(r.uleb()?)) && visit(Step::Done(address)),
                0x06 => visit(Step::Restart(r.uleb()?)) && visit(Step::Done(address)),
                0x07 | 0x08 => true,
                0x09 => {
                    r.uleb()?;
                    true
                }
                op => {
                    let op = i32::from(op - FIRST_SPECIAL);
                    line = line.wrapping_add_signed(LINE_BASE + op % LINE_RANGE);
                    address = address.wrapping_add((op / LINE_RANGE) as u32);
                    visit(Step::Position(Position { address, line }))
                }
            };
            if !go_on {
                return Ok(());
            }
        }
    }

    pub fn positions(&self) -> Result<Vec<Position>> {
        let mut all = Vec::new();
        self.run(|s| {
            if let Step::Position(p) = s {
                all.push(p);
            }
            true
        })?;
        Ok(all)
    }

    /// The line of the instruction at `pc`.
    pub fn line_at(&self, pc: u32) -> Result<Option<u32>> {
        let mut line = None;
        self.run(|s| match s {
            Step::Position(p) if p.address > pc => false,
            Step::Position(p) => {
                line = Some(p.line);
                true
            }
            _ => true,
        })?;
        Ok(line)
    }

    /// Local variables with the ranges in which they are alive. Parameters are not in it.
    pub fn locals(&self) -> Result<Vec<LocalVariable>> {
        let mut done = Vec::new();
        let mut live: Vec<(LocalVariable, bool)> = Vec::new();
        let mut now = 0;
        // `End` and `Restart` need the address, which the `Done` after them brings.
        let mut pending: Option<Step> = None;
        self.run(|s| {
            match s {
                Step::Position(p) => now = p.address,
                Step::Start(v) => {
                    now = v.start;
                    if let Some((old, on)) = live.iter_mut().find(|(o, _)| o.register == v.register) {
                        if *on {
                            done.push(LocalVariable { end: now, ..*old });
                        }
                        (*old, *on) = (v, true);
                    } else {
                        live.push((v, true));
                    }
                }
                Step::Done(address) => {
                    now = address;
                    match pending.take() {
                        Some(Step::End(reg)) => {
                            if let Some((v, on)) = live.iter_mut().find(|(o, on)| o.register == reg && *on) {
                                done.push(LocalVariable { end: now, ..*v });
                                *on = false;
                            }
                        }
                        Some(Step::Restart(reg)) => {
                            if let Some((v, on)) = live.iter_mut().find(|(o, on)| o.register == reg && !*on) {
                                (v.start, *on) = (now, true);
                            }
                        }
                        _ => {}
                    }
                }
                other => pending = Some(other),
            }
            true
        })?;
        // What is still alive ends with the method. The caller knows how long the code is.
        done.extend(
            live.into_iter().filter(|(_, on)| *on).map(|(v, _)| LocalVariable { end: u32::MAX, ..v }),
        );
        done.sort_by_key(|v| (v.start, v.register));
        Ok(done)
    }
}
