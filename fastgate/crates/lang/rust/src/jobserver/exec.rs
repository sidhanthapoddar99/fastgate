//! Cargo and Make under the queue. The launcher may close descriptors, so fastgate
//! opens the pipes immediately before starting the original command.

use super::{FLAGS, JOBS, open, sets_jobs, with_pipe};
use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::Command;

pub(super) const COMMAND: &str = "__fastgate-queue-jobs";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Cargo,
    Make,
}

fn tool(program: &OsStr) -> Option<Tool> {
    match Path::new(program).file_name()?.to_str()? {
        "cargo" => Some(Tool::Cargo),
        "make" | "gmake" => Some(Tool::Make),
        _ => None,
    }
}

/// Follow only an explicit handoff. Never search later arguments for what
/// looks like a build tool. A shell, a task name or an unknown option stops us.
fn build(mut words: &[OsString]) -> Option<&[OsString]> {
    while let Some((program, args)) = words.split_first() {
        if program.as_encoded_bytes().starts_with(b"-") {
            return None;
        }
        let first = args.first().and_then(|a| a.to_str());
        words = match Path::new(program).file_name()?.to_str()? {
            "mise" if matches!(first, Some("exec" | "x")) && args.get(1)? == "--" => &args[2..],
            "env" => environment(args)?,
            "nice" if first == Some("-n") => {
                args.get(1)?.to_str()?.parse::<i32>().ok()?;
                after_options(&args[2..])
            }
            "nice" | "time" | "nohup" => after_options(args),
            _ => return Some(words),
        };
    }
    None
}

fn after_options(args: &[OsString]) -> &[OsString] {
    if args.first().is_some_and(|s| s == "--") {
        &args[1..]
    } else {
        args
    }
}

/// Plain assignments and a change of directory preserve both descriptors and
/// flags. Leave an environment reset, a split command or a job override alone.
fn environment(mut args: &[OsString]) -> Option<&[OsString]> {
    if args.first()? == "-C" {
        args = args.get(2..)?;
    }
    args = after_options(args);
    while let Some((word, rest)) = args.split_first() {
        let Some((key, _)) = word.to_str()?.split_once('=') else {
            break;
        };
        if key.is_empty()
            || key.starts_with('-')
            || FLAGS.contains(&key)
            || matches!(key, JOBS | "GNUMAKEFLAGS")
        {
            return None;
        }
        args = rest;
    }
    Some(args)
}

/// The tool may already have a job limit or be part of somebody else's jobserver.
fn eligible(argv: &[OsString], set: impl Fn(&str) -> Option<OsString>) -> bool {
    let Some(argv) = build(argv) else {
        return false;
    };
    let Some(tool) = argv.first().and_then(|name| tool(name)) else {
        return false;
    };
    if tool == Tool::Cargo && set(JOBS).is_some() {
        return false;
    }
    for arg in argv.iter().skip(1).take_while(|word| *word != "--") {
        let Some(arg) = arg.to_str() else {
            return false;
        };
        if (arg.starts_with('-') && sets_jobs(arg))
            || arg.contains("build.jobs")
            || ["MAKEFLAGS=", "MFLAGS=", "GNUMAKEFLAGS="]
                .into_iter()
                .any(|key| arg.starts_with(key))
        {
            return false;
        }
    }
    FLAGS
        .into_iter()
        .chain(["GNUMAKEFLAGS"])
        .all(|name| set(name).is_none_or(|s| s.to_str().is_some_and(|s| !sets_jobs(s))))
}

/// Whether this invocation can follow changes to the run's width.
pub fn follows(argv: &[OsString]) -> bool {
    super::AVAILABLE && eligible(argv, |name| std::env::var_os(name))
}

/// The launcher starts this program with the original command intact after the pipe.
pub fn opening(argv: &[OsString], pipe: &Path) -> Option<Vec<OsString>> {
    let own = fastgate_base::own_program::startable().ok()?;
    let mut words = vec![own.into_os_string(), COMMAND.into(), pipe.into()];
    words.extend_from_slice(argv);
    Some(words)
}

/// Never pass an unbounded `-j` if opening the pipe failed.
fn flags(
    tool: Tool,
    set: impl FnOnce(&str) -> Option<OsString>,
    open: impl FnOnce() -> Option<(i32, i32)>,
) -> Option<(&'static str, String)> {
    let name = match tool {
        Tool::Cargo => FLAGS[0],
        Tool::Make => FLAGS[1],
    };
    let flags = set(name).unwrap_or_default().into_string().ok()?;
    let pipe = open()?;
    Some((name, with_pipe(&flags, pipe)))
}

