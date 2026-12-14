//! `fastgate __compile`: one compiler call of a shared build.
//!
//! It asks ccache, which starts the compiler itself through `fastgate __compiled` when it has no
//! such object yet. A call that ccache does not end well is made again by the compiler alone. So a
//! failed compile is always the compiler's own word, and a broken or full cache fails nothing.

use super::paths::{LINK, Place};
use super::{MODE, MOST_ON_DISK};
use crate::build::paths;
use crate::changes::{Moment, Stamp, now};
use crate::folder::{CONFIG, FASTGATE};
use fastgate_base::launch;
use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};

pub(crate) const COMPILE: &str = "__compile";
const COMPILED: &str = "__compiled";

/// When the call started that `__compiled` is a part of.
const SINCE: &str = "FASTGATE_COMPILE_SINCE";

/// What a person may still set for fastgate's ccache: where and how much it keeps, whether it is
/// used, and its logs. Every other variable of ccache goes, because it could give a wrong object,
/// as `CCACHE_SLOPPINESS` can, or split the worktrees of a project.
const ALLOWED: [&str; 11] = [
    "CCACHE_COMPRESSLEVEL",
    "CCACHE_DEBUG",
    "CCACHE_DEBUGDIR",
    "CCACHE_DIR",
    "CCACHE_DISABLE",
    "CCACHE_LOGFILE",
    "CCACHE_MAXFILES",
    "CCACHE_MAXSIZE",
    "CCACHE_RECACHE",
    "CCACHE_STATSLOG",
    "CCACHE_TEMPDIR",
];

/// What makes a source file's own path a part of its object.
const OWN_PATH: [&str; 4] = [
    "__FILE__",
    "__BASE_FILE__",
    "__builtin_FILE",
    "source_location",
];

/// What one build tells each of its compiler calls. It lies beside the link to the checkout.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Settings {
    pub ccache: PathBuf,
    /// Where ccache keeps its files, unless the user names another folder.
    pub objects: PathBuf,
    /// What tells this build's compilers from all others, beside what ccache sees of them.
    pub namespace: String,
    pub checkout: PathBuf,
}

/// Does the work of this process when it was started as a compiler call, and gives its status.
pub fn stand_in() -> Option<ExitCode> {
    let mut words = std::env::args_os().skip(1);
    let name = words.next()?;
    let words: Vec<OsString> = match name.to_str()? {
        COMPILE | COMPILED => words.collect(),
        _ => return None,
    };
    let status = if name == COMPILE {
        compile(&words)
    } else {
        compiled(&words)
    };
    Some(status.unwrap_or_else(|why| {
        eprintln!("fastgate: the compiler could not be started: {why}");
        ExitCode::FAILURE
    }))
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
    let place = settings.parent().zip(known.as_ref());
    let place = place.and_then(|(dir, known)| Place::new(dir, &known.checkout));
    let (Some(known), Some(place), Some(call)) = (known, place, Call::of(words)) else {
        let status = launch::status(Command::new(compiler).args(words))?;
        return Ok(code(status.code()));
    };
    let cached = launch::output(&mut call.cached(settings, &known, compiler));
    let ended = match cached {
        Ok(ended) if ended.status.success() => ended,
        _ => launch::output(Command::new(compiler).args(words))?,
    };
    if ended.status.success() {
        let list = fs::read_to_string(call.list)?;
        fs::write(call.list, place.listed(&list, &std::env::current_dir()?))?;
    }
    say(&place, &ended)?;
    Ok(code(ended.status.code()))
}

/// One compile with a list of what it reads, which is all that is worth asking ccache about.
struct Call<'a> {
    words: &'a [OsString],
    source: &'a Path,
    list: &'a Path,
}

impl<'a> Call<'a> {
    fn of(words: &'a [OsString]) -> Option<Self> {
        Some(Self {
            words,
            source: after(words, "-c")?,
            list: after(words, "-MF")?,
        })
    }

