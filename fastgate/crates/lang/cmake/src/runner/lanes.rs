//! Two calls of CTest at once under one producer, `fastgate __ctest-lanes`. The run's launcher
//! sees one process tree, which it retires whole, and gets the lines of both calls, each line
//! whole. Each call's exit status goes to a file of its own: its number, or `none` when a signal
//! ended it.

use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Mutex;

pub(crate) const LANES: &str = "__ctest-lanes";

/// What a call's exit file holds when a signal ended it.
const NO_STATUS: &str = "none";

/// Does the work of this process when it was started to run calls of CTest, and gives its status.
pub(crate) fn stand_in() -> Option<ExitCode> {
    let mut words = std::env::args_os().skip(1);
    if words.next()? != LANES {
        return None;
    }
    let words: Option<Vec<String>> = words.map(OsString::into_string).map(Result::ok).collect();
    let ran = words
        .ok_or_else(|| "a word that is no text".to_owned())
        .and_then(|words| run(&words, &Mutex::new(std::io::stdout())));
    Some(ran.map_or_else(
        |why| {
            eprintln!("fastgate: the calls of CTest could not run: {why}");
            ExitCode::from(3)
        },
        |()| ExitCode::SUCCESS,
    ))
}

/// The words after [`LANES`] for `calls`: for each, its exit file, its count of words and them.
pub(super) fn words(calls: &[(&Path, &[String])]) -> Vec<String> {
    let mut words = Vec::new();
    for (exit, argv) in calls {
        words.extend([exit.display().to_string(), argv.len().to_string()]);
        words.extend(argv.iter().cloned());
    }
    words
}

/// The status a call's exit file holds. `None` when it holds none, or no file is there.
pub(super) fn status(text: &str) -> Option<i32> {
    text.trim().parse().ok()
}

fn calls(words: &[String]) -> Result<Vec<(PathBuf, &[String])>, String> {
    let mut calls = Vec::new();
    let mut rest = words;
    while let [exit, count, more @ ..] = rest {
        let count: usize = count
            .parse()
            .map_err(|_| format!("`{count}` is no count"))?;
        let argv = more.get(..count).filter(|argv| !argv.is_empty());
        calls.push((PathBuf::from(exit), argv.ok_or("a call without its words")?));
        rest = &more[count..];
    }
    match rest.is_empty() && !calls.is_empty() {
        true => Ok(calls),
        false => Err("the calls are not whole".to_owned()),
    }
}

/// Runs every call at once and writes their lines to `out`.
fn run(words: &[String], out: &Mutex<impl Write + Send>) -> Result<(), String> {
    let calls = calls(words)?;
    std::thread::scope(|scope| {
        let all: Vec<_> = calls
            .iter()
            .map(|(exit, argv)| scope.spawn(|| one(exit, argv, out)))
            .collect();
        let ended = all.into_iter().map(|call| {
            call.join()
                .unwrap_or_else(|_| Err("a call's thread ended".to_owned()))
        });
        ended.collect::<Result<Vec<()>, String>>()
    })?;
    Ok(())
}

/// Runs one call, passes on each line it prints whole, and writes its exit status.
fn one(exit: &Path, argv: &[String], out: &Mutex<impl Write>) -> Result<(), String> {
    let failed = |why: std::io::Error| format!("{}: {why}", argv[0]);
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    let mut child = fastgate_base::launch::spawn(&mut command).map_err(failed)?;
    let printed = child.stdout.take().ok_or("CTest's output was not kept")?;
    let mut printed = BufReader::new(printed);
    let mut line = Vec::new();
    while printed.read_until(b'\n', &mut line).map_err(failed)? > 0 {
        if !line.ends_with(b"\n") {
            line.push(b'\n');
        }
        let mut out = fastgate_base::sync::lock(out);
        out.write_all(&line)
            .and_then(|()| out.flush())
            .map_err(failed)?;
        line.clear();
    }
    let status = child.wait().map_err(failed)?;
    let text = status
        .code()
        .map_or(NO_STATUS.to_owned(), |code| code.to_string());
    fs::write(exit, text).map_err(failed)
}

#[cfg(test)]
mod tests;
