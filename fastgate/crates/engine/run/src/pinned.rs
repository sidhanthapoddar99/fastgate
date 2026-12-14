//! Programs that fastgate brings itself: one pinned version of each, fetched once into
//! `tools/<name>/<version>/` of its home and checked against a hash in the code. Nothing here knows
//! what a tool is for.
//!
//! A fetch never blocks a run for long and never fails one. When it did not work, the folder keeps
//! `<version>.missed` with the reason, and for a day no run tries again.

use fastgate_base::executable::is_executable;
use fastgate_base::fs::{atomic, flock};
use fastgate_base::{hex, launch};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// How long a fetch that failed keeps the next one away.
const AGAIN_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// The longest one download may take, and the longest another run waits for it.
const LIMIT: Duration = Duration::from_secs(30);
/// How the name of a folder starts that a fetch works in.
const WORK: &str = ".fetch-";
const POLL: Duration = Duration::from_millis(50);
/// More than any pinned file has. A server that sends more is stopped.
const MOST_BYTES: u64 = 64 << 20;

/// One pinned version of a program.
#[derive(Debug)]
pub struct Tool {
    pub name: &'static str,
    pub version: &'static str,
    pub files: &'static [Archive],
}

/// The file that holds the tool for one kind of machine.
#[derive(Debug)]
pub struct Archive {
    /// As [`std::env::consts::OS`] names the system.
    pub os: &'static str,
    /// As [`std::env::consts::ARCH`] names the processors it runs on.
    pub arch: &'static [&'static str],
    pub url: &'static str,
    /// The SHA-256 of the whole file. Nothing of a file with another one is ever unpacked.
    pub sha256: &'static str,
    /// The file name of the program in the archive.
    pub program: &'static str,
}

/// What there is of a tool.
#[derive(Debug, PartialEq, Eq)]
pub enum Found {
    Ready(PathBuf),
    /// This call fetched it.
    Fetched(PathBuf),
    /// There is none. The reason is given once, by the call that tried.
    Missing(Option<String>),
}

impl Tool {
    /// The file for this machine, or `None` when the tool has none for it.
    pub fn here(&self) -> Option<&'static Archive> {
        use std::env::consts::{ARCH, OS};
        let mut files = self.files.iter();
        files.find(|file| file.os == OS && file.arch.contains(&ARCH))
    }

    /// The program in the home's folder `tools`, fetched when it is not there yet.
    pub fn get(&self, tools: &Path) -> Found {
        let Some(archive) = self.here() else {
            return Found::Missing(None);
        };
        let all = tools.join(self.name);
        let place = Place {
            tool: self,
            archive,
            program: all.join(self.version).join(archive.program),
            missed: all.join(format!("{}.missed", self.version)),
            all,
        };
        if is_executable(&place.program) {
            return Found::Ready(place.program);
        }
        if place.missed_lately() {
            return Found::Missing(None);
        }
        place.fetch_once().unwrap_or_else(|why| {
            // A home that cannot be written keeps no note either, so there each run says it.
            let _ = atomic::write_unflushed(&place.missed, why.as_bytes());
            Found::Missing(Some(why))
        })
    }
}

/// Where one tool lies.
struct Place<'a> {
    tool: &'a Tool,
    archive: &'static Archive,
    all: PathBuf,
    program: PathBuf,
    missed: PathBuf,
}