    fn cached(&self, settings: &Path, known: &Settings, compiler: &OsStr) -> Command {
        let dir = settings.parent().unwrap_or(settings);
        let mut command = Command::new(&known.ccache);
        command.arg(compiler).args(self.words);
        let given: Vec<OsString> = std::env::vars_os().map(|(name, _)| name).collect();
        let text = |name: &OsString| name.to_string_lossy().into_owned();
        let (kept, dropped): (Vec<String>, Vec<String>) = given
            .iter()
            .map(text)
            .filter(|name| name.starts_with("CCACHE_"))
            .partition(|name| ALLOWED.contains(&name.as_str()));
        for name in dropped {
            command.env_remove(name);
        }
        if !kept.iter().any(|name| name == "CCACHE_DIR") {
            command.env("CCACHE_DIR", &known.objects);
            if !kept.iter().any(|name| name == "CCACHE_MAXSIZE") {
                command.env("CCACHE_MAXSIZE", MOST_ON_DISK);
            }
        }
        // A file of the user's, or one in a folder above, would set what the variables may not.
        command.env("CCACHE_CONFIGPATH", dir.join(CONFIG));
        command.env("CCACHE_CEILING_DIRS", dir);
        command.env("CCACHE_NAMESPACE", &known.namespace);
        if !names_its_own_path(self.source) {
            command.env("CCACHE_BASEDIR", dir);
        }
        let check = format!("{} {COMPILED}", dir.join(FASTGATE).display());
        command.env("CCACHE_PREFIX", check);
        let (seconds, nanos) = now();
        command.env(SINCE, format!("{seconds} {nanos}"));
        command.envs(MODE);
        command
    }
}

/// A test may open a file beside its source through `__FILE__`. Such a source keeps its whole
/// path, so its object serves its own worktree alone.
fn names_its_own_path(source: &Path) -> bool {
    fs::read(source).map_or(true, |text| {
        let text = String::from_utf8_lossy(&text);
        OWN_PATH.iter().any(|name| text.contains(name))
    })
}

/// The path in the word after `flag`.
fn after<'a>(words: &'a [OsString], flag: &str) -> Option<&'a Path> {
    let at = words.iter().position(|word| word == flag)?;
    words.get(at + 1).map(Path::new)
}

/// `<compiler> <its words>`, started by ccache, which keeps the object when this ends well.
///
/// ccache reads the files before the compiler does, and takes a change in its first 100 ms for an
/// older one. An object made after such a change would be kept for the text before it, so this call
/// fails then.
fn compiled(words: &[OsString]) -> io::Result<ExitCode> {
    let [compiler, words @ ..] = words else {
        return Err(io::Error::other("no compiler is named"));
    };
    let status = launch::status(Command::new(compiler).args(words))?;
    let since = std::env::var(SINCE).ok().and_then(|text| moment(&text));
    let Some((since, list)) = since.zip(after(words, "-MF")) else {
        return Ok(code(status.code()));
    };
    if status.success() && changed(&fs::read_to_string(list)?, since) {
        eprintln!("fastgate: a file changed while it was compiled");
        return Ok(ExitCode::FAILURE);
    }
    Ok(code(status.code()))
}

fn moment(text: &str) -> Option<Moment> {
    let (seconds, nanos) = text.split_once(' ')?;
    Some((seconds.parse().ok()?, nanos.parse().ok()?))
}

/// Whether a file of a compiler's list changed or went since a moment.
fn changed(list: &str, since: Moment) -> bool {
    let mut files = paths(list).into_iter();
    files.any(|file| Stamp::of(Path::new(&file)).is_none_or(|stamp| stamp.touched_since(since)))
}

/// Prints what the compiler printed, with the checkout's own paths.
fn say(place: &Place, ended: &Output) -> io::Result<()> {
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

/// The status of a program, or a failure for one that a signal ended.
fn code(status: Option<i32>) -> ExitCode {
    let code = status.and_then(|code| u8::try_from(code).ok());
    code.map_or(ExitCode::FAILURE, ExitCode::from)
}

#[cfg(all(test, unix))]
mod tests;
