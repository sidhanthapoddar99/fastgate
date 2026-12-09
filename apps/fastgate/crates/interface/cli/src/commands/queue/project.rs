//! The project a run belongs to: its ID, which the queue takes turns by, and the cap its
//! `[share]` sets. A git repository with no fastgate.toml is a project too, with no cap.

use crate::commands::load_args::load_options;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::{config as config_code, queue as code};
use fastgate_queue::{Cap, Queue};
use fastgate_store::ProjectId;
use fastgate_workspace::config::amount::{Amount, Unit, parse};
use fastgate_workspace::config::de::Sourced;
use fastgate_workspace::config::{Find, Loaded, load};
use std::path::PathBuf;

pub struct Project {
    pub id: String,
    /// The project root, which the queue shows as the run's worktree.
    pub root: PathBuf,
    pub cap: Cap,
    pub checkout_cap: Cap,
}

/// Resolve the project once with the same arguments and environment as plan and run.
pub fn project(
    queue: &Queue,
    args: &ArgMatches,
    warnings: &mut Vec<Diagnostic>,
) -> Result<Project, Failure> {
    let (options, environment) = load_options(args)?;
    warnings.extend(environment);
    let loaded = match load(&options) {
        Ok(loaded) => loaded,
        Err(faults) => {
            return match &options.find {
                Find::Upward(cwd) if no_config(&faults) => bare(cwd),
                _ => Err(Failure(faults)),
            };
        }
    };
    warnings.extend(loaded.warnings.iter().cloned());
    let id = crate::runview::project_id(&loaded)?;
    let (cap, checkout_cap) = caps(queue, &loaded, warnings)?;
    let root = checkout_root(&loaded)?;
    Ok(Project {
        id: id.as_str().to_owned(),
        cap,
        checkout_cap,
        root,
    })
}

pub(crate) fn checkout_root(loaded: &Loaded) -> Result<PathBuf, Failure> {
    Ok(match fastgate_workspace::git::Repo::open(&loaded.root) {
        Ok(repo) => repo.top,
        Err(error) if error.code.id == fastgate_diag::codes::git::NOT_A_REPO.id => {
            loaded.root.canonicalize().map_err(|error| {
                Diagnostic::error(
                    &config_code::UNREADABLE,
                    format!("the project root could not be resolved: {error}"),
                )
            })?
        }
        Err(error) => return Err(Failure::from(error)),
    })
}

/// Whether loading failed only because no fastgate.toml was found.
fn no_config(faults: &[Diagnostic]) -> bool {
    !faults.is_empty()
        && faults
            .iter()
            .all(|d| d.code.id == config_code::NOT_FOUND.id)
}

/// A git repository with no fastgate.toml: the queue serves any command, so its project is the
/// repository, named by its git common folder, with no cap.
fn bare(cwd: &std::path::Path) -> Result<Project, Failure> {
    let repo = fastgate_workspace::git::Repo::open(cwd)?;
    Ok(Project {
        id: ProjectId::from_git_common_dir(&repo.common_dir()?)
            .as_str()
            .to_owned(),
        root: repo.top,
        cap: Cap::default(),
        checkout_cap: Cap::default(),
    })
}

pub(crate) fn caps(
    queue: &Queue,
    loaded: &Loaded,
    warnings: &mut Vec<Diagnostic>,
) -> Result<(Cap, Cap), Failure> {
    let (project, checkout) = loaded.shares();
    if project == Default::default() && checkout == Default::default() {
        return Ok((Cap::default(), Cap::default()));
    }
    let budget = queue.limits.budget(&queue.machine()?)?;
    let machine = Cap {
        threads: Some(budget.threads),
        memory: Some(budget.memory),
        ..Cap::default()
    };
    let project = share(&project)?;
    let checkout = share(&checkout)?;
    let project_ceiling = project.resolved(&budget);
    let checkout_ceiling = checkout.resolved(&budget);
    if exceeds(project_ceiling, machine)
        || exceeds(checkout_ceiling, machine.strictest(project_ceiling))
    {
        warnings.push(Diagnostic::warning(
            &code::SHARE_CLAMPED,
            "the configured project or checkout share was reduced to its enclosing budget",
        ));
    }
    Ok((project, checkout))
}

fn share(share: &fastgate_workspace::config::project::ShareSection) -> Result<Cap, Failure> {
    let mut cap = Cap::default();
    match limit(share.cpu.as_ref(), Unit::Threads)? {
        Some(Amount::Count(n)) => cap.threads = Some(u32::try_from(n).unwrap_or(u32::MAX)),
        Some(Amount::Percent(n)) => cap.threads_percent = Some(n),
        None => {}
    }
    match limit(share.memory.as_ref(), Unit::Memory)? {
        Some(Amount::Count(n)) => cap.memory = Some(n),
        Some(Amount::Percent(n)) => cap.memory_percent = Some(n),
        None => {}
    }
    Ok(cap)
}

fn exceeds(request: Cap, ceiling: Cap) -> bool {
    request
        .threads
        .zip(ceiling.threads)
        .is_some_and(|(need, max)| need > max)
        || request
            .memory
            .zip(ceiling.memory)
            .is_some_and(|(need, max)| need > max)
}

/// One configured limit, in the units the user supplied.
fn limit(value: Option<&Sourced<String>>, unit: Unit) -> Result<Option<Amount>, Failure> {
    let Some(v) = value else {
        return Ok(None);
    };
    match parse(&v.value, unit) {
        Ok(a) => Ok(Some(a)),
        Err(why) => Err(Diagnostic::error(&code::BAD_AMOUNT, format!("`{}`: {why}", v.key)).into()),
    }
}
