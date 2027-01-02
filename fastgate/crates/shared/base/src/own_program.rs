//! This program's own file: where it is, whether another file took its place since this process
//! started, how to start the program at that place in this process's stead, and how to start this
//! very program again although its file is gone. An install puts a new program in place with a
//! rename, and a build relinks it, so a process that runs for long, such as a run or the live
//! view, can outlive its file.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The words Linux adds to the name of a running program whose file was removed or replaced.
const GONE: &str = " (deleted)";

/// Where this program's file is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Own {
    /// The program's place: the path the system gives for it, without the words Linux adds once
    /// its file is gone.
    pub path: PathBuf,
    /// The file that runs is no longer at `path`: another file may be there now, or none.
    pub replaced: bool,
}

/// Where this program's file is, and whether it was replaced since this process started.
pub fn own() -> io::Result<Own> {
    std::env::current_exe().map(|read| placed(read, cfg!(target_os = "linux")))
}

/// A path that starts the file this process runs, here or in a program this one hands it to,
/// such as a launcher or a build tool. An install or a build may put another file at the
/// program's place, or none, while a run goes on. Linux then reaches this process's own file at
/// `/proc/<pid>/exe` for as long as this process lives; the place stays the path while it holds
/// the file, so the process keeps its usual name. Elsewhere the place is all there is.
pub fn startable() -> io::Result<PathBuf> {
    let own = own()?;
    Ok(if own.replaced {
        PathBuf::from(format!("/proc/{}/exe", std::process::id()))
    } else {
        own.path
    })
}

/// Whether a command whose program is `program` starts this very program, by the path it was given.
pub fn runs_as(program: &std::ffi::OsStr) -> bool {
    own().is_ok_and(|own| own.path == program)
}

/// Whether process `pid` runs this very program, and no other that has it as its guest. Reading the
/// file of a program that lies on a disk that hangs can hang too.
#[cfg(target_os = "linux")]
pub fn runs_in(pid: u32) -> bool {
    let file = |link: String| crate::fs::file::id_following(link.as_ref()).ok();
    let runs = file(format!("/proc/{pid}/exe"));
    runs.is_some() && runs == file("/proc/self/exe".into())
}

/// `read` as the system gave it. `marks`: the system names a gone file `<path> (deleted)`, as Linux
/// does. A file whose real name ends in those words keeps them, so they are dropped only when no
/// file has the name as read.
fn placed(read: PathBuf, marks: bool) -> Own {
    let plain = read
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(GONE))
        .filter(|name| marks && !name.is_empty())
        .map(|name| read.with_file_name(name));
    match plain {
        Some(path)
            if std::fs::symlink_metadata(&read).is_err_and(|e| crate::fs::file::is_absent(&e)) =>
        {
            Own {
                path,
                replaced: true,
            }
        }
        _ => Own {
            path: read,
            replaced: false,
        },
    }
}

/// What changes when another file takes a path's place or the file there is written: its device,
/// its inode and the time of its last change. One `stat`, following a link as starting the
/// program does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Stamp {
    id: crate::fs::file::FileId,
    changed: (i64, i64),
}

/// The stamp of the file at `path`.
#[cfg(unix)]
pub fn stamp(path: &Path) -> io::Result<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path)?;
    Ok(Stamp {
        id: crate::fs::file::id_from_metadata(&meta),
        changed: (meta.ctime(), meta.ctime_nsec()),
    })
}

/// The stamp of the file at `path`.
#[cfg(windows)]
pub fn stamp(path: &Path) -> io::Result<Stamp> {
    let id = crate::fs::file::id_following(path)?;
    let written = std::fs::metadata(path)?.modified()?;
    let changed = crate::time::unix(written).unwrap_or_default();
    Ok(Stamp { id, changed })
}

/// Whether this system can start another program in this process's stead, keeping its terminal.
pub const RESTARTS: bool = cfg!(unix);

/// The command that starts `program` with this process's arguments but `without`, a flag that the
/// other version of the program may not know. It inherits the working folder, the environment and
/// the standard streams; on Unix it keeps the name it was started by.
pub fn again(program: &Path, without: &str) -> Command {
    let mut args = std::env::args_os();
    let first = args.next();
    let mut command = Command::new(program);
    command.args(args.filter(|arg| arg != without));
    named(&mut command, first);
    command
}

#[cfg(unix)]
fn named(command: &mut Command, first: Option<OsString>) {
    use std::os::unix::process::CommandExt;
    if let Some(first) = first {
        command.arg0(first);
    }
}

#[cfg(not(unix))]
fn named(_: &mut Command, _: Option<OsString>) {}

