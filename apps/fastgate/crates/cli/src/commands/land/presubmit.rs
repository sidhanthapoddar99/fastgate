//! Bind per-target presubmit selections to the landing or worktree comparison.

mod migration;
mod smoke;

use super::{fault, io_fault, preflight::git_command};
use fastgate_config::keys::target::{PresubmitDef, PresubmitMode};
use fastgate_config::{
    CommandPresubmit, Find, LoadOptions, Loaded, PROJECT_FILE, RunKind, RustPresubmit,
    command_presubmit_paths,
};
use fastgate_diag::Result;
use fastgate_git::Repo;
use fastgate_select::{Outcome, Plan};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;

const BASE: &str = "FG_LANDING_PRESUBMIT_BASE";
const ROOT: &str = "FG_LANDING_PRESUBMIT_ROOT";
const VERIFIED: &str = "fastgate-presubmit-verified ";
pub(in crate::commands) const WORKER_BASE: &str = "test-presubmit";

pub(in crate::commands) fn worker_arg() -> clap::Arg {
    clap::Arg::new(WORKER_BASE)
        .long(WORKER_BASE)
        .value_name("COMMIT")
        .requires("no-cache")
        .help("Select worker tests against this exact merge base")
        .hide(true)
}

pub(super) fn configure(cmd: &mut Command, checkout: &Path, base: &str) -> Result<bool> {
    let file = checkout.join(PROJECT_FILE);
    if !file.is_file() {
        return Ok(false);
    }
    let loaded =
        fastgate_config::load(&LoadOptions::files_only(Find::File(file))).map_err(|faults| {
            first_fault(faults, "cannot determine the landing's presubmit targets")
        })?;
    if !tracked_smoke_lists(&loaded)? {
        return Ok(false);
    }
    cmd.env(BASE, base)
        .env(ROOT, checkout)
        .env(fastgate_run::builds::SEED_ENV, "0");
    Ok(true)
}

fn first_fault(
    faults: Vec<fastgate_diag::Diagnostic>,
    message: &str,
) -> Box<fastgate_diag::Diagnostic> {
    faults
        .into_iter()
        .next()
        .map_or_else(|| fault(message), Box::new)
}

fn specs(loaded: &Loaded) -> Result<Vec<(String, PresubmitDef)>> {
    let mut specs: Vec<_> = loaded
        .project
        .target
        .iter()
        .filter_map(|(name, target)| {
            let spec = target.value.presubmit.as_ref()?;
            Some((name.clone(), spec.value.clone()))
        })
        .collect();
    if let Some(spec) = migration::fastgate_migration_fallback(loaded)? {
        specs.push((migration::TARGET.to_owned(), spec));
    }
    Ok(specs)
}

fn tracked_smoke_lists(loaded: &Loaded) -> Result<bool> {
    let specs = specs(loaded)?;
    if specs.is_empty() {
        return Ok(false);
    }
    let tracked = Repo::open(&loaded.root)?.tracked()?;
    for (_, spec) in specs {
        let list = &spec.smoke;
        let (file, _) = smoke::read(&loaded.root, list)?;
        let relative = file.strip_prefix(&loaded.root).ok().and_then(Path::to_str);
        if !tracked.contains(&list.value)
            || relative.is_none_or(|path| !tracked.iter().any(|name| name == path))
        {
            return Err(fault(format!(
                "the landing requires a tracked smoke list: {}",
                list.value
            )));
        }
    }
    Ok(true)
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
    if !policies(loaded).is_empty() || !command_policies(loaded).is_empty() {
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

fn policy_for<'a>(loaded: &'a Loaded, name: &str) -> Option<&'a RustPresubmit> {
    match &loaded.config.runs.get(name)?.kind {
        RunKind::Nextest(settings) => settings.presubmit.as_ref(),
        _ => None,
    }
}

pub(in crate::commands) fn policies(loaded: &Loaded) -> BTreeMap<&str, &RustPresubmit> {
    loaded
        .config
        .runs
        .keys()
        .filter_map(|name| Some((name.as_str(), policy_for(loaded, name)?)))
        .collect()
}

pub(in crate::commands) fn command_policies(loaded: &Loaded) -> BTreeMap<&str, &CommandPresubmit> {
    loaded
        .config
        .runs
        .iter()
        .filter_map(|(name, run)| match &run.kind {
            RunKind::Command {
                presubmit: Some(policy),
                ..
            } => Some((name.as_str(), policy)),
            _ => None,
        })
        .collect()
}

