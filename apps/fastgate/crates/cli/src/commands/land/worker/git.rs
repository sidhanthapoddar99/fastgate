use super::{Log, fault, git_dir, io_fault, preflight};
use fastgate_diag::Result;
use fastgate_queue::landing::{Job, Outcome};
use std::path::Path;
use std::process::{Command, Stdio};

pub(super) fn merge(
    draft: &preflight::Draft,
    branch: &str,
    base: &str,
    log: &mut Log,
) -> Result<String> {
    let _lock = lock(&draft.slot)?;
    preflight::validate_source_under_lock(draft, branch, &draft.head)?;
    preflight::validate_main(draft, Some(base))?;
    let mut cmd = command(&draft.slot);
    cmd.args(["merge", "--no-edit", "--no-overwrite-ignore", base]);
    if !log.run(&mut cmd).map_err(io_fault)?.success() {
        if git_dir(&draft.slot)?.join("MERGE_HEAD").is_file() {
            let _ = log.run(command(&draft.slot).args(["merge", "--abort"]));
        }
        return Err(fault(
            "the checked-out branch could not merge the current default tip",
        ));
    }
    let head = read(&draft.slot, &["rev-parse", "--verify", "HEAD"])?;
    preflight::validate_source_under_lock(draft, branch, &head)?;
    Ok(head)
}

pub(super) fn promote(
    job: &Job,
    draft: &preflight::Draft,
    base: &str,
    head: &str,
    log: &mut Log,
) -> Result<()> {
    let _main = lock(&draft.repo)?;
    let _slot = lock(&draft.slot)?;
    preflight::validate_source_under_lock(draft, &job.request.branch, head)?;
    preflight::validate_main(draft, Some(base))?;
    super::promotion::advance(&draft.repo, &draft.default, base, head, &action(job), log)?;
    preflight::validate_main(draft, Some(head))?;
    Ok(())
}

fn action(job: &Job) -> String {
    format!("fastgate-land {}", job.id)
}

pub(in crate::commands::land) fn promoted(job: &Job, outcome: &Outcome) -> bool {
    let (Some(next), Some(previous)) = (&outcome.new_main, &outcome.previous_main) else {
        return false;
    };
    promotion_base(job, next).is_ok_and(|actual| &actual == previous)
}

pub(in crate::commands::land) fn promotion_base(job: &Job, head: &str) -> Result<String> {
    let branch = format!("refs/heads/{}", job.request.default_branch);
    let actions = read(
        &job.request.repository,
        &["reflog", "show", "-n", "500", "--format=%H%x09%gs", &branch],
    )?;
    let record = format!("{head}\t{}", action(job));
    let mut entries = actions.lines();
    if entries.any(|entry| entry == record)
        && let Some((previous, _)) = entries.next().and_then(|entry| entry.split_once('\t'))
    {
        return Ok(previous.to_owned());
    }
    Err(fault("Git has no exact promotion record for this landing"))
}

pub(in crate::commands::land) fn lock(checkout: &Path) -> Result<fastgate_home::flock::FileLock> {
    let dir = git_dir(checkout)?;
    crate::commands::run::ordinary_cache::checkout_lock(&dir, true)
        .map_err(|why| fault(format!("cannot lock {}: {why}", checkout.display())))
}

pub(in crate::commands::land) fn tree(checkout: &Path, head: &str) -> Result<String> {
    read(
        checkout,
        &["rev-parse", "--verify", &format!("{head}^{{tree}}")],
    )
}

pub(in crate::commands::land) fn read(checkout: &Path, args: &[&str]) -> Result<String> {
    let result = command(checkout)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(io_fault)?;
    if !result.status.success() {
        return Err(fault(format!(
            "git {} failed: {}",
            args[0],
            String::from_utf8_lossy(&result.stderr).trim()
        )));
    }
    let text = String::from_utf8(result.stdout).map_err(|why| fault(why.to_string()))?;
    Ok(text.trim_end_matches('\n').to_owned())
}

pub(in crate::commands::land) fn command(checkout: &Path) -> Command {
    let mut command = preflight::git_command(checkout);
    command.args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "commit.gpgSign=false",
    ]);
    command
}

pub(in crate::commands::land) fn require_ancestor(
    checkout: &Path,
    ancestor: &str,
    tip: &str,
) -> Result<()> {
    let status = command(checkout)
        .args(["merge-base", "--is-ancestor", ancestor, tip])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(io_fault)?;
    if status.success() {
        return Ok(());
    }
    Err(fault(format!(
        "could not prove {ancestor} is an ancestor of {tip}"
    )))
}
