//! Resolve the declared command's executable and the interpreter of a script.

use super::programs::{Search, resolve};
use super::{Request, refusal};
use crate::Unkeyable;
use crate::input::InputKind;
use crate::probe;
use fastgate_base::forbidden;
use fastgate_base::path::AskedPaths;
use std::{collections::BTreeSet, path::PathBuf, time::Instant};

/// Each of those programs whole, and each manager whose own program the choice of one rests on.
pub(super) fn paths(
    request: &Request<'_>,
    paths: &AskedPaths,
    until: Instant,
) -> Result<BTreeSet<(PathBuf, InputKind)>, Unkeyable> {
    let search = Search {
        request,
        paths,
        waits: &|| {},
    };
    let (mut exact, mut beside) = (BTreeSet::new(), BTreeSet::new());
    for name in request.tools {
        let chain = interpreter_chain(name, until, |name| resolve(search, name, &mut beside))?;
        exact.extend(
            chain
                .into_iter()
                .map(|path| (path, InputKind::NativeContent)),
        );
    }
    beside.retain(|(_, kind)| *kind == InputKind::Executable);
    exact.append(&mut beside);
    Ok(exact)
}

/// Resolve a command and its interpreters in the same environment.
pub fn interpreter_chain(
    first: &str,
    until: Instant,
    mut resolve: impl FnMut(&str) -> Result<Option<PathBuf>, Unkeyable>,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let mut exact = BTreeSet::new();
    let mut name = first.to_owned();
    for depth in 0..=4 {
        probe::remaining(until).map_err(|_| refusal("the executable check timed out"))?;
        let path = resolve(&name)?.ok_or_else(|| refusal("a required executable was not found"))?;
        let real = fastgate_base::path::canonical(&path)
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
    Ok(exact)
}

#[cfg(unix)]
pub fn interpreter(path: &std::path::Path) -> Result<Option<String>, Unkeyable> {
    use std::io::Read;
    let unreadable = || refusal("the command executable could not be read");
    let file = fastgate_base::fs::regular::open(path)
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
    let line = std::str::from_utf8(&instruction[..end]).map_err(|_| unkeyable())?;
    named_interpreter(line).map(Some).ok_or_else(unkeyable)
}

/// The program that a script's first line, without its `#!`, starts: an absolute path, or the name
/// that `env` looks up on the target's search path. `env` can also set variables and take options
/// that start another program, so every other form of it names none.
#[cfg(any(unix, test))]
fn named_interpreter(line: &str) -> Option<String> {
    let mut words = line.split_ascii_whitespace();
    let program = std::path::Path::new(words.next()?);
    if !program.is_absolute() || forbidden(program) {
        return None;
    }
    if !program.ends_with("env") {
        return program.to_str().map(str::to_owned);
    }
    let name = match words.next()? {
        "-S" => words.next()?,
        // Without `-S` some systems hand `env` the rest of the line as one word.
        name if words.next().is_none() => name,
        _ => return None,
    };
    (!name.starts_with('-') && !name.contains('=') && !forbidden(std::path::Path::new(name)))
        .then(|| name.to_owned())
}

#[cfg(windows)]
pub fn interpreter(_: &std::path::Path) -> Result<Option<String>, Unkeyable> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::named_interpreter;

    #[test]
    fn an_env_line_names_the_program_it_looks_up() {
        for (line, want) in [
            ("/bin/sh -e", Some("/bin/sh")),
            ("/usr/bin/env node", Some("node")),
            (" /usr/bin/env -S deno run --quiet", Some("deno")),
            ("/usr/bin/env node --flag", None),
            ("/usr/bin/env -S -i node", None),
            ("/usr/bin/env -S A=1 node", None),
            ("/usr/bin/env -u A", None),
            ("/usr/bin/env", None),
            ("/home/a/.cswap/shims/sh", None),
            ("sh", None),
            ("", None),
        ] {
            assert_eq!(named_interpreter(line).as_deref(), want, "{line:?}");
        }
    }
}
