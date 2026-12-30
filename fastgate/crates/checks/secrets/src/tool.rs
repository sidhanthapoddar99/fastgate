//! A private pipe carries the patch. The tool's error output may contain a key, so discard it.

use crate::Unknown;
use fastgate_base::{executable, launch, started};
use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub(super) const LIMIT: Duration = Duration::from_secs(60);
const MAX: u64 = 64 * 1024 * 1024;
// Betterleaks redaction also rewrites paths, rule IDs and commit IDs needed to locate a finding.
const ARGS: &[&str] = &[
    "stdin",
    "--git-diff",
    "--output=-",
    "--exit-code=0",
    "--validate=false",
    "--analyze=false",
    "--no-allow-signatures",
    "--no-banner",
    "--no-color",
    "--log-level=error",
];

pub(super) fn program(root: &Path, path: &OsStr) -> Result<Command, Unknown> {
    let usable = |p: &std::path::PathBuf| p.is_absolute() && !fastgate_base::forbidden(p);
    let dirs = std::env::split_paths(path).filter(usable);
    let search = std::env::join_paths(dirs).map_err(|_| missing())?;
    if search.is_empty() {
        return Err(missing());
    }
    let file = executable::which(root, &search, "betterleaks").ok_or_else(missing)?;
    let mut cmd = Command::new(file);
    cmd.current_dir(root)
        .args(ARGS)
        .env("PATH", search)
        .stderr(Stdio::null());
    for (name, _) in std::env::vars_os() {
        let key = name.to_string_lossy().to_ascii_uppercase();
        if key.starts_with("BETTERLEAKS_") || key.starts_with("GITLEAKS_") {
            cmd.env_remove(name);
        }
    }
    Ok(cmd)
}

pub(super) fn scan(
    mut cmd: Command,
    limit: Duration,
    write: impl FnOnce(Instant, io::PipeWriter) -> io::Result<()> + Send,
) -> Result<Vec<u8>, Unknown> {
    let (input, output) = launch::locked(io::pipe).map_err(|_| failed())?;
    cmd.stdin(input);
    std::thread::scope(|scope| {
        let deadline = Instant::now() + limit;
        let writer = std::thread::Builder::new()
            .spawn_scoped(scope, move || write(deadline, output))
            .map_err(|_| failed())?;
        let answer = started::asking(|| launch::bounded(&mut cmd, MAX, limit));
        // Command itself holds a read end. Release it before joining a blocked writer.
        drop(cmd);
        let written = writer.join().map_err(|_| input_failed())?;
        let (status, bytes) = answer.map_err(unanswered)?;
        if !status.success() {
            return Err(failed());
        }
        written.map_err(|_| input_failed())?;
        Ok(bytes)
    })
}

fn missing() -> Unknown {
    Unknown {
        why: "Betterleaks is not installed, so nobody looked for keys.".into(),
        way_out: "Install it with `mise use betterleaks@2`, \
                  `brew install --cask betterleaks/tap/betterleaks` or \
                  `pip install betterleaks-cli`."
            .into(),
    }
}

fn input_failed() -> Unknown {
    Unknown {
        why: "The input for Betterleaks could not be read in full.".into(),
        way_out: "Check the files and try again.".into(),
    }
}

fn failed() -> Unknown {
    Unknown {
        why: "Betterleaks could not check the change.".into(),
        way_out: "Use Betterleaks version 2 or newer and try again.".into(),
    }
}

fn unanswered(error: launch::Unanswered) -> Unknown {
    let why = match error {
        launch::Unanswered::Late => "Betterleaks ran out of time.",
        launch::Unanswered::TooLong => "The Betterleaks answer exceeded 64 MB.",
        launch::Unanswered::Stopped => "The check for leaked keys was stopped.",
        _ => return failed(),
    };
    Unknown {
        why: why.into(),
        way_out: "Try again with a smaller change.".into(),
    }
}

#[cfg(all(test, unix))]
mod tests;
