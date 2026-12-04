use super::{Landing, Log, fault, git, io_fault, launch, preflight};
use fastgate_diag::Result;
use std::io::ErrorKind;
use std::process::{Command, Stdio};

pub(super) fn raise(
    landing: &Landing<'_>,
    base: &str,
    candidate: &str,
    log: &mut Log,
) -> Result<String> {
    let checkout = &landing.draft.slot;
    let script = checkout.join("scripts/release/versions.sh");
    match script.metadata() {
        Ok(meta) if meta.is_file() => (),
        Err(why)
            if why.kind() == ErrorKind::NotFound && landing.job.request.version_args.is_empty() =>
        {
            return Ok(candidate.to_owned());
        }
        _ => return Err(fault("the project's version step is unavailable")),
    }
    let _lock = git::lock(checkout)?;
    preflight::validate_source_under_lock(landing.draft, &landing.job.request.branch, candidate)?;
    let output = Command::new("bash")
        .args([script.as_os_str(), "--base".as_ref(), base.as_ref()])
        .args(&landing.job.request.version_args)
        .env_clear()
        .envs(launch::environment())
        .env("CTL_ROOT", checkout)
        .current_dir(checkout)
        .stdin(Stdio::null())
        .output()
        .map_err(io_fault)?;
    log.line(&String::from_utf8_lossy(&output.stdout))
        .map_err(io_fault)?;
    log.line(&String::from_utf8_lossy(&output.stderr))
        .map_err(io_fault)?;
    if !output.status.success() {
        return Err(fault("the project version step failed"));
    }
    commit(
        landing,
        candidate,
        &String::from_utf8_lossy(&output.stdout),
        log,
    )
}

fn commit(landing: &Landing<'_>, candidate: &str, notes: &str, log: &mut Log) -> Result<String> {
    let checkout = &landing.draft.slot;
    let notes: Vec<_> = notes.lines().filter(|line| line.contains(" → ")).collect();
    if notes.iter().any(|line| line.contains(" (tag ")) {
        return Err(fault(
            "the landing queue does not support a Git-tag version part",
        ));
    }
    if git::read(
        checkout,
        &["status", "--porcelain=v1", "--untracked-files=normal"],
    )?
    .is_empty()
    {
        return Ok(candidate.to_owned());
    }
    if notes.is_empty() {
        return Err(fault(
            "the version step edited files without reporting a version",
        ));
    }
    if !log
        .run(git::command(checkout).args(["add", "-A", "--", "."]))
        .map_err(io_fault)?
        .success()
        || !log
            .run(git::command(checkout).args([
                "commit",
                "--quiet",
                "-m",
                &format!("Release: {}", notes.join("; ")),
            ]))
            .map_err(io_fault)?
            .success()
    {
        return Err(fault("could not commit the reported versions"));
    }
    let head = git::read(checkout, &["rev-parse", "--verify", "HEAD"])?;
    if git::read(checkout, &["rev-parse", "--verify", "HEAD^"])? != candidate {
        return Err(fault(
            "the version commit did not follow the checked commit",
        ));
    }
    Ok(head)
}

pub(super) fn proved(landing: &Landing<'_>, candidate: &str, head: &str, log: &mut Log) -> bool {
    let checkout = &landing.draft.slot;
    let script = landing.draft.repo.join("scripts/release/_version-only.py");
    if !script.is_file() {
        return false;
    }
    log.run(
        Command::new("python3")
            .arg(script)
            .args(["commit", candidate, head])
            .env_clear()
            .envs(launch::environment())
            .current_dir(checkout),
    )
    .is_ok_and(|status| status.success())
}
