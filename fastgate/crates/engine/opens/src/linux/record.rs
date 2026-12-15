//! What the calls of one program add up to.

use super::calls::{self, At, Does};
use super::reader::{Doubt, Reader};
use crate::Scope;
use crate::rules::Rules;
use std::fs;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

/// Places that show the machine or the process, and no file that a person edits.
const LIVE: [&str; 3] = ["/proc", "/sys", "/dev"];

/// A program asks the name service of the system for a user or a host by this socket, which most
/// systems do not have.
const NAMES: &str = "/var/run/nscd/socket";

#[derive(Default)]
pub(super) struct Record(pub(super) Rules);

/// What to make of a path that a call names.
type Notes = fn(&mut Record, String) -> Result<(), Doubt>;

impl Record {
    pub(super) fn new(scope: Scope) -> Self {
        Self(Rules::new(scope))
    }

    /// Adds what one call names. Whatever cannot be told makes the record unsure, and then nothing
    /// more is worth a look.
    pub(super) fn note(&mut self, call: &Reader<'_>) {
        if self.0.is_unsure() {
            return;
        }
        let (arch, number) = (call.call.arch, call.call.number);
        let done = if arch != calls::ARCH || number >= i64::from(calls::OTHER) {
            Err("it starts a program for another processor".into())
        } else {
            calls::does(number)
                .ok_or_else(|| "it makes a call that the recorder does not know".into())
                .and_then(|does| self.add(call, does))
        };
        self.0.add(done);
    }

    fn add(&mut self, call: &Reader<'_>, does: Does) -> Result<(), Doubt> {
        match does {
            Does::Looks(at) => self.with(call, at, Self::looks),
            Does::Opens(at, flags) => {
                let flags = call.flags(flags)?;
                self.with(call, at, |record, path| record.opens(path, flags))
            }
            Does::Starts(at) => self.with(call, at, Self::starts),
            Does::Makes(at) => self.with(call, at, |record, path| match there(&path) {
                true => record.looks(path),
                false => record.writes(&path),
            }),
            Does::Changes(at) => self.with(call, at, Self::changes),
            Does::Moves(old, new) => self.renames(call, (old, Self::changes), new),
            Does::Links(old, new) => self.renames(call, (old, Self::looks), new),
            Does::Points(text, new) => self.points(call, text, new),
            Does::Reaches(at) => match call.socket(at) {
                Some(path) if path == NAMES || self.0.owns(Path::new(&path)) => self.looks(path),
                _ if call.waits() => Err("it talks to another program through a socket".into()),
                _ => Ok(()),
            },
            Does::Serves(at) => match call.socket(at) {
                Some(path) if call.waits() => self.writes(&path),
                _ => Ok(()),
            },
            Does::Hides(why) => Err(why.into()),
        }
    }

    fn with(
        &mut self,
        call: &Reader<'_>,
        at: At,
        then: impl FnOnce(&mut Self, String) -> Result<(), Doubt>,
    ) -> Result<(), Doubt> {
        let Some(path) = call.path(at)? else {
            return Ok(());
        };
        if live(&path)? {
            return Ok(());
        }
        let path = self.straight(path)?;
        then(self, path)
    }

    /// `path` without the folders that it leaves again by `..`, so the same file has one name. Such
    /// a folder is noted, because the short path is the same one only while it is a folder. A link
    /// leads away, so its `..` stays.
    fn straight(&mut self, path: String) -> Result<String, Doubt> {
        if !path.contains("/.") && !path.contains("//") {
            return Ok(path);
        }
        let mut straight = PathBuf::new();
        for part in Path::new(&path).components() {
            let up = part == Component::ParentDir && straight.file_name().is_some();
            let folder = || fs::symlink_metadata(&straight).is_ok_and(|found| found.is_dir());
            if up && folder() {
                self.looks(text(&straight)?)?;
                straight.pop();
            } else {
                straight.push(part);
            }
        }
        text(&straight)
    }

    /// The program asks what is at `path`, or reads it.
    fn looks(&mut self, path: String) -> Result<(), Doubt> {
        let there = there(&path);
        self.0.finds(path, there)
    }

