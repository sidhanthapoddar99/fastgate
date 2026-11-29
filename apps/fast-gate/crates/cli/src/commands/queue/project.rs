//! The project a run belongs to: its ID, which the queue takes turns by, and the cap its
//! `[share]` sets. A git repository with no fast-gate.toml is a project too, with no cap.

use crate::commands::load_args::load_options;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fast_gate_config::amount::{Unit, parse};
use fast_gate_config::de::Sourced;
use fast_gate_config::{Find, Loaded, load};
use fast_gate_diag::Diagnostic;
use fast_gate_diag::codes::{config as config_code, queue as code};
use fast_gate_home::ProjectId;
use fast_gate_queue::{Cap, Queue};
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
    let root = match fast_gate_git::Repo::open(&loaded.root) {
        Ok(repo) => repo.top,
        Err(error) if error.code.id == fast_gate_diag::codes::git::NOT_A_REPO.id => {
            loaded.root.canonicalize().map_err(|error| {
                Diagnostic::error(
                    &config_code::UNREADABLE,
                    format!("the project root could not be resolved: {error}"),
                )
            })?
        }
        Err(error) => return Err(Failure::from(error)),
    };
    Ok(Project {
        id: id.as_str().to_owned(),
        cap,
        checkout_cap,
        root,
    })
}

/// Whether loading failed only because no fast-gate.toml was found.
fn no_config(faults: &[Diagnostic]) -> bool {
    !faults.is_empty()
        && faults
            .iter()
            .all(|d| d.code.id == config_code::NOT_FOUND.id)
}

/// A git repository with no fast-gate.toml: the queue serves any command, so its project is the
/// repository, named by its git common folder, with no cap.
fn bare(cwd: &std::path::Path) -> Result<Project, Failure> {
    let repo = fast_gate_git::Repo::open(cwd)?;
    Ok(Project {
        id: ProjectId::from_git_common_dir(&repo.common_dir()?)
            .as_str()
            .to_owned(),
        root: repo.top,
        cap: Cap::default(),
        checkout_cap: Cap::default(),
    })
}

fn caps(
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
    };
    let read = |share: &fast_gate_config::project::ShareSection| -> Result<Cap, Failure> {
        let threads = resolve(share.cpu.as_ref(), Unit::Threads, u64::from(budget.threads))?;
        let memory = resolve(share.memory.as_ref(), Unit::Memory, budget.memory)?;
        Ok(Cap {
            threads: threads.map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
            memory,
        })
    };
    let project = read(&project)?;
    let checkout = read(&checkout)?;
    let cap = clamp(project, machine);
    let local = clamp(checkout, machine.strictest(cap));
    if cap != project || local != checkout {
        warnings.push(Diagnostic::warning(
            &code::SHARE_CLAMPED,
            "the configured project or checkout share was reduced to its enclosing budget",
        ));
    }
    Ok((cap, local))
}

/// Keep absent dimensions absent: a cap alone must not freeze machine budget into the plan.
fn clamp(request: Cap, ceiling: Cap) -> Cap {
    Cap {
        threads: request
            .threads
            .map(|n| ceiling.threads.map_or(n, |c| c.min(n))),
        memory: request
            .memory
            .map(|n| ceiling.memory.map_or(n, |c| c.min(n))),
    }
}

/// One `[share]` value as a count of `total`, or `None` when it is unset.
fn resolve(
    value: Option<&Sourced<String>>,
    unit: Unit,
    total: u64,
) -> Result<Option<u64>, Failure> {
    let Some(v) = value else {
        return Ok(None);
    };
    match parse(&v.value, unit) {
        Ok(a) => Ok(Some(a.of(total))),
        Err(why) => Err(Diagnostic::error(&code::BAD_AMOUNT, format!("`{}`: {why}", v.key)).into()),
    }
}
