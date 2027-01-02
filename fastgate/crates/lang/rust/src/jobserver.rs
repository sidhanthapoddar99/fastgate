//! How Cargo gets the tokens of a build whose jobs can change: a jobserver on a named pipe.
//!
//! Cargo and its compilers take a jobserver's pipe only as a descriptor that is already open. Older
//! versions of make refuse to start when they are told a path. So fastgate's own program opens the
//! pipe and becomes Cargo. It starts after the target's own `wrap`, which may close descriptors or
//! change variables, and it names the pipe only when it has it open: a compiler warns of a jobserver
//! that it cannot reach. Whatever goes wrong with it, Cargo starts with the job count it was to
//! start with.

pub mod exec;

use crate::jobs::JOBS;
use fastgate_run::process::Opening;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, ExitCode};

/// The word that makes fastgate's own program open the pipe. The pipe, the jobs that the build starts
/// with and the command come after it.
const COMMAND: &str = "__fastgate-jobs";
/// Whether this platform supports the jobserver pipes.
pub const AVAILABLE: bool = cfg!(target_os = "linux");
/// Cargo reads its own variable before make's, and gives it to its compilers and build scripts alone.
const FLAGS: [&str; 3] = ["CARGO_MAKEFLAGS", "MAKEFLAGS", "MFLAGS"];

/// What starts right before a Cargo call of `start` jobs and gives it the tokens in `pipe`. `None`
/// when that cannot be written as words, and the call then keeps its jobs.
pub(crate) fn opening(pipe: &Path, start: u32) -> Option<Opening> {
    let own = fastgate_base::own_program::startable().ok()?;
    let [own, pipe] = [own.to_str()?, pipe.to_str()?].map(str::to_owned);
    Some(Opening {
        words: vec![own, COMMAND.to_owned(), pipe, start.to_string()],
        sets: &[JOBS],
    })
}

/// Turns this process into the Cargo call of a growing build, when it was started for one.
pub fn stand_in_for_cargo() -> Option<ExitCode> {
    let mut words = std::env::args_os().skip(1);
    let name = words.next()?;
    let mut command = if name == exec::COMMAND {
        let Some(command) = exec::prepare(&mut words) else {
            eprintln!("fastgate: the command could not open its jobserver");
            return Some(ExitCode::from(3));
        };
        command
    } else if name == COMMAND {
        let (Some(pipe), Some(start), Some(program)) = (words.next(), words.next(), words.next())
        else {
            return Some(ExitCode::FAILURE);
        };
        let mut cargo = Command::new(program);
        let env = variables(start, |name| std::env::var_os(name), || open(pipe.as_ref()));
        cargo.args(words).envs(env);
        cargo
    } else {
        return None;
    };
    let why = crate::toolchain::become_it(&mut command);
    eprintln!(
        "fastgate: `{}` could not start: {why}",
        command.get_program().to_string_lossy()
    );
    // As a shell says it.
    Some(ExitCode::from(127))
}

/// The variables that give Cargo `start` jobs and the pipe that `open` opens. A job count or a
/// jobserver that is `set` already is the project's or its `wrap`'s own, so it stays, and the build
/// keeps its jobs.
fn variables(
    start: OsString,
    set: impl Fn(&str) -> Option<OsString>,
    open: impl FnOnce() -> Option<(i32, i32)>,
) -> Vec<(&'static str, OsString)> {
    if set(JOBS).is_some() {
        return Vec::new();
    }
    let mut env = vec![(JOBS, start)];
    let [cargo, make, old] = FLAGS.map(|name| set(name).map(OsString::into_string).transpose());
    // Nobody can tell what is in one that is not text.
    let (Ok(cargo), Ok(make), Ok(old)) = (cargo, make, old) else {
        return env;
    };
    let cargo = cargo.unwrap_or_default();
    let known = [Some(&cargo), make.as_ref(), old.as_ref()];
    if !known.into_iter().flatten().any(|flags| sets_jobs(flags))
        && let Some(pipe) = open()
    {
        env.push((FLAGS[0], with_pipe(&cargo, pipe).into()));
    }
    env
}

/// Whether a Cargo call that starts with `env` takes the tokens of its build's pipe.
pub(crate) fn takes_tokens(env: &BTreeMap<String, String>) -> bool {
    let sets = |name| env.get(name).is_some_and(|flags| sets_jobs(flags));
    AVAILABLE && !FLAGS.into_iter().any(sets)
}

/// Cargo reads the same flags even when fastgate provides no pipe of its own.
pub(crate) fn inherited() -> bool {
    FLAGS.into_iter().any(|name| {
        std::env::var_os(name).is_some_and(|flags| flags.to_str().is_none_or(sets_jobs))
    })
}

/// The place in make's `flags` of the word `--`, after which come variables and no options.
fn options_end(flags: &str) -> usize {
    let is_word = |(at, dashes): &(usize, &str)| {
        let before = flags[..*at].chars().next_back();
        let after = flags[at + dashes.len()..].chars().next();
        [before, after]
            .into_iter()
            .flatten()
            .all(char::is_whitespace)
    };
    let end = flags.match_indices("--").find(is_word);
    end.map_or(flags.len(), |(at, _)| at)
}

/// Whether make's `flags` hold a job count or a jobserver.
fn sets_jobs(flags: &str) -> bool {
    let options = flags[..options_end(flags)].split_whitespace();
    options.enumerate().any(|(at, word)| {
        let letters = match word.strip_prefix('-') {
            Some(long) if long.starts_with('-') => return long.starts_with("-job"),
            Some(letters) => letters,
            // The first word can be letters without a dash.
            None if at == 0 && !word.contains('=') => word,
            None => return false,
        };
        // After each of these letters comes its value.
        let mut letters = letters.chars().take_while(|c| !"CEIOWflo".contains(*c));
        letters.any(|letter| letter == 'j')
    })
}