impl Place<'_> {
    fn missed_lately(&self) -> bool {
        let at = fs::metadata(&self.missed).and_then(|meta| meta.modified());
        at.is_ok_and(|at| at.elapsed().is_ok_and(|age| age < AGAIN_AFTER))
    }

    /// Fetches the tool, unless another run does. That one is waited for.
    fn fetch_once(&self) -> Result<Found, String> {
        let failed = |why: io::Error| format!("{}: {why}", self.all.display());
        fs::create_dir_all(&self.all).map_err(failed)?;
        let file = flock::open_lock_file(&self.all.join("lock")).map_err(failed)?;
        let Some(_lock) = waited(file).map_err(failed)? else {
            return Ok(Found::Missing(None));
        };
        if is_executable(&self.program) {
            return Ok(Found::Ready(self.program.clone()));
        }
        if self.missed_lately() {
            return Ok(Found::Missing(None));
        }
        self.fetch()?;
        Ok(Found::Fetched(self.program.clone()))
    }

    /// Removes what a fetch that was killed left. The caller holds the lock, so none is going on.
    fn clear(&self) {
        let entries = fs::read_dir(&self.all).into_iter().flatten().flatten();
        let left = entries.filter(|entry| entry.file_name().to_string_lossy().starts_with(WORK));
        for entry in left {
            let _ = fs::remove_dir_all(entry.path());
        }
    }

    /// Downloads, checks and unpacks in a folder of its own, and puts the result in place by one
    /// rename, so no run ever sees a part of it.
    fn fetch(&self) -> Result<(), String> {
        let failed = |why: io::Error| format!("{}: {why}", self.all.display());
        self.clear();
        let work = tempfile::Builder::new()
            .prefix(WORK)
            .tempdir_in(&self.all)
            .map_err(failed)?;
        let (packed, unpacked) = (work.path().join("archive"), work.path().join("unpacked"));
        download(self.archive.url, &packed)?;
        let sum = hex::encode(Sha256::digest(fs::read(&packed).map_err(failed)?));
        if sum != self.archive.sha256 {
            return Err(format!(
                "{} has the SHA-256 {sum}, and fastgate knows {}, so it was deleted",
                self.archive.url, self.archive.sha256
            ));
        }
        fs::create_dir(&unpacked).map_err(failed)?;
        let (from, to) = (packed.as_os_str(), unpacked.as_os_str());
        run("tar", &["-xf".as_ref(), from, "-C".as_ref(), to])?;
        let name = self.archive.program;
        let program = find(&unpacked, name).map_err(failed)?;
        let program = program.ok_or_else(|| format!("{} holds no {name}", self.archive.url))?;
        // One that cannot start here, as on a system older than it needs, is as good as none.
        run(&program, &["--version".as_ref()])?;
        let ready = work.path().join("ready");
        fs::create_dir(&ready).map_err(failed)?;
        fs::rename(&program, ready.join(name)).map_err(failed)?;
        let place = self.all.join(self.tool.version);
        // What an older fastgate or a person left there holds no program.
        let _ = fs::remove_dir_all(&place);
        fs::rename(&ready, &place).map_err(failed)?;
        let _ = fs::remove_file(&self.missed);
        Ok(())
    }
}

/// The lock on `file`, or `None` when another run kept it for the whole limit.
fn waited(file: File) -> io::Result<Option<flock::FileLock>> {
    let until = Instant::now() + LIMIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(flock::FileLock::from_locked(file))),
            Err(TryLockError::Error(why)) => return Err(why),
            Err(TryLockError::WouldBlock) if Instant::now() >= until => return Ok(None),
            Err(TryLockError::WouldBlock) => std::thread::sleep(POLL),
        }
    }
}

fn download(url: &str, to: &Path) -> Result<(), String> {
    let (limit, most) = (LIMIT.as_secs().to_string(), MOST_BYTES.to_string());
    let words = [
        "-fsSL",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "5",
        "--max-time",
        &limit,
        "--max-filesize",
        &most,
        "-o",
    ];
    let mut words: Vec<&OsStr> = words.map(OsStr::new).into();
    words.extend([to.as_os_str(), "--".as_ref(), url.as_ref()]);
    run("curl", &words)
}

/// Runs a helper to its end. Its first line says why it failed.
fn run(program: impl AsRef<OsStr>, words: &[&OsStr]) -> Result<(), String> {
    let program = program.as_ref();
    let name = Path::new(program).file_name().unwrap_or(program).display();
    let mut command = Command::new(system(program));
    let ended = launch::output(command.args(words)).map_err(|why| format!("{name}: {why}"))?;
    if ended.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&ended.stderr);
    let said = said.lines().next().unwrap_or("it gave no reason");
    Err(format!("{name} failed ({}): {said}", ended.status))
}

/// On Windows the system's own `curl` and `tar`, because another `tar` first on `PATH` may not
/// read a `.zip`.
fn system(program: &OsStr) -> PathBuf {
    let root = std::env::var_os("SystemRoot").filter(|_| std::env::consts::OS == "windows");
    match root {
        Some(root) if Path::new(program).is_relative() => Path::new(&root)
            .join("System32")
            .join(program)
            .with_extension("exe"),
        _ => program.into(),
    }
}

/// The file `name` in `dir` or a folder below it.
fn find(dir: &Path, name: &str) -> io::Result<Option<PathBuf>> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let (path, kind) = (entry.path(), entry.file_type()?);
        if kind.is_file() && entry.file_name() == name {
            return Ok(Some(path));
        }
        if kind.is_dir()
            && let Some(found) = find(&path, name)?
        {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

#[cfg(all(test, unix))]
mod tests;
