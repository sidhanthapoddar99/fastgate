//! Bind the worktree update to Git's locked symbolic HEAD and exact default ref.

use super::{Log, fault, git, io_fault};
use fastgate_diag::Result;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

pub(in crate::commands::land) fn advance(
    checkout: &Path,
    branch: &str,
    old: &str,
    new: &str,
    cause: &str,
    log: &mut Log,
) -> Result<()> {
    if old == new {
        return Ok(());
    }
    git::require_ancestor(checkout, old, new)?;
    let mut refs = RefTransaction::start(checkout, cause)?;
    let default_ref = format!("refs/heads/{branch}");
    refs.exchange("start\n", "start: ok")?;
    refs.exchange(
        &format!("option no-deref\nupdate {default_ref} {new} {old}\nprepare\n"),
        "prepare: ok",
    )?;
    // The files backend takes the HEAD lock for the reflog of the checked-out ref.
    // Refuse backends or repositories where the checkout cannot be held this way.
    if !super::git_dir(checkout)?.join("HEAD.lock").is_file()
        || git::read(checkout, &["symbolic-ref", "HEAD"])? != default_ref
    {
        return Err(fault("Git did not lock the default checkout's HEAD"));
    }
    if !update_checkout(checkout, old, new, log)? {
        return Err(fault("the default checkout refused the gated tree"));
    }
    if let Err(why) = refs.exchange("commit\n", "commit: ok") {
        drop(refs);
        if git::read(checkout, &["symbolic-ref", "HEAD"])? == default_ref
            && git::read(checkout, &["rev-parse", "--verify", "HEAD"])? == old
        {
            let _ = update_checkout(checkout, new, old, log);
        }
        return Err(why);
    }
    Ok(())
}

fn update_checkout(checkout: &Path, from: &str, to: &str, log: &mut Log) -> Result<bool> {
    Ok(log
        .run(git::command(checkout).args(["read-tree", "-m", "-u", from, to]))
        .map_err(io_fault)?
        .success())
}

struct RefTransaction {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl RefTransaction {
    fn start(checkout: &Path, cause: &str) -> Result<Self> {
        let mut child = git::command(checkout)
            .args(["update-ref", "--stdin", "--create-reflog", "-m", cause])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(io_fault)?;
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().expect("piped Git stdout"));
        Ok(Self {
            child,
            input,
            output,
        })
    }

    fn exchange(&mut self, command: &str, expected: &str) -> Result<()> {
        self.input
            .as_mut()
            .expect("open transaction input")
            .write_all(command.as_bytes())
            .map_err(io_fault)?;
        let mut reply = String::new();
        self.output.read_line(&mut reply).map_err(io_fault)?;
        if reply.trim_end() == expected {
            return Ok(());
        }
        Err(fault(format!(
            "Git did not confirm {expected}; the default ref may have moved"
        )))
    }
}

impl Drop for RefTransaction {
    fn drop(&mut self) {
        self.input.take();
        let _ = self.child.wait();
    }
}
