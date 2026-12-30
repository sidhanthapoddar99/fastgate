//! Puts a release in the place of the program installed. Everything is made and checked in a
//! private folder beside it, so the last step is a rename and an error leaves the program whole.

use crate::fetch;
use crate::find::Release;
use crate::source::Source;
use fastgate_base::fs::{atomic, erase};
use fastgate_diag::{Diagnostic, codes::cli as code};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// The folder an update works in, beside the program.
const WORK: &str = ".fastgate-update";
/// The start of a replaced program's name, where the system holds a running program's file.
const OLD: &str = ".fastgate-old-";
/// A folder older than this was left by an update that was killed.
const STALE: Duration = Duration::from_secs(60 * 60);
const PROGRAM: &str = if cfg!(windows) {
    "fastgate.exe"
} else {
    "fastgate"
};

/// Downloads, checks, unpacks and starts the release once, then puts it in the place of
/// `program`. `ready` is asked before the download and again right before the change. On any
/// error `program` is as it was.
pub fn install(
    source: &Source,
    release: &Release,
    program: &Path,
    progress: bool,
    ready: &dyn Fn() -> Result<(), Box<Diagnostic>>,
) -> fastgate_diag::Result<()> {
    ready()?;
    // A link to the program stays a link; the file it leads to is replaced.
    let program = fastgate_base::path::canonical(program)
        .map_err(|e| not_placed(format!("{} could not be found: {e}", program.display())))?;
    if let Some(manager) = crate::manager::Manager::of(&program) {
        return Err(not_placed(manager.refusal(&program)));
    }
    let dir = program
        .parent()
        .ok_or_else(|| not_placed(format!("{} is in no folder", program.display())))?;
    let work = Work::open(dir)?;
    // Only the update that holds the folder sweeps, so it never takes another one's way back.
    let aside = cfg!(windows).then(|| {
        sweep(dir);
        aside_path(dir)
    });
    let archive = work.0.join(&release.archive);
    fetch::download(source, &release.url, &archive, progress)?;
    check_sum(&archive, release)?;
    let new = unpack(&archive, &work.0)?;
    check_version(&new, release)?;
    ready()?;
    swap(&new, &program, aside.as_deref())
        .map_err(|e| not_placed(format!("{} could not be replaced: {e}", program.display())))?;
    // The new program is in place whatever this flush says.
    drop(atomic::flush_dir(dir));
    Ok(())
}

/// The folder an update works in, gone when the update ends.
struct Work(PathBuf);

impl Work {
    fn open(dir: &Path) -> fastgate_diag::Result<Self> {
        let path = dir.join(WORK);
        let refused =
            |e: io::Error| not_placed(format!("{} cannot be written to: {e}", dir.display()));
        match make(&path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            made => return made.map(|()| Self(path)).map_err(refused),
        }
        let since = path.symlink_metadata().and_then(|m| m.modified());
        let old = since.is_ok_and(|at| at.elapsed().is_ok_and(|age| age >= STALE));
        if !old {
            return Err(not_placed(format!(
                "another update is running: it works in {}. One that was killed leaves the \
                 folder, and an update an hour later clears it",
                path.display()
            )));
        }
        erase::whole(&path).map_err(refused)?;
        make(&path).map(|()| Self(path)).map_err(refused)
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        drop(erase::whole(&self.0));
    }
}

fn make(path: &Path) -> io::Result<()> {
    atomic::private_dir_builder().create(path)
}

/// Removes old programs earlier updates put aside beside this one on Windows, when no update is
/// running in that folder. A file still held by a running process is left for a later start.
pub fn sweep_aside() {
    if !cfg!(windows) {
        return;
    }
    let Ok(own) = std::env::current_exe() else {
        return;
    };
    let exe = fastgate_base::path::canonical(&own).unwrap_or(own);
    if let Some(dir) = exe.parent() {
        sweep_if_idle(dir, Some(&exe));
    }
}

/// Picks a free `.fastgate-old-*` path in `dir` so a reused process ID never collides with a file
/// an earlier process still holds open.
fn aside_path(dir: &Path) -> PathBuf {
    let pid = std::process::id();
    let first = dir.join(format!("{OLD}{pid}.exe"));
    if first.symlink_metadata().is_err() {
        return first;
    }
    for n in 1u32.. {
        let candidate = dir.join(format!("{OLD}{pid}-{n}.exe"));
        if candidate.symlink_metadata().is_err() {
            return candidate;
        }
    }
    first
}

/// Removes `.fastgate-old-*` files in `dir` when no update work folder is present, skipping `keep`.
fn sweep_if_idle(dir: &Path, keep: Option<&Path>) {
    if dir.join(WORK).symlink_metadata().is_ok() {
        return;
    }
    sweep_except(dir, keep);
}

/// Removes the programs earlier updates put aside, where the system lets them go by now.
fn sweep(dir: &Path) {
    sweep_except(dir, None);
}

fn sweep_except(dir: &Path, keep: Option<&Path>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if keep.is_some_and(|own| own == path) {
            continue;
        }
        if entry.file_name().to_string_lossy().starts_with(OLD) {
            drop(std::fs::remove_file(path));
        }
    }
}

fn check_sum(archive: &Path, release: &Release) -> fastgate_diag::Result<()> {
    let mut hash = Sha256::new();
    File::open(archive)
        .and_then(|mut file| io::copy(&mut file, &mut Hashed(&mut hash)))
        .map_err(|e| unread(archive, &e))?;
    let have: [u8; 32] = hash.finalize().into();
    if have == release.sum {
        return Ok(());
    }
    let hex = fastgate_base::hex::encode;
    Err(mismatch(format!(
        "{} is not the file the release names: its SHA-256 is {}, not {}",
        release.archive,
        hex(have),
        hex(release.sum)
    )))
}

