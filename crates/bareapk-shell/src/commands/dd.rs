//! `dd`: copies blocks or bytes.

use bareapk_os::abi::{O_APPEND, O_CLOEXEC, O_CREAT, O_RDONLY, O_TRUNC, O_WRONLY, SEEK_SET};
use bareapk_os::{Errno, Fd};

use crate::io::{Done, Input, Output};
use crate::options::read_number;
use crate::run::Env;

/// The largest block, so that a wrong number does not take all memory.
const LARGEST: i64 = 64 << 20;

/// What the operands say.
#[derive(Debug, Default, PartialEq)]
struct Plan {
    input: Option<String>,
    output: Option<String>,
    block: usize,
    /// Bytes to leave out at the start of the input and of the output.
    skip: u64,
    seek: u64,
    /// Blocks or bytes to copy. None copies all.
    count: Option<u64>,
    counts_bytes: bool,
    keeps: bool,
    appends: bool,
    /// Goes on after an error and fills short blocks.
    goes_on: bool,
    fills: bool,
    flushes: bool,
    is_quiet: bool,
}

/// Reads the operands. An error is the text for the terminal.
fn read(arguments: &[String]) -> Result<Plan, String> {
    let mut plan = Plan::default();
    let (mut skip, mut seek) = (0, 0);
    let (mut sizes, mut flags) = ([None; 3], Vec::new());
    for argument in arguments {
        let (name, value) =
            argument.split_once('=').ok_or_else(|| format!("dd: unknown operand '{argument}'"))?;
        let number = || {
            let number = read_number(value).filter(|n| *n >= 0);
            number.ok_or_else(|| format!("dd: invalid number '{value}'"))
        };
        let size = || number().map(|n| Some(n).filter(|n| *n > 0));
        match name {
            "if" => plan.input = Some(value.to_owned()),
            "of" => plan.output = Some(value.to_owned()),
            "bs" => sizes[0] = size()?,
            "ibs" => sizes[1] = size()?,
            "obs" => sizes[2] = size()?,
            "count" => plan.count = Some(number()? as u64),
            "skip" => skip = number()? as u64,
            "seek" => seek = number()? as u64,
            "status" if ["none", "noxfer", "progress"].contains(&value) => plan.is_quiet = value == "none",
            "conv" | "iflag" | "oflag" => flags.extend(value.split(',').map(|flag| (name, flag))),
            _ => return Err(format!("dd: unknown operand '{argument}'")),
        }
    }
    // One block goes in and out here, so the size for the output matters only when it stands alone.
    let block = sizes[0].or(sizes[1]).or(sizes[2]).unwrap_or(512).min(LARGEST);
    plan.block = block as usize;
    let (mut skips_bytes, mut seeks_bytes) = (false, false);
    for flag in flags {
        match flag {
            ("iflag", "skip_bytes") => skips_bytes = true,
            ("iflag", "count_bytes") => plan.counts_bytes = true,
            // Blocks are always filled.
            ("iflag", "fullblock") | ("conv", "") => {}
            ("oflag", "seek_bytes") => seeks_bytes = true,
            ("oflag", "append") => plan.appends = true,
            ("conv", "notrunc") => plan.keeps = true,
            ("conv", "noerror") => plan.goes_on = true,
            ("conv", "sync") => plan.fills = true,
            ("conv", "fsync" | "fdatasync") => plan.flushes = true,
            (name, flag) => return Err(format!("dd: unknown {name} '{flag}'")),
        }
    }
    let bytes =
        |number: u64, is_bytes: bool| if is_bytes { number } else { number.saturating_mul(block as u64) };
    (plan.skip, plan.seek) = (bytes(skip, skips_bytes), bytes(seek, seeks_bytes));
    Ok(plan)
}

/// Reads and drops bytes of a stream that cannot jump.
fn drop_bytes(input: &Input, mut count: u64) {
    let mut buffer = vec![0; 64 << 10];
    while count > 0 {
        let length = count.min(buffer.len() as u64) as usize;
        match input.read(&mut buffer[..length]) {
            Ok(read) if read > 0 => count -= read as u64,
            _ => return,
        }
    }
}

fn open_input(env: &Env, plan: &Plan) -> Result<Input, Errno> {
    let Some(file) = &plan.input else {
        let input = env.io.input.clone();
        drop_bytes(&input, plan.skip);
        return Ok(input);
    };
    let fd = env.os().open(env.path(file), O_RDONLY | O_CLOEXEC, 0)?;
    let has_jumped = env.os().lseek(fd, plan.skip as i64, SEEK_SET).is_ok();
    let input = Input::file(env.os(), fd);
    if !has_jumped {
        drop_bytes(&input, plan.skip);
    }
    Ok(input)
}