pub(in crate::commands) fn includes_test(loaded: &Loaded, name: &str) -> bool {
    policy_for(loaded, name).is_none_or(|policy| policy.selected)
}

pub(in crate::commands) fn filter_targets(
    loaded: &Loaded,
    mut picked: crate::runview::Picked,
) -> crate::runview::Picked {
    let before = picked.targets.len();
    let excluded = picked
        .targets
        .extract_if(.., |name| !includes_test(loaded, name));
    picked.left_out.extend(excluded.map(|name| {
        (
            name,
            "the changes do not reach its presubmit smoke cases".to_owned(),
        )
    }));
    if picked.targets.len() < before {
        picked.header = format!("{} reached presubmit target(s)", picked.targets.len());
        if picked.targets.is_empty() {
            picked.selection = Some(fastgate_select::Outcome::AllIgnored);
        }
    }
    picked
}

fn selection(
    loaded: &Loaded,
    changed: &[PathBuf],
) -> std::result::Result<Option<fastgate_select::Plan>, Vec<fastgate_diag::Diagnostic>> {
    let paths = changed
        .iter()
        .map(|path| {
            path.strip_prefix(&loaded.root)
                .ok()?
                .to_str()
                .map(str::to_owned)
        })
        .collect::<Option<Vec<_>>>();
    paths
        .map(|paths| {
            fastgate_select::select(
                &loaded.compiled,
                &fastgate_select::Changes {
                    paths,
                    outside: Vec::new(),
                },
            )
        })
        .transpose()
}

/// Use the project's shared-input rules for parity on a queued landing.
pub(in crate::commands) fn requires_parity(
    loaded: &Loaded,
) -> std::result::Result<bool, crate::frame::spec::Failure> {
    let policies = policies(loaded);
    let Some(policy) = policies.values().next() else {
        return Ok(true);
    };
    let plan = selection(loaded, &policy.changed).map_err(crate::frame::spec::Failure)?;
    Ok(plan.is_none_or(|plan| plan.reached.contains_key("parity")))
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
    let specs = specs(loaded)?;
    if specs.is_empty() {
        return Err(fault("presubmit requires a configured native test target"));
    }
    let plan = selection(loaded, &changed)
        .map_err(|faults| first_fault(faults, "cannot select presubmit targets"))?;
    let root = &loaded.root;
    for (name, spec) in specs {
        let (file, cases) = smoke::read(root, &spec.smoke)?;
        loaded
            .consulted_files
            .insert(file, fastgate_config::ConfigFile::Required);
        match loaded.config.runs.get_mut(&name).map(|run| &mut run.kind) {
            Some(RunKind::Nextest(settings)) => {
                let mode = spec
                    .mode
                    .ok_or_else(|| fault(format!("`{name}` needs a Rust presubmit mode")))?;
                settings.presubmit = Some(RustPresubmit {
                    project_root: root.clone(),
                    changed: changed.clone(),
                    mode,
                    smoke: cases,
                    heavy_binaries: spec.heavy_binaries.unwrap_or_default(),
                    selected: mode == PresubmitMode::ChangedMembers
                        || plan
                            .as_ref()
                            .is_none_or(|plan| plan.reached.contains_key(&name)),
                });
            }
            Some(RunKind::Command { presubmit, .. }) => {
                *presubmit = Some(command_policy(spec, plan.as_ref(), cases)?);
            }
            _ => return Err(fault(format!("`{name}` does not have a presubmit runner"))),
        }
    }
    Ok(())
}

fn command_policy(
    spec: PresubmitDef,
    plan: Option<&Plan>,
    cases: Vec<String>,
) -> Result<CommandPresubmit> {
    let paths = spec
        .full_paths
        .ok_or_else(|| fault("command presubmit needs full paths"))?;
    let mut faults = Vec::new();
    let globs = command_presubmit_paths(&paths, &mut faults)
        .ok_or_else(|| first_fault(faults, "cannot match command presubmit paths"))?;
    let full = plan.is_none_or(|plan| {
        plan.outcome == Outcome::Unowned
            || plan
                .paths
                .iter()
                .any(|trace| globs.first_match(&trace.path).is_some())
    });
    Ok(if full {
        CommandPresubmit::Full
    } else {
        CommandPresubmit::Smoke(cases)
    })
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
