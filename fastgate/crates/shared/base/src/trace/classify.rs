//! Classifies spawned commands into exact repeated-work counters.

use super::store::Recorder;
use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

pub(crate) fn observe_command(recorder: &Recorder, command: &Command) {
    let args: Vec<&OsStr> = command.get_args().collect();
    observe_parts(recorder, command.get_program(), &args);
}

pub(crate) fn observe_words(recorder: &Recorder, words: &[String]) {
    let Some((first, rest)) = words.split_first() else {
        return;
    };
    let args: Vec<&OsStr> = rest.iter().map(OsStr::new).collect();
    observe_parts(recorder, OsStr::new(first), &args);
}

fn observe_parts(recorder: &Recorder, program: &OsStr, args: &[&OsStr]) {
    recorder.count(|c| c.child_processes += 1);
    let Some(name) = basename(program) else {
        return;
    };
    if is_exe(name, "git") {
        recorder.count(|c| c.git_processes += 1);
    } else if is_exe(name, "cargo") && is_cargo_metadata(args) {
        recorder.count(|c| c.cargo_metadata_calls += 1);
    } else if is_exe(name, "rustc") && is_rustc_version(args) {
        recorder.count(|c| c.rustc_version_calls += 1);
    }
}

fn basename(program: &OsStr) -> Option<&str> {
    Path::new(program).file_name()?.to_str()
}

fn is_exe(actual: &str, expected: &str) -> bool {
    let stem = actual
        .strip_suffix(".exe")
        .or_else(|| actual.strip_suffix(".EXE"))
        .unwrap_or(actual);
    stem.eq_ignore_ascii_case(expected)
}

fn is_cargo_metadata(args: &[&OsStr]) -> bool {
    let mut skip_next = false;
    for arg in args {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if skip_next {
            skip_next = false;
            continue;
        }
        if text == "--" {
            return false;
        }
        if text == "metadata" {
            return true;
        }
        if matches!(text, "-C" | "--color" | "--config" | "-Z") {
            skip_next = true;
            continue;
        }
        if !text.starts_with('-') && !text.starts_with('+') {
            return false;
        }
    }
    false
}

fn is_rustc_version(args: &[&OsStr]) -> bool {
    let mut verbose = false;
    let mut version = false;
    for arg in args {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if text == "-vV" || text == "-Vv" {
            return true;
        }
        if text == "-v" || text == "--verbose" {
            verbose = true;
        }
        if text == "-V" || text == "--version" {
            version = true;
        }
    }
    verbose && version
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_git_cargo_metadata_and_rustc_version() {
        let rec = Recorder::new(100, super::super::ProcessRole::Starter, None);
        // Built, never started: the classifier reads only its words.
        let mut git = crate::test_git::command(std::path::Path::new("."));
        git.args(["status", "--porcelain"]);
        observe_command(&rec, &git);

        let mut meta = Command::new("cargo");
        meta.args(["+1.100.1", "metadata", "--format-version=1"]);
        observe_command(&rec, &meta);

        let mut build = Command::new("cargo");
        build.args(["test", "--no-run"]);
        observe_command(&rec, &build);

        let mut rustc = Command::new("rustc.exe");
        rustc.arg("-vV");
        observe_command(&rec, &rustc);

        let counts = rec.counts();
        assert_eq!(counts.child_processes, 4);
        assert_eq!(counts.git_processes, 1);
        assert_eq!(counts.cargo_metadata_calls, 1);
        assert_eq!(counts.rustc_version_calls, 1);
    }
}
