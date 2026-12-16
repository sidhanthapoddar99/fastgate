//! The project a run belongs to: its ID, which the queue takes turns by, and the cap its
//! `[share]` sets. A git repository with no fastgate.toml is a project too, with no cap.

use crate::commands::load_args::load_options;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_base::amount::{Amount, Unit, parse};
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::{config as config_code, queue as code};
use fastgate_queue::Queue;
use fastgate_schedule::Cap;
use fastgate_store::ProjectId;
use fastgate_workspace::config::de::Sourced;
use fastgate_workspace::config::{Find, Loaded, load};
use fastgate_workspace::git::Repo;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub(crate) struct Project {
    pub id: String,
    /// The project root, which the queue shows as the run's worktree.
    pub root: PathBuf,
    pub cap: Cap,
    pub checkout_cap: Cap,
}

/// Resolve the project once with the same arguments and environment as plan and run.
pub(crate) fn project(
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
    let checkout = Checkout::new(&loaded.root);
    let id = crate::runview::project_id_with(&loaded, || Ok(checkout.repo()?.common_dir()?))?;
    let (cap, checkout_cap) = caps(queue, &loaded, warnings)?;
    let root = checkout.folder(&loaded)?;
    Ok(Project {
        id: id.as_str().to_owned(),
        cap,
        checkout_cap,
        root,
    })
}

/// The Git checkout that holds a project root, opened once per process, so every step of one
/// command reads the same answer from one `git` call. A failed open is not kept: the next step
/// tries again, as it would have with its own open, so a passing failure costs one step only.
pub(crate) struct Checkout {
    root: PathBuf,
    repo: OnceLock<Repo>,
}

impl Checkout {
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            repo: OnceLock::new(),
        }
    }

    /// The checkout, opened on the first use that succeeds. The open is the process's own, which
    /// the runners' readers of the files share.
    pub(crate) fn repo(&self) -> fastgate_diag::Result<&Repo> {
        if let Some(repo) = self.repo.get() {
            return Ok(repo);
        }
        let repo = Repo::open_kept(&self.root)?;
        Ok(self.repo.get_or_init(|| repo))
    }

    /// Whether Git says that this is a linked worktree. A folder outside Git costs no Git call.
    pub(crate) fn linked(&self) -> bool {
        let repo = fastgate_workspace::git::in_a_checkout(&self.root).then(|| self.repo());
        matches!(repo, Some(Ok(repo)) if repo.linked().unwrap_or(false))
    }

    /// The checkout's top folder, or the project root itself when it is outside Git.
    pub(crate) fn folder(&self, loaded: &Loaded) -> Result<PathBuf, Failure> {
        Ok(match self.repo() {
            Ok(repo) => repo.top.clone(),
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
    let project = share(&project)?;
    let checkout = share(&checkout)?;
    if budget.clamps(project, checkout) {
        warnings.push(Diagnostic::warning(
            &code::SHARE_CLAMPED,
            "the configured project or checkout share was reduced to its enclosing budget",
        ));
    }
    Ok((project, checkout))
}

fn share(share: &fastgate_workspace::config::project::ShareSection) -> Result<Cap, Failure> {
    let threads = limit(share.cpu.as_ref(), Unit::Threads)?;
    let memory = limit(share.memory.as_ref(), Unit::Memory)?;
    Ok(Cap::from_amounts(threads, memory))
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

#[cfg(test)]
mod tests {
    use super::Checkout;

    #[test]
    fn a_failed_open_is_tried_again_and_a_success_is_kept() {
        let dir = tempfile::tempdir().expect("temp");
        let checkout = Checkout::new(dir.path());
        assert!(checkout.repo().is_err());
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .status()
            .expect("git");
        assert!(init.success());
        let first = checkout
            .repo()
            .expect("opened once the checkout exists")
            .top
            .clone();
        std::fs::remove_dir_all(dir.path().join(".git")).expect("remove");
        assert_eq!(checkout.repo().expect("kept").top, first);
    }
}
