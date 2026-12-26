//! The project a run belongs to: its ID, which the queue takes turns by. A git repository
//! without a config is a project too.

use crate::commands::load_args::load_options;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, Severity, codes::config as config_code};
use fastgate_store::ProjectId;
use fastgate_workspace::config::{Find, Loaded, find, load, project_id_hint};
use fastgate_workspace::git::Repo;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub(crate) struct Project {
    pub id: ProjectId,
    /// The project root, which the queue shows as the run's worktree.
    pub root: PathBuf,
}

/// Resolve the project once with the same arguments and environment as plan and run.
pub(crate) fn project(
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
                _ => faulty(&options.find, faults, warnings),
            };
        }
    };
    warnings.extend(loaded.warnings.iter().cloned());
    let checkout = Checkout::new(&loaded.root);
    let id = crate::runview::project_id_with(&loaded, || Ok(checkout.repo()?.common_dir()?))?;
    let root = checkout.folder(&loaded)?;
    Ok(Project { id, root })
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
        self.folder_at(&loaded.root)
    }

    /// The checkout's top folder, or `root` itself when it is outside Git.
    pub(crate) fn folder_at(&self, root: &Path) -> Result<PathBuf, Failure> {
        Ok(match self.repo() {
            Ok(repo) => repo.top.clone(),
            Err(error) if error.code.id == fastgate_diag::codes::git::NOT_A_REPO.id => {
                root.canonicalize().map_err(|error| {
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

/// A project whose config exists in the current form, but failed to load (for example a faulty
/// boundary): `queue exec` only needs the project's identity and folder, so it warns and goes on.
/// A missing explicit `--config` or an old-form `fastgate.toml` still stops.
fn faulty(
    how: &Find,
    faults: Vec<Diagnostic>,
    warnings: &mut Vec<Diagnostic>,
) -> Result<Project, Failure> {
    if no_config(&faults)
        || faults
            .iter()
            .any(|d| d.code.id == config_code::OLD_LAYOUT.id)
    {
        return Err(Failure(faults));
    }
    let Ok((root, file)) = find(how) else {
        return Err(Failure(faults));
    };
    let checkout = Checkout::new(&root);
    let named = project_id_hint(&root, &file);
    let id = match named.as_deref().and_then(|id| ProjectId::explicit(id).ok()) {
        Some(id) => id,
        None => ProjectId::from_git_common_dir(&checkout.repo()?.common_dir()?),
    };
    let root = checkout.folder_at(&root)?;
    warnings.extend(faults.into_iter().map(|d| Diagnostic {
        severity: Severity::Warning,
        ..d
    }));
    Ok(Project { id, root })
}

/// Whether loading failed only because the folder has no config.
fn no_config(faults: &[Diagnostic]) -> bool {
    !faults.is_empty()
        && faults
            .iter()
            .all(|d| d.code.id == config_code::NOT_FOUND.id)
}

/// A git repository without a config: the queue serves any command, so its project is the
/// repository, named by its git common folder.
fn bare(cwd: &std::path::Path) -> Result<Project, Failure> {
    let repo = fastgate_workspace::git::Repo::open(cwd)?;
    Ok(Project {
        id: ProjectId::from_git_common_dir(&repo.common_dir()?),
        root: repo.top,
    })
}

#[cfg(test)]
mod tests {
    use super::Checkout;

    #[test]
    fn a_failed_open_is_tried_again_and_a_success_is_kept() {
        let dir = tempfile::tempdir().expect("temp");
        let checkout = Checkout::new(dir.path());
        assert!(checkout.repo().is_err());
        let init = fastgate_base::test_git::command(dir.path())
            .args(["init", "-q"])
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