/// Advertise the read and return descriptors to old and new jobserver clients.
fn with_pipe(flags: &str, (read, write): (i32, i32)) -> String {
    let (options, variables) = flags.split_at(options_end(flags));
    let own = format!("-j --jobserver-fds={read},{write} --jobserver-auth={read},{write}");
    let parts = [options.trim_end(), &own, variables];
    let parts = parts.into_iter().filter(|part| !part.is_empty());
    parts.collect::<Vec<_>>().join(" ")
}

/// The child never keeps a writer for its own input. If the owner
/// disappears the tool sees EOF instead of waiting forever.
#[cfg(target_os = "linux")]
fn open(path: &Path) -> Option<(i32, i32)> {
    use rustix::fs::{FileType, Mode, OFlags, fcntl_setfl, fstat};
    use std::os::fd::IntoRawFd as _;
    let one = |path: &Path, side| {
        let fd = rustix::fs::open(
            path,
            side | OFlags::NONBLOCK | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .ok()?;
        if FileType::from_raw_mode(fstat(&fd).ok()?.st_mode) != FileType::Fifo {
            return None;
        }
        fcntl_setfl(&fd, OFlags::empty()).ok()?;
        Some(fd)
    };
    let read = one(path, OFlags::RDONLY)?;
    let write = one(&path.with_extension("back"), OFlags::WRONLY)?;
    Some((read.into_raw_fd(), write.into_raw_fd()))
}

/// Elsewhere no build has a pipe.
#[cfg(not(target_os = "linux"))]
fn open(_path: &Path) -> Option<(i32, i32)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_count_is_found_in_all_ways_that_make_writes_it() {
        for flags in [
            "j",
            "kj4",
            "-j",
            "-j4",
            "-j 4",
            "-kj4",
            "k -j4 -- A=b",
            "-I x -j2",
            "--jobs=4",
            "w --jobserver-auth=3,4",
            " -j --jobserver-fds=3,4",
            "--jobserver-auth=fifo:/x",
        ] {
            assert!(sets_jobs(flags), "{flags}");
        }
        for flags in [
            "",
            "k",
            "-k",
            "w --no-print-directory",
            "-Ijobs",
            "-fj",
            "-kC j",
            "j=1",
            "k -- X=-j4 -j4",
            "-- -j4",
            "k\t--\t-j4",
            "k --\n-j4",
        ] {
            assert!(!sets_jobs(flags), "{flags}");
        }
    }

    /// What Cargo gets beside the variables that are `set`, when the pipe opens as descriptor 5.
    fn given(set: &[(&str, &str)]) -> Vec<(&'static str, String)> {
        let set = |name: &str| {
            let found = set.iter().find(|(own, _)| *own == name);
            found.map(|(_, value)| (*value).into())
        };
        let env = variables("2".into(), set, || Some((5, 6))).into_iter();
        env.map(|(name, value)| (name, value.into_string().unwrap()))
            .collect()
    }

    const OWN: &str = "-j --jobserver-fds=5,6 --jobserver-auth=5,6";

    #[test]
    fn cargo_gets_the_start_count_and_the_pipe_beside_other_flags() {
        for (flags, told) in [
            ("", OWN.to_owned()),
            ("-k", format!("-k {OWN}")),
            ("k -- A=x\\ \\ y", format!("k {OWN} -- A=x\\ \\ y")),
            ("-- A=b", format!("{OWN} -- A=b")),
            ("k\t--\tA=b", format!("k {OWN} --\tA=b")),
            ("k\n-- A=b", format!("k {OWN} -- A=b")),
            ("--\tA=b", format!("{OWN} --\tA=b")),
            ("k\t--", format!("k {OWN} --")),
            ("--", format!("{OWN} --")),
            ("--no-silent", format!("--no-silent {OWN}")),
        ] {
            let env = given(&[(FLAGS[0], flags), ("MAKEFLAGS", "w")]);
            assert_eq!(env, [(JOBS, "2".to_owned()), (FLAGS[0], told)]);
        }
    }

    /// Also a count that is the same as the start is the `wrap`'s own.
    #[test]
    fn a_job_count_or_a_jobserver_that_is_there_wins() {
        assert_eq!(given(&[(JOBS, "2")]), []);
        for name in FLAGS {
            for flags in ["-j2", "-j --jobserver-auth=3,4"] {
                assert_eq!(given(&[(name, flags)]), [(JOBS, "2".to_owned())]);
            }
        }
    }

    /// A build that starts narrow can count on its tokens only when [`variables`] names them.
    #[test]
    fn a_call_takes_tokens_when_no_job_count_is_there() {
        for (name, flags) in [("MAKEFLAGS", "-k"), ("OTHER", "-j2"), (FLAGS[0], "-j2")] {
            let named = given(&[(name, flags)]).len() > 1;
            let env = [(name.to_owned(), flags.to_owned())].into();
            assert_eq!(takes_tokens(&env), named && cfg!(target_os = "linux"));
        }
    }

    #[test]
    fn a_pipe_that_does_not_open_leaves_the_start_count() {
        let dir = tempfile::tempdir().expect("a folder");
        let file = dir.path().join("file");
        std::fs::write(&file, "").expect("a file");
        for path in [dir.path().join("none"), file] {
            let env = variables("2".into(), |_| None, || open(&path));
            assert_eq!(env, [(JOBS, "2".into())]);
        }
    }
}
