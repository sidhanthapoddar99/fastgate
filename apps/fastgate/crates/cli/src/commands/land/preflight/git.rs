use super::refusal;
use fastgate_diag::Result;
use fastgate_git::Repo;
use fastgate_process::process::reaper;
use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Output};

pub(in crate::commands::land) fn git_command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command.env_clear();
    for key in ["PATH", "HOME", "XDG_CONFIG_HOME"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command
        .args([
            "--no-optional-locks",
            "--no-replace-objects",
            "--no-pager",
            "-C",
        ])
        .arg(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    command
}

pub(super) fn run(
    command: &mut Command,
    dir: &Path,
    args: &[&str],
    alternate: Option<i32>,
) -> Result<Output> {
    let output = reaper::output(command.args(args))
        .map_err(|e| refusal(dir, format!("could not start git {}: {e}", args[0])))?;
    if output.status.success() || alternate.is_some_and(|code| output.status.code() == Some(code)) {
        return Ok(output);
    }
    Err(refusal(
        dir,
        format!(
            "git {} failed ({}): {}",
            args[0],
            output.status,
            String::from_utf8_lossy(&output.stderr).trim(),
        ),
    ))
}

pub(super) fn at_branch(path: &Path, branch: &str) -> Result<bool> {
    let output = run(
        &mut git_command(path),
        path,
        &["symbolic-ref", "--quiet", "HEAD"],
        Some(1),
    )?;
    Ok(output.status.success() && output.stdout == format!("refs/heads/{branch}\n").as_bytes())
}

pub(super) fn default_branch(path: &Path) -> Result<String> {
    let output = run(
        &mut git_command(path),
        path,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
        Some(1),
    )?;
    if output.status.success() {
        return remote_default(path, &output.stdout);
    }
    for branch in ["main", "master"] {
        let full = format!("refs/heads/{branch}");
        let output = run(
            &mut git_command(path),
            path,
            &["show-ref", "--verify", "--quiet", &full],
            Some(1),
        )?;
        if output.status.success() {
            return Ok(branch.to_owned());
        }
    }
    Err(refusal(
        path,
        "no local default branch (origin/HEAD, main, or master)",
    ))
}

fn remote_default(path: &Path, bytes: &[u8]) -> Result<String> {
    let name = bytes
        .strip_prefix(b"refs/remotes/origin/")
        .and_then(|name| name.strip_suffix(b"\n"))
        .filter(|name| !name.is_empty())
        .and_then(|name| std::str::from_utf8(name).ok());
    name.map(str::to_owned)
        .ok_or_else(|| refusal(path, "origin/HEAD does not name a branch on origin"))
}

pub(super) fn no_operation(repo: &Repo) -> Result<()> {
    for name in [
        "MERGE_HEAD",
        "REBASE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
        "BISECT_START",
        "index.lock",
    ] {
        let marker = repo.git_dir.join(name);
        match marker.symlink_metadata() {
            Ok(_) => {
                return Err(refusal(
                    &repo.top,
                    format!("a Git operation left `{name}` in the checkout"),
                ));
            }
            Err(why) if why.kind() == ErrorKind::NotFound => (),
            Err(why) => return Err(refusal(&repo.top, format!("cannot verify `{name}`: {why}"))),
        }
    }
    Ok(())
}