/// Starts `command` in this process's stead. It returns only when that could not be done, with
/// why; a system that cannot do it at all says so.
pub fn restart(command: &mut Command) -> io::Error {
    #[cfg(unix)]
    {
        crate::launch::replace(command)
    }
    #[cfg(not(unix))]
    {
        let _ = command;
        io::Error::new(
            io::ErrorKind::Unsupported,
            "this system cannot start another program in this one's stead",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gone_file_s_words_are_dropped_and_say_it_was_replaced() {
        let dir = tempfile::tempdir().expect("a folder");
        let read = dir.path().join("fastgate (deleted)");
        let own = placed(read.clone(), true);
        assert_eq!(own.path, dir.path().join("fastgate"));
        assert!(own.replaced);
        assert_eq!(placed(read.clone(), false).path, read, "only where marked");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_process_of_this_program_runs_it() {
        assert!(runs_in(std::process::id()));
        // It says that it runs, so its own program is in place.
        let mut shell = Command::new("sh");
        let piped = std::process::Stdio::piped;
        let shell = shell.args(["-c", "echo up; read _"]).stdin(piped());
        let mut other = crate::launch::spawn(shell.stdout(piped())).expect("a shell");
        let mut said = [0; 1];
        std::io::Read::read_exact(other.stdout.as_mut().expect("its output"), &mut said)
            .expect("it runs");
        assert!(!runs_in(other.id()));
        drop(other.stdin.take());
        other.wait().expect("the shell's end");
        assert!(!runs_in(other.id()), "nothing is there any more");
    }

    #[test]
    fn a_file_named_with_the_words_keeps_them() {
        let dir = tempfile::tempdir().expect("a folder");
        let read = dir.path().join("fastgate (deleted)");
        std::fs::write(&read, "").expect("a file");
        let own = placed(read.clone(), true);
        assert_eq!(own.path, read);
        assert!(!own.replaced);
    }

    #[test]
    fn a_plain_path_is_as_read() {
        let read = PathBuf::from("/nowhere/fastgate");
        let own = placed(read.clone(), true);
        assert_eq!((own.path, own.replaced), (read, false));
        let words = PathBuf::from("/nowhere/ (deleted)");
        assert_eq!(placed(words.clone(), true).path, words, "no name before");
    }

    #[test]
    fn a_stamp_changes_when_another_file_takes_the_place() {
        let dir = tempfile::tempdir().expect("a folder");
        let (place, new) = (dir.path().join("fastgate"), dir.path().join("new"));
        std::fs::write(&place, "old").expect("a file");
        let before = stamp(&place).expect("a stamp");
        assert_eq!(stamp(&place).expect("a stamp"), before, "the same file");
        std::fs::write(&new, "new").expect("a file");
        std::fs::rename(&new, &place).expect("in place");
        assert_ne!(stamp(&place).expect("a stamp"), before);
    }

    /// Set in a copy of this test program that removes its own file and then starts itself.
    #[cfg(target_os = "linux")]
    const GONE_COPY: &str = "FG_OWN_PROGRAM_GONE_COPY";

    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_whose_file_was_replaced_still_starts_itself() {
        let name = "own_program::tests::a_program_whose_file_was_replaced_still_starts_itself";
        if std::env::var_os(GONE_COPY).is_some() {
            let own = std::env::current_exe().expect("this program");
            std::fs::remove_file(&own).expect("remove this program's file");
            let path = startable().expect("a path that starts this program");
            let started = Command::new(&path)
                .args(["--list", "--exact", name])
                .output();
            let started = started.unwrap_or_else(|why| panic!("start {}: {why}", path.display()));
            assert!(started.status.success(), "{started:?}");
            return;
        }
        let dir = tempfile::tempdir().expect("a folder");
        let copy = dir.path().join("fastgate");
        // `cp` writes the program, not this process: a child that another test starts during the
        // write would hold the file open, and starting it would fail with "text file busy".
        let copied = Command::new("cp")
            .arg(std::env::current_exe().expect("this program"))
            .arg(&copy)
            .status()
            .expect("run cp");
        assert!(copied.success(), "{copied}");
        let ran = Command::new(&copy)
            .args(["--exact", name, "--nocapture"])
            .env(GONE_COPY, "1")
            .output()
            .expect("run the copy");
        let text = String::from_utf8_lossy(&ran.stdout);
        assert!(
            ran.status.success(),
            "{text}{}",
            String::from_utf8_lossy(&ran.stderr)
        );
        assert!(text.contains("1 passed"), "the copy ran the test: {text}");
    }

    #[test]
    fn again_starts_the_program_with_this_process_s_arguments() {
        let command = again(Path::new("/opt/fastgate"), "--no-such-flag");
        assert_eq!(command.get_program(), "/opt/fastgate");
        let given: Vec<_> = std::env::args_os().skip(1).collect();
        let args =
            |command: &Command| -> Vec<_> { command.get_args().map(ToOwned::to_owned).collect() };
        assert_eq!(args(&command), given);
        // The test runner gives this process at least one argument, which can be left out.
        if let Some(out) = given.first().and_then(|arg| arg.to_str()) {
            let rest: Vec<_> = given.iter().filter(|arg| *arg != out).cloned().collect();
            assert_eq!(args(&again(Path::new("/opt/fastgate"), out)), rest);
        }
        assert_eq!(command.get_current_dir(), None, "this process's folder");
    }
}
