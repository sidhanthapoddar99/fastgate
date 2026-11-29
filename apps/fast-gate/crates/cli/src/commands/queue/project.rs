//! The project a run belongs to: its ID, which the queue takes turns by, and the cap its
//! `[share]` sets. A git repository with no fast-gate.toml is a project too, with no cap.

use crate::frame::spec::Failure;
use fast_gate_config::amount::{Unit, parse};
use fast_gate_config::de::Sourced;
use fast_gate_config::{Find, LoadOptions, Loaded, load};
use fast_gate_diag::Diagnostic;
use fast_gate_diag::codes::{config as config_code, queue as code};
use fast_gate_home::{Home, ProjectId};
use fast_gate_queue::{Cap, Queue};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub struct Project {
    pub id: String,
    /// The project root, which the queue shows as the run's worktree.
    pub root: PathBuf,
    pub cap: Cap,
}

/// The project around the current folder. Its config is read with no variables or flags: only
/// its ID and its share matter here.
pub fn project(
    queue: &Queue,
    home: &Home,
    warnings: &mut Vec<Diagnostic>,
) -> Result<Project, Failure> {
    let cwd = std::env::current_dir().map_err(|e| {
        Diagnostic::error(
            &fast_gate_diag::codes::cli::INTERNAL,
            format!("the current folder could not be read: {e}"),
        )
    })?;
    let options = LoadOptions {
        find: Find::Upward(cwd.clone()),
        home: Some(home.root().to_path_buf()),
        env: BTreeMap::new(),
        flags: Vec::new(),
    };
    let loaded = match load(&options) {
        Ok(loaded) => loaded,
        Err(faults) if no_config(&faults) => return bare(&cwd),
        Err(faults) => return Err(Failure(faults)),
    };
    warnings.extend(loaded.warnings.iter().cloned());
    Ok(Project {
        id: id(&loaded)?.as_str().to_owned(),
        cap: cap(queue, &loaded)?,
        root: loaded.root,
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
    })
}

/// `project.id`, else the ID of the git common folder, so every worktree of a repository shares it.
fn id(loaded: &Loaded) -> Result<ProjectId, Failure> {
    if let Some(id) = &loaded.project.project.id {
        return Ok(ProjectId::explicit(&id.value)?);
    }
    let repo = fast_gate_git::Repo::open(&loaded.root)?;
    Ok(ProjectId::from_git_common_dir(&repo.common_dir()?))
}

/// `[share]`, resolved against fast-gate's budget on this machine.
pub(crate) fn cap(queue: &Queue, loaded: &Loaded) -> Result<Cap, Failure> {
    let share = &loaded.project.share;
    if share.cpu.is_none() && share.memory.is_none() {
        return Ok(Cap::default());
    }
    let budget = queue.limits.budget(&queue.machine()?)?;
    let threads = resolve(share.cpu.as_ref(), Unit::Threads, u64::from(budget.threads))?;
    let memory = resolve(share.memory.as_ref(), Unit::Memory, budget.memory)?;
    Ok(Cap {
        threads: threads.map(|t| u32::try_from(t).unwrap_or(u32::MAX)),
        memory,
    })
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