    /// The program gives what is at `old` the name `new`, or fails where nothing is.
    fn renames(
        &mut self,
        call: &Reader<'_>,
        (old, then): (At, Notes),
        new: At,
    ) -> Result<(), Doubt> {
        let found = call.path(old)?.is_some_and(there);
        self.with(call, old, then)?;
        self.with(call, new, |record, path| match found {
            true => record.writes(&path),
            false => record.looks(path),
        })
    }

    fn opens(&mut self, path: String, flags: i32) -> Result<(), Doubt> {
        let has = |flag: i32| flags & flag == flag;
        if has(libc::O_PATH) {
            return self.looks(path);
        }
        // A file without a name is gone with the program.
        if has(libc::O_TMPFILE) && !Path::new(&path).starts_with(self.0.root()) {
            return Ok(());
        }
        let reads = flags & libc::O_ACCMODE == libc::O_RDONLY;
        if !reads || has(libc::O_CREAT) || has(libc::O_TRUNC) {
            return self.writes(&path);
        }
        // Not every program says that it means to list a folder.
        let lists =
            || has(libc::O_DIRECTORY) || fs::metadata(&path).is_ok_and(|found| found.is_dir());
        if !self.0.owns(Path::new(&path)) && there(&path) && lists() {
            return self.0.lists(path);
        }
        self.looks(path)
    }

    /// The program starts another one, or a script that the kernel hands to a program it names.
    fn starts(&mut self, path: String) -> Result<(), Doubt> {
        if let Some(program) = interpreter(Path::new(&path)) {
            self.looks(program)?;
        }
        self.looks(path)
    }

    /// The program changes or removes what is at `path`. Where nothing is, it only learns that.
    fn changes(&mut self, path: String) -> Result<(), Doubt> {
        match there(&path) {
            true => self.writes(&path),
            false => self.looks(path),
        }
    }

    /// The program writes to `path`. Where there is no folder either, it makes nothing.
    fn writes(&mut self, path: &str) -> Result<(), Doubt> {
        let at = Path::new(path);
        match there(at) || at.parent().is_some_and(Path::is_dir) {
            true => self.0.writes(path, there(at)),
            false => self.looks(path.into()),
        }
    }

    /// The program makes a link at `new`. One that leads out of what it made would hide what it
    /// reads through the link.
    fn points(&mut self, call: &Reader<'_>, text: usize, new: At) -> Result<(), Doubt> {
        let to = call.text(call.call.args[text])?;
        self.with(call, new, |record, path| {
            let to = to.ok_or("it makes a link that could not be read")?;
            let folder = Path::new(&path).parent().unwrap_or(Path::new("/"));
            let owned = record.0.owns(&folder.join(to));
            record.writes(&path)?;
            owned
                .then_some(())
                .ok_or_else(|| "it makes a link to a file that it did not make".into())
        })
    }
}

/// Whether `path` shows the machine or the process. One that goes on from there to another place,
/// such as through a process's working folder, could hide a file, so it is a doubt.
fn live(path: &str) -> Result<bool, Doubt> {
    let at = Path::new(path);
    if !LIVE.iter().any(|place| at.starts_with(place)) || at.starts_with("/dev/shm") {
        return Ok(false);
    }
    let parts: Vec<_> = at.iter().map(|part| part.to_string_lossy()).collect();
    let leads = |part: &str| matches!(part, "cwd" | "root" | "..");
    // `fd/3` is a file that is open already, and what lies below it is not.
    let below = parts.iter().position(|part| part == "fd");
    if parts.iter().any(|part| leads(part)) || below.is_some_and(|fd| parts.len() > fd + 2) {
        return Err(format!("it opens a file through `{path}`"));
    }
    Ok(true)
}

fn text(path: &Path) -> Result<String, Doubt> {
    let text = path.to_str().map(str::to_owned);
    text.ok_or_else(|| "it opens a path that is no text".into())
}

fn there(path: impl AsRef<Path>) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// The program that the first line of a script names.
fn interpreter(script: &Path) -> Option<String> {
    let mut start = Vec::new();
    // A pipe or a device would wait for a writer.
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(script);
    file.ok()?.take(256).read_to_end(&mut start).ok()?;
    let line = start.strip_prefix(b"#!")?.split(|byte| *byte == b'\n');
    let line = String::from_utf8_lossy(line.into_iter().next()?).into_owned();
    line.split_whitespace().next().map(str::to_owned)
}
