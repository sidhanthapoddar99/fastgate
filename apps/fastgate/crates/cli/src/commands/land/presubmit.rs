//! Bind the repository's presubmit selection to the exact landing base and checked-in smoke list.

use super::{fault, io_fault, preflight::git_command};
use fastgate_config::{Loaded, RunKind, RustPresubmit};
use fastgate_diag::Result;
use fastgate_git::Repo;
use std::collections::BTreeSet;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;

const BASE: &str = "FG_LANDING_PRESUBMIT_BASE";
const ROOT: &str = "FG_LANDING_PRESUBMIT_ROOT";
const VERIFIED: &str = "fastgate-presubmit-verified ";
const SMOKE: &str = include_str!("presubmit/smoke.txt");
const CLI_BINARIES: [&str; 2] = ["fastgate::bin/fastgate", "fastgate::integration"];
pub(in crate::commands) const WORKER_BASE: &str = "test-presubmit";

pub(in crate::commands) fn worker_arg() -> clap::Arg {
    clap::Arg::new(WORKER_BASE)
        .long(WORKER_BASE)
        .value_name("COMMIT")
        .requires("no-cache")
        .help("Select worker tests against this exact merge base")
        .hide(true)
}

pub(super) fn configure(cmd: &mut Command, checkout: &Path, base: &str) -> bool {
    if !checkout
        .join("apps/fastgate/crates/cli/Cargo.toml")
        .is_file()
    {
        return false;
    }
    cmd.env(BASE, base)
        .env(ROOT, checkout)
        .env(fastgate_run::builds::SEED_ENV, "0");
    true
}

fn base_for(root: &Path) -> Result<Option<String>> {
    let Some(value) = std::env::var_os(BASE) else {
        return Ok(None);
    };
    let expected = std::env::var_os(ROOT)
        .map(PathBuf::from)
        .ok_or_else(|| fault("presubmit requires the queued landing checkout"))?;
    if expected != root {
        return Ok(None);
    }
    let Some(value) = value.to_str().filter(|value| git_oid(value)) else {
        return Err(fault("presubmit requires a full landing base commit ID"));
    };
    if std::env::var_os("CTL_MERGE").as_deref() != Some(std::ffi::OsStr::new("1")) {
        return Err(fault("presubmit requires the queued landing gate"));
    }
    Ok(Some(value.to_owned()))
}

fn git_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'f' | b'0'..=b'9'))
}

pub(in crate::commands) fn apply(loaded: &mut Loaded) -> Result<()> {
    let Some(base) = base_for(&loaded.root)? else {
        return Ok(());
    };
    let paths = changed_paths(&loaded.root, &base)?;
    configure_run(loaded, paths)
}

/// The same presubmit filter, with the worker's staged, unstaged and untracked edits included.
pub(in crate::commands) fn apply_worker(
    loaded: &mut Loaded,
    repo: &Repo,
    base: &str,
) -> Result<()> {
    if !git_oid(base) || repo.top != loaded.root || repo.git_dir == repo.common_dir()? {
        return Err(fault(
            "worker presubmit requires a linked worktree and an exact merge base",
        ));
    }
    if policy(loaded).is_some() {
        return Err(fault(
            "worker presubmit cannot replace a landing's selection",
        ));
    }
    let changed = repo.changed_since(base, |_| false)?;
    let paths = changed
        .paths
        .into_iter()
        .map(|path| loaded.root.join(path))
        .collect();
    configure_run(loaded, paths)
}

pub(in crate::commands) fn policy(loaded: &Loaded) -> Option<&RustPresubmit> {
    match &loaded.config.runs.get("fastgate")?.kind {
        RunKind::Nextest(settings) => settings.presubmit.as_ref(),
        _ => None,
    }
}

/// Use the project's shared-input rules for parity on a queued landing.
pub(in crate::commands) fn requires_parity(
    loaded: &Loaded,
) -> std::result::Result<bool, crate::frame::spec::Failure> {
    let Some(policy) = policy(loaded) else {
        return Ok(true);
    };
    let paths = policy
        .changed
        .iter()
        .map(|path| {
            path.strip_prefix(&loaded.root)
                .ok()?
                .to_str()
                .map(str::to_owned)
        })
        .collect::<Option<Vec<_>>>();
    let Some(paths) = paths else { return Ok(true) };
    let plan = fastgate_select::select(
        &loaded.compiled,
        &fastgate_select::Changes {
            paths,
            outside: Vec::new(),
        },
    )
    .map_err(crate::frame::spec::Failure)?;
    Ok(plan.reached.contains_key("parity"))
}

