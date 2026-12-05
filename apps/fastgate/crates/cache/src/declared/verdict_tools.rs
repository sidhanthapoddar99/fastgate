//! Resolve the declared command's executable and the interpreter of a script.

use super::{Request, refusal, resolve};
use crate::Unkeyable;
use fastgate_exec::{forbidden, probe};
use std::{collections::BTreeSet, path::PathBuf, time::Instant};

pub(super) fn paths(request: &Request<'_>, until: Instant) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    if std::env::split_paths(request.search).any(|path| forbidden(&request.cwd.join(path))) {
        return Err(refusal(
            "the executable search path includes private inputs",
        ));
    }
    let mut exact = BTreeSet::new();
    for name in request.tools {
        let mut name = name.clone();
        for depth in 0..=4 {
            probe::remaining(until).map_err(|_| refusal("the executable check timed out"))?;
            let path = resolve(request.cwd, request.search, &name, &mut BTreeSet::new())
                .ok_or_else(|| refusal("a required executable was not found"))?;
            let real = path
                .canonicalize()
                .map_err(|_| refusal("an executable could not be resolved"))?;
            if forbidden(&real) {
                return Err(refusal("an executable resolves through a private path"));
            }
            exact.insert(path);
            let Some(interpreter) = interpreter(&real)? else {
                break;
            };
            if depth == 4 {
                return Err(refusal(
                    "the executable interpreter chain could not be bounded",
                ));
            }
            name = interpreter;
        }
    }
    Ok(exact)
}

#[cfg(unix)]
fn interpreter(path: &std::path::Path) -> Result<Option<String>, Unkeyable> {
    use std::io::Read;
    let unreadable = || refusal("the command executable could not be read");
    let file = fastgate_store::regular::open(path)
        .map_err(|_| unreadable())?
        .ok_or_else(unreadable)?;
    let mut prefix = Vec::new();
    file.take(256)
        .read_to_end(&mut prefix)
        .map_err(|_| unreadable())?;
    let Some(instruction) = prefix.strip_prefix(b"#!") else {
        return Ok(None);
    };
    let unkeyable = || refusal("the script interpreter could not be verified");
    let end = instruction
        .iter()
        .position(|&byte| byte == b'\n')
        .ok_or_else(unkeyable)?;
    let mut words = std::str::from_utf8(&instruction[..end])
        .map_err(|_| unkeyable())?
        .split_ascii_whitespace();
    let interpreter = words.next().ok_or_else(unkeyable)?;
    if !std::path::Path::new(interpreter).is_absolute()
        || forbidden(std::path::Path::new(interpreter))
    {
        return Err(unkeyable());
    }
    // An env command can interpret arbitrary options and choose a second executable.
    if std::path::Path::new(interpreter).ends_with("env") {
        return Err(unkeyable());
    }
    Ok(Some(interpreter.to_owned()))
}

#[cfg(windows)]
fn interpreter(_: &std::path::Path) -> Result<Option<String>, Unkeyable> {
    Ok(None)
}