/// Pass the jobserver through Clippy's last launcher. If the pipe is gone, mask inherited
/// jobservers so Cargo keeps the start count already set in CARGO_BUILD_JOBS.
pub(crate) fn cargo_pipe(command: &mut Command, pipe: &Path) {
    let (key, value) = flags(Tool::Cargo, |name| std::env::var_os(name), || open(pipe))
        .unwrap_or_else(|| (FLAGS[0], String::new()));
    command.env(key, value);
}

pub(super) fn prepare(words: &mut impl Iterator<Item = OsString>) -> Option<Command> {
    let pipe = words.next()?;
    let argv: Vec<_> = words.collect();
    let (program, args) = argv.split_first()?;
    let (key, value) = flags(
        tool(build(&argv)?.first()?)?,
        |name| std::env::var_os(name),
        || open(pipe.as_ref()),
    )?;
    let mut cmd = Command::new(program);
    cmd.env(key, value).args(args);
    Some(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepts(args: &[&str], env: &[(&str, &str)]) -> bool {
        let argv: Vec<_> = args.iter().copied().map(OsString::from).collect();
        eligible(&argv, |name| {
            env.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(*v))
        })
    }

    #[test]
    fn transparent_wrappers_keep_the_jobserver_only_for_an_unlimited_build() {
        for words in [
            "mise exec -- cargo test",
            "/usr/bin/env X=1 nice -n 5 make",
            "nice -- mise x -- cargo check",
            "env -C build X=1 /bin/gmake",
            "time nohup make",
        ] {
            let argv: Vec<_> = words.split_whitespace().collect();
            assert!(accepts(&argv, &[]), "{words}");
            assert!(!accepts(&argv, &[("MAKEFLAGS", "-j2")]), "{words}");
        }
        for words in [
            "env X=1 sh -c make",
            "mise exec -- python cargo",
            "mise run cargo",
            "env -i cargo",
            "env -S make",
            "env MAKEFLAGS=-j1 make",
            "env CARGO_BUILD_JOBS=1 cargo",
            "env -C cargo python",
            "nice -n 5 make -j2",
            "mise exec -- cargo test --jobs=1",
            "sudo cargo",
        ] {
            assert!(
                !accepts(&words.split_whitespace().collect::<Vec<_>>(), &[]),
                "{words}"
            );
        }
    }

    #[test]
    fn only_builds_without_a_width_or_jobserver_can_follow() {
        for program in ["/tools/cargo", "make", "gmake"] {
            assert!(accepts(&[program], &[("MAKEFLAGS", "-k")]));
            for word in [
                "-j",
                "-j8",
                "-kj3",
                "--jobs",
                "--jobs=1",
                "--jobserver-auth=5,6",
            ] {
                assert!(!accepts(&[program, word], &[]), "{word}");
            }
            for name in FLAGS.into_iter().chain(["GNUMAKEFLAGS"]) {
                assert!(!accepts(&[program], &[(name, "w --jobserver-auth=3,4")]));
            }
        }
        assert!(!accepts(&["cargo", "build"], &[(JOBS, "1")]));
        assert!(!accepts(
            &["cargo", "--config", "build.jobs = 3", "check"],
            &[]
        ));
        assert!(accepts(&["cargo", "test", "--", "-j4"], &[]));
        assert!(accepts(&["make", "jobs"], &[(JOBS, "1")]));
        assert!(!accepts(&["sh", "-c", "make"], &[]));
        assert!(!accepts(&["cmake", "--build", "."], &[]));
    }

    #[test]
    fn make_and_cargo_read_their_own_flags_from_an_open_pipe_only() {
        for (program, name) in [("cargo", "CARGO_MAKEFLAGS"), ("make", "MAKEFLAGS")] {
            let tool = tool(OsStr::new(program)).unwrap();
            let set = |key: &str| (key == name).then(|| OsString::from("k -- V=a"));
            assert_eq!(flags(tool, set, || None), None);
            let (key, value) = flags(tool, set, || Some((5, 6))).unwrap();
            assert_eq!(key, name);
            assert!(value.starts_with("k -j "));
            assert!(value.ends_with("--jobserver-auth=5,6 -- V=a"), "{value}");
        }
    }
}
