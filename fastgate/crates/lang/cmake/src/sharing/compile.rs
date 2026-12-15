//! `fastgate __compile`: one compiler call of a shared build.
//!
//! It takes the object from the project's store when an earlier compile with the same key read
//! files that all still have the same bytes ([`cache`]). Otherwise the compiler runs once, and its
//! object is kept when nothing it read changed during the compile. A call the cache does not
//! understand, and every call when the store cannot be used, runs the compiler alone. So a failed
//! compile is always the compiler's own word, and a broken or full store fails nothing.

#[cfg(unix)]
mod cache;
#[cfg(unix)]
mod includes;
#[cfg(unix)]
mod looks;
#[cfg(unix)]
mod probe;
#[cfg(unix)]
mod settled;
#[cfg(unix)]
mod words;

use super::paths::{LINK, Place};
#[cfg(unix)]
use super::store::Store;
use fastgate_base::launch;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

pub(crate) const COMPILE: &str = "__compile";

/// What one build tells each of its compiler calls. It lies beside the link to the checkout.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Settings {
    /// The project's store of compiled files.
    pub store: PathBuf,
    pub checkout: PathBuf,
    /// Each compiler of the build, by the path CMake starts it with, and what tells it from every
    /// other. A compiler that is not here runs alone.
    pub compilers: BTreeMap<String, String>,
    /// Where each call notes how it went, one line each.
    pub log: PathBuf,
}

/// What one call gave.
struct Ended {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    how: String,
}

/// Does the work of this process when it was started as a compiler call, and gives its status.
pub fn stand_in() -> Option<ExitCode> {
    let mut words = std::env::args_os().skip(1);
    if words.next()? != COMPILE {
        return None;
    }
    let words: Vec<OsString> = words.collect();
    let status = compile(&words).unwrap_or_else(|why| {
        eprintln!("fastgate: the compiler could not be started: {why}");
        ExitCode::FAILURE
    });
    Some(status)
}

/// `<settings> <compiler> <its words>`.
fn compile(words: &[OsString]) -> io::Result<ExitCode> {
    let [settings, compiler, words @ ..] = words else {
        return Err(io::Error::other("no compiler is named"));
    };
    let settings = Path::new(settings);
    let known = fs::read(settings)
        .ok()
        .and_then(|text| serde_json::from_slice::<Settings>(&text).ok());
    let dir = settings.parent().unwrap_or(settings);
    let place = known
        .as_ref()
        .and_then(|known| Place::new(dir, &known.checkout));
    let (Some(known), Some(place)) = (known, place) else {
        let ended = alone(compiler, words, "the build's settings cannot be read")?;
        return Ok(code(ended.code));
    };
    let ended = cached(&known, dir, compiler, words)?;
    if ended.code == Some(0)
        && let Some(list) = after(words, "-MF")
    {
        let text = fs::read_to_string(list)?;
        // A rename, so a link at the list's place is replaced and not written through.
        let listed = place.listed(&text, &std::env::current_dir()?);
        super::replace(list, listed.as_bytes())?;
    }
    say(&place, &ended)?;
    note(&known.log, &ended.how);
    Ok(code(ended.code))
}

/// The call through the store, or alone with the reason.
#[cfg(unix)]
fn cached(
    known: &Settings,
    dir: &Path,
    compiler: &OsString,
    words: &[OsString],
) -> io::Result<Ended> {
    let cwd = std::env::current_dir()?;
    let call = words::call(words, dir, &cwd);
    let identity = known.compilers.get(&*compiler.to_string_lossy());
    let (call, identity) = match (call, identity) {
        (Ok(call), Some(identity)) => (call, identity),
        (Err(why), _) => return alone(compiler, words, &why),
        (_, None) => return alone(compiler, words, "a compiler this build did not name"),
    };
    let store = Store::at(known.store.clone());
    let all = dir.parent().unwrap_or(dir);
    let env = |name: &str| std::env::var_os(name);
    let at = cache::At {
        store: &store,
        folder: dir,
        all,
        cwd: &cwd,
        identity,
        env: &env,
    };
    match cache::compile(&at, compiler, &call) {
        Ok(ended) => Ok(Ended {
            code: ended.code,
            stdout: ended.stdout,
            stderr: ended.stderr,
            how: ended.how,
        }),
        Err(why) => alone(compiler, words, &why),
    }
}

#[cfg(not(unix))]
fn cached(_: &Settings, _: &Path, compiler: &OsString, words: &[OsString]) -> io::Result<Ended> {
    alone(compiler, words, "no store on this system")
}

/// Runs the compiler as CMake asked. Its object goes first, because the store may hold the same
/// file through a hard link, and a compiler writes over an object in place.
fn alone(compiler: &OsString, words: &[OsString], why: &str) -> io::Result<Ended> {
    if let Some(object) = after(words, "-o") {
        let _ = fs::remove_file(object);
    }
    let ended = launch::output(Command::new(compiler).args(words))?;
    Ok(Ended {
        code: ended.status.code(),
        stdout: ended.stdout,
        stderr: ended.stderr,
        how: format!("alone: {why}"),
    })
}

/// The path in the word after `flag`.
fn after<'a>(words: &'a [OsString], flag: &str) -> Option<&'a Path> {
    let at = words.iter().position(|word| word == flag)?;
    words.get(at + 1).map(Path::new)
}

/// Prints what the compiler printed, with the checkout's own paths.
fn say(place: &Place, ended: &Ended) -> io::Result<()> {
    let real = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        match text.contains(LINK) {
            true => place.real(&text).into_bytes(),
            false => bytes.to_vec(),
        }
    };
    io::stdout().write_all(&real(&ended.stdout))?;
    io::stderr().write_all(&real(&ended.stderr))
}

/// Notes how a call went, for the build's count. A lost line costs a number, never an answer.
fn note(log: &Path, how: &str) {
    let file = fs::OpenOptions::new().create(true).append(true).open(log);
    let _ = file.and_then(|mut file| file.write_all(format!("{how}\n").as_bytes()));
}

/// The status of a program, or a failure for one that a signal ended.
fn code(status: Option<i32>) -> ExitCode {
    let code = status.and_then(|code| u8::try_from(code).ok());
    code.map_or(ExitCode::FAILURE, ExitCode::from)
}