struct Hashed<'a>(&'a mut Sha256);

impl io::Write for Hashed<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The program out of the archive, ready to start and on disk.
fn unpack(archive: &Path, work: &Path) -> fastgate_diag::Result<PathBuf> {
    let mut tar = unpacker();
    tar.arg(archive).arg("-C").arg(work).arg(PROGRAM);
    let failed = |why: String| mismatch(format!("{} did not unpack: {why}", archive.display()));
    let done = fastgate_base::launch::output(&mut tar).map_err(|e| failed(e.to_string()))?;
    if !done.status.success() {
        let said = String::from_utf8_lossy(&done.stderr);
        return Err(failed(said.trim().to_owned()));
    }
    let new = work.join(PROGRAM);
    let meta = new.symlink_metadata().map_err(|e| unread(&new, &e))?;
    if !meta.is_file() {
        return Err(failed(format!("its {PROGRAM} is not a file")));
    }
    settle(&new).map_err(|e| unread(&new, &e))?;
    Ok(new)
}

/// `tar` up to the archive's name. Every supported Windows has its own, which reads a zip; another
/// `tar` first on PATH may not. `o` leaves the file to whoever updates, root included.
fn unpacker() -> Command {
    if !cfg!(windows) {
        let mut tar = Command::new("tar");
        tar.arg("-xozf");
        return tar;
    }
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let mut tar = Command::new(Path::new(&root).join("System32").join("tar.exe"));
    tar.arg("-xf");
    tar
}

/// Everyone may start the program, and its bytes are on disk before its name changes, so a power
/// cut leaves no empty program.
fn settle(new: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(new, std::fs::Permissions::from_mode(0o755))?;
    }
    // Windows flushes only a file open for writing. Unix starts no program that one holds open so.
    let file = File::options().read(true).write(cfg!(windows)).open(new)?;
    file.sync_all()
}

/// Starts the new program once, so one that does not run here is never put in place.
fn check_version(new: &Path, release: &Release) -> fastgate_diag::Result<()> {
    let said = answer(new)
        .map_err(|why| mismatch(format!("the new program does not start here: {why}")))?;
    if said != format!("fastgate {}", release.version) {
        let cause = format!("the release holds `{said}`, not {}", release.version);
        return Err(mismatch(cause));
    }
    Ok(())
}

/// What `program --version` prints, or why it did not answer.
pub(crate) fn answer(program: &Path) -> Result<String, String> {
    let done = fastgate_base::launch::output(Command::new(program).arg("--version"))
        .map_err(|e| e.to_string())?;
    if !done.status.success() {
        let why = String::from_utf8_lossy(&done.stderr);
        return Err(format!("{} {}", done.status, why.trim()));
    }
    Ok(String::from_utf8_lossy(&done.stdout).trim_end().to_owned())
}

/// Puts `new` in the place of `program`. `aside` is where the old program goes first on a system
/// that cannot write over one that runs; `new` is moved once inside its work folder first so a
/// locked new file fails before `program` is touched, and `aside` comes back when `new` cannot
/// take `program`'s place.
fn swap(new: &Path, program: &Path, aside: Option<&Path>) -> io::Result<()> {
    swap_with(new, program, aside, |from, to| {
        patient(HELD_FOR, || std::fs::rename(from, to))
    })
}

/// How long a move waits for a program that something else holds, such as a virus scanner that reads
/// it just after it was written or started.
const HELD_FOR: Duration = Duration::from_secs(5);

/// Windows' answer for a file that another process holds. No other system gives it for a move.
const HELD: i32 = 32;

/// Tries `step` again until `limit` has passed while the file is held. Any other error ends it.
fn patient(limit: Duration, mut step: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let start = Instant::now();
    loop {
        match step() {
            Err(error)
                if cfg!(any(windows, test))
                    && error.raw_os_error() == Some(HELD)
                    && start.elapsed() < limit =>
            {
                std::thread::sleep(Duration::from_millis(100));
            }
            done => return done,
        }
    }
}

fn swap_with(
    new: &Path,
    program: &Path,
    aside: Option<&Path>,
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let Some(aside) = aside else {
        return rename(new, program);
    };
    let staged = new.with_file_name(format!(".fastgate-staged-{}", std::process::id()));
    rename(new, &staged)?;
    if let Err(error) = rename(program, aside) {
        drop(rename(&staged, new));
        return Err(error);
    }
    rename(&staged, program).map_err(|error| {
        drop(rename(&staged, new));
        match rename(aside, program) {
            Ok(()) => error,
            Err(back) => io::Error::other(format!(
                "{error}; the old program is at {}, because it could not be put back: {back}",
                aside.display()
            )),
        }
    })
}

fn unread(path: &Path, error: &io::Error) -> Box<Diagnostic> {
    not_placed(format!("{} could not be used: {error}", path.display()))
}

fn mismatch(cause: String) -> Box<Diagnostic> {
    Diagnostic::error(&code::UPDATE_MISMATCH, cause).boxed()
}

pub(crate) fn not_placed(cause: String) -> Box<Diagnostic> {
    Diagnostic::error(&code::UPDATE_NOT_PLACED, cause).boxed()
}

#[cfg(test)]
mod swap_tests;
#[cfg(all(test, unix))]
mod tests;
