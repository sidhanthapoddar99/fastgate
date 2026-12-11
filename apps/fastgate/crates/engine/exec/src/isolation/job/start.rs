//! Starting work inside a Job. A tool starts with its Job in the process's own start attributes,
//! so it is in its Job before its first instruction, and suspended, so nothing runs until the
//! caller has recorded it and resumes it. A fastgate process that another fastgate process starts
//! puts itself in the run Job its starter names before it does anything else, then waits on its
//! standard input for one start line, so the starter records it in its Job before it runs on.
//!
//! The command line and the environment block are built here by Rust's own rules, so a tool
//! started this way reads the same arguments and variables as one `std::process` starts.

use std::io::{self, Read};

/// The variable that names the run Job a fastgate process must put itself in before it runs on.
pub const RUN_JOB_ENV: &str = "_FASTGATE_RUN_JOB";

/// The line a starter writes to let a gated fastgate process run on.
pub const GATE_LINE: &[u8] = b"start\n";

/// The command line for `program` and `args`, quoted the way Rust's standard library quotes it.
/// The program is always quoted. A program holding a quote, or any part holding a NUL, is an
/// error, because no command line can carry it.
pub fn command_line(program: &str, args: &[String]) -> Result<String, String> {
    if program.contains(['"', '\0']) {
        return Err(format!(
            "the program {program:?} cannot be put on a command line"
        ));
    }
    let mut line = format!("\"{program}\"");
    for arg in args {
        if arg.contains('\0') {
            return Err(format!("the argument {arg:?} holds a NUL"));
        }
        line.push(' ');
        push_arg(&mut line, arg);
    }
    Ok(line)
}

/// Appends one argument: quoted when empty or holding a space or a tab, with each run of
/// backslashes before a quote, or before the closing quote, doubled.
fn push_arg(line: &mut String, arg: &str) {
    let quote = arg.is_empty() || arg.contains([' ', '\t']);
    if quote {
        line.push('"');
    }
    let mut backslashes = 0usize;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
        } else {
            if c == '"' {
                line.extend(std::iter::repeat_n('\\', backslashes + 1));
            }
            backslashes = 0;
        }
        line.push(c);
    }
    if quote {
        line.extend(std::iter::repeat_n('\\', backslashes));
        line.push('"');
    }
}

/// One variable as UTF-16 code units.
pub type Var = (Vec<u16>, Vec<u16>);

/// The variables a child gets: `inherited`, with each of `set` replacing any variable of the same
/// name, compared without case as Windows compares them.
pub fn merged(inherited: Vec<Var>, set: &[(String, String)]) -> Vec<Var> {
    let mut vars = inherited;
    for (name, value) in set {
        let name: Vec<u16> = name.encode_utf16().collect();
        vars.retain(|(held, _)| !same_name(held, &name));
        vars.push((name, value.encode_utf16().collect()));
    }
    vars
}

fn upper(unit: u16) -> u16 {
    if (u16::from(b'a')..=u16::from(b'z')).contains(&unit) {
        unit - 32
    } else {
        unit
    }
}

fn same_name(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| upper(*x) == upper(*y))
}

/// The environment block for `vars`: each `name=value` ended by a NUL, sorted by name without
/// case as Windows expects, and a NUL after the last. A name that is empty or holds `=` past its
/// first unit, or any part holding a NUL, is an error.
pub fn environment_block(mut vars: Vec<Var>) -> Result<Vec<u16>, String> {
    let eq = u16::from(b'=');
    for (name, value) in &vars {
        if name.is_empty() || name[1..].contains(&eq) || name.contains(&0) || value.contains(&0) {
            return Err(format!(
                "the variable {:?} cannot be put in an environment block",
                String::from_utf16_lossy(name)
            ));
        }
    }
    vars.sort_by(|(a, _), (b, _)| a.iter().map(|u| upper(*u)).cmp(b.iter().map(|u| upper(*u))));
    let mut block = Vec::new();
    for (name, value) in vars {
        block.extend(name);
        block.push(eq);
        block.extend(value);
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

/// Waits on `input` for the start line, reading one byte at a time so nothing after it is taken.
/// An input that ends first, or a different line, is an error: the starter did not let this
/// process run.
pub fn read_gate(mut input: impl Read) -> io::Result<()> {
    let mut seen = Vec::with_capacity(GATE_LINE.len());
    let mut byte = [0u8; 1];
    while seen.len() < GATE_LINE.len() {
        if input.read(&mut byte)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the starter ended before it let this process run",
            ));
        }
        seen.push(byte[0]);
        if !GATE_LINE.starts_with(&seen) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the starter sent something other than the start line",
            ));
        }
    }
    Ok(())
}

/// A tool's output pipe, read to its end. A Windows pipe whose writer has closed answers a read
/// with a broken-pipe error instead of zero bytes, so that error is read as the end.
#[derive(Debug)]
pub struct Output<R>(pub R);

impl<R: Read> Read for Output<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buf) {
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(0),
            other => other,
        }
    }
}

#[cfg(windows)]
mod windows;
#[cfg(all(windows, test))]
pub(crate) use windows::spawn_in;
#[cfg(windows)]
pub use windows::{JobChild, Plan};
#[cfg(windows)]
pub(crate) use windows::{enter, spawn, spawn_env};

#[cfg(test)]
mod tests;