pub(in crate::commands) fn gate_base(args: &clap::ArgMatches) -> Result<Option<String>> {
    if std::env::var_os(BASE).is_none() {
        return Ok(None);
    }
    let root = std::env::current_dir().map_err(io_fault)?;
    let base = base_for(&root)?;
    if base.is_some() && (!args.get_flag("all") || !args.get_flag("no-cache")) {
        return Err(fault("presubmit requires a fresh whole-ladder gate"));
    }
    Ok(base)
}

fn configure_run(loaded: &mut Loaded, changed: Vec<PathBuf>) -> Result<()> {
    let root = &loaded.root;
    let workspace = root.join("apps/fastgate");
    let exists = loaded
        .config
        .model
        .targets
        .get("fastgate")
        .is_some_and(|target| {
            target.rung == fastgate_select::Rung::Test
                && target.selection != fastgate_select::SelectionKind::OptIn
        });
    let Some(run) = loaded.config.runs.get_mut("fastgate").filter(|_| exists) else {
        return Err(fault(
            "presubmit requires the automatic fastgate Rust suite",
        ));
    };
    let settings = settings(run, &workspace)?;
    settings.presubmit = Some(RustPresubmit {
        changed,
        smoke: smoke(SMOKE)?,
    });
    Ok(())
}

fn settings<'a>(
    run: &'a mut fastgate_config::Run,
    workspace: &Path,
) -> Result<&'a mut fastgate_config::Nextest> {
    let RunKind::Nextest(settings) = &mut run.kind else {
        return Err(fault("presubmit requires the bundled Rust runner"));
    };
    if !run.wrap.is_empty()
        || !run.env.is_empty()
        || !run.needs.is_empty()
        || run.cwd.as_deref() != Some(workspace)
        || !settings.embedded
        || settings.filter.is_some()
        || Path::new(&settings.build.manifest) != workspace.join("Cargo.toml")
        || !settings.build.packages.is_empty()
        || !settings.build.features.is_empty()
        || settings.build.profile.is_some()
        || settings.build.target_dir.is_some()
        || !settings.build.targets.is_default()
        || settings.run_ignored != Default::default()
    {
        return Err(fault(
            "presubmit requires the unfiltered native fastgate workspace",
        ));
    }
    Ok(settings)
}

fn changed_paths(root: &Path, base: &str) -> Result<Vec<PathBuf>> {
    let out = git_command(root)
        .args([
            "diff",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "-z",
            base,
            "HEAD",
            "--",
        ])
        .output()
        .map_err(io_fault)?;
    if !out.status.success() {
        return Err(fault(format!(
            "cannot read the presubmit diff: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    if !out.stdout.is_empty() && !out.stdout.ends_with(&[0]) {
        return Err(fault("git did not terminate the presubmit path list"));
    }
    use std::os::unix::ffi::OsStrExt;
    Ok(out
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| root.join(std::ffi::OsStr::from_bytes(path)))
        .collect())
}

fn smoke(text: &str) -> Result<Vec<String>> {
    let mut rows = BTreeSet::new();
    let mut binaries = BTreeSet::new();
    for line in text.lines() {
        let Some((binary, case)) = line.split_once(' ') else {
            return Err(fault(
                "the CLI smoke list must name a binary and one case per line",
            ));
        };
        if !CLI_BINARIES.contains(&binary)
            || case.is_empty()
            || case.trim() != case
            || case.chars().any(char::is_control)
            || !rows.insert(line.to_owned())
        {
            return Err(fault(format!(
                "invalid or repeated CLI smoke case `{line}`"
            )));
        }
        binaries.insert(binary);
    }
    if binaries.len() != CLI_BINARIES.len() {
        return Err(fault("the CLI smoke list must name both CLI binaries"));
    }
    Ok(rows.into_iter().collect())
}

pub(in crate::commands) fn attest(base: &str, root: &Path) -> Result<()> {
    let repo = fastgate_git::Repo::open(root)?;
    let head = repo
        .head()?
        .ok_or_else(|| fault("the presubmit checkout has no commit"))?;
    use std::io::Write as _;
    writeln!(std::io::stderr().lock(), "{VERIFIED}{base} {head}").map_err(io_fault)
}

pub(super) fn verified(log: &Path, base: &str, head: &str) -> io::Result<bool> {
    let mut lines = BufReader::new(std::fs::File::open(log)?);
    let expected = format!("{VERIFIED}{base} {head}\n");
    let mut line = Vec::new();
    while lines.read_until(b'\n', &mut line)? != 0 {
        if line == expected.as_bytes() {
            return Ok(true);
        }
        line.clear();
    }
    Ok(false)
}

#[cfg(test)]
mod tests;