/// The output, and its descriptor when it is a file.
fn open_output(env: &Env, plan: &Plan) -> Result<(Output, Option<Fd>), Errno> {
    let Some(file) = &plan.output else { return Ok((env.io.output.clone(), None)) };
    let mut how = O_WRONLY | O_CREAT | O_CLOEXEC;
    if plan.appends {
        how |= O_APPEND;
    }
    if !plan.keeps && !plan.appends && plan.seek == 0 {
        how |= O_TRUNC;
    }
    let os = env.os();
    let fd = os.open(env.path(file), how, 0o666)?;
    if plan.seek > 0 {
        // What lies in front stays, and what lies behind goes. A device cannot be cut.
        if !plan.keeps {
            let _ = os.ftruncate(fd, plan.seek as i64);
        }
        let _ = os.lseek(fd, plan.seek as i64, SEEK_SET);
    }
    Ok((Output::file(os, fd), Some(fd)))
}

pub(super) fn dd(env: &mut Env, arguments: &[String]) -> Done {
    let plan = match read(arguments) {
        Ok(plan) => plan,
        Err(text) => return env.fail(1, text),
    };
    let start = std::time::Instant::now();
    let failed = |env: &Env, file: &Option<String>, error: Errno| {
        env.fail(1, format!("dd: {}: {}", file.as_deref().unwrap_or("-"), error.message()))
    };
    let input = match open_input(env, &plan) {
        Ok(input) => input,
        Err(error) => return failed(env, &plan.input, error),
    };
    let (output, fd) = match open_output(env, &plan) {
        Ok(output) => output,
        Err(error) => return failed(env, &plan.output, error),
    };
    let (mut whole, mut part, mut taken, mut total) = (0u64, 0u64, 0u64, 0u64);
    let mut code = 0;
    let mut buffer = vec![0; plan.block];
    loop {
        env.check()?;
        let wanted = match plan.count {
            Some(count) if plan.counts_bytes => (count - taken).min(plan.block as u64) as usize,
            Some(count) if whole + part >= count => 0,
            _ => plan.block,
        };
        let (mut length, mut error) = (0, None);
        while length < wanted && error.is_none() {
            match input.read(&mut buffer[length..wanted]) {
                Ok(0) => break,
                Ok(read) => length += read,
                Err(problem) => error = Some(problem),
            }
        }
        if let Some(problem) = &error {
            env.complain(format!("dd: {}: {problem}", plan.input.as_deref().unwrap_or("-")));
            code = 1;
        }
        if length == 0 {
            break;
        }
        taken += length as u64;
        if length == plan.block {
            whole += 1
        } else {
            part += 1
        }
        if plan.fills {
            buffer[length..].fill(0);
            length = plan.block;
        }
        output.write(&buffer[..length])?;
        total += length as u64;
        if error.is_some() && !plan.goes_on {
            break;
        }
    }
    if plan.flushes
        && let Some(fd) = fd
        && let Err(error) = env.os().fsync(fd, false)
    {
        return failed(env, &plan.output, error);
    }
    if !plan.is_quiet {
        let seconds = start.elapsed().as_secs_f64();
        env.complain(format!(
            "{whole}+{part} records in\n{whole}+{part} records out\n{total} bytes copied, {seconds:.3} s"
        ));
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(text: &str) -> Result<Plan, String> {
        read(&text.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
    }

    #[test]
    fn counts_blocks_or_bytes() {
        let blocks = plan("if=a of=b bs=4K skip=2 seek=1 count=3").unwrap();
        assert_eq!((blocks.skip, blocks.seek, blocks.count), (8192, 4096, Some(3)));
        assert!(!blocks.counts_bytes);
        let bytes =
            plan("bs=4K iflag=skip_bytes,count_bytes oflag=seek_bytes skip=5 seek=6 count=7").unwrap();
        assert_eq!((bytes.skip, bytes.seek, bytes.count, bytes.block), (5, 6, Some(7), 4096));
        assert!(bytes.counts_bytes);
        assert_eq!(plan("obs=1K").unwrap().block, 1024);
        assert_eq!(plan("ibs=1K obs=2K").unwrap().block, 1024);
    }

    #[test]
    fn names_what_it_does_not_know() {
        assert_eq!(plan("fast").unwrap_err(), "dd: unknown operand 'fast'");
        assert_eq!(plan("speed=9").unwrap_err(), "dd: unknown operand 'speed=9'");
        assert_eq!(plan("iflag=direct").unwrap_err(), "dd: unknown iflag 'direct'");
        assert_eq!(plan("count=x").unwrap_err(), "dd: invalid number 'x'");
    }
}
