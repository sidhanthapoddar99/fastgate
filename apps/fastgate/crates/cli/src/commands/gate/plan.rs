//! Collect one Git inventory for the native and test selectors.

use crate::commands::{
    native_check::{Kind, pick},
    plan,
};
use crate::frame::spec::Failure;
use crate::runview::{self, Picked};
use clap::ArgMatches;
use fastgate_config::Loaded;
use fastgate_git::{Changed, Inventory, Repo};
use fastgate_lint::inputs::snapshot::Snapshot;
use fastgate_select::{Rung, SelectionKind};

#[cfg(test)]
mod tests;

pub(super) enum Mode<'a> {
    Changed,
    Delta(&'a str),
    All,
    Test(Vec<String>),
}

impl<'a> Mode<'a> {
    /// `--delta-git REF` selects exactly as `--delta REF`; only its reuse differs, and the reuse
    /// switch decides that.
    pub(super) fn from(args: &'a ArgMatches) -> Self {
        if let Some(names) = args.get_many::<String>("test-target") {
            Self::Test(names.cloned().collect())
        } else if args.get_flag("test-all") {
            Self::Test(Vec::new())
        } else if args.get_flag("all") {
            Self::All
        } else if let Some(base) = ["delta", "delta-git"]
            .into_iter()
            .find_map(|id| args.get_one::<String>(id))
        {
            Self::Delta(base)
        } else {
            Self::Changed
        }
    }

    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Changed => "changed",
            Self::Delta(_) => "delta",
            Self::All => "all",
            Self::Test(_) => "test",
        }
    }

    pub(super) fn test_only(&self) -> bool {
        matches!(self, Self::Test(_))
    }

    pub(super) fn reference(&self) -> Option<&str> {
        match self {
            Self::Changed => Some("HEAD"),
            Self::Delta(base) => Some(base),
            Self::All | Self::Test(_) => None,
        }
    }
}

pub(super) struct Inputs {
    pub(super) loaded: Loaded,
    pub(super) repo: Repo,
    scope: Scope,
}

enum Scope {
    Changed(Changed, Inventory),
    All { tracked: Vec<String> },
}

#[derive(serde::Serialize)]
struct ChangedPaths<'a> {
    inside: &'a [String],
    outside: &'a [String],
    tracked_link: Option<&'a str>,
    skipped_untracked: usize,
}

/// One gate's selection: its inputs and the test plan made from them. The supervisor makes it while
/// it holds the checkout lock and keeps it for the whole gate; each lane worker makes its own.
pub(super) struct Selection {
    pub(super) inputs: Inputs,
    pub(super) tests: Result<Picked, Failure>,
}

impl Selection {
    /// Select in a repository that is already open. Opening asks Git only where the repository is;
    /// the changed paths, the inventory and the test plan are all read here.
    pub(super) fn make(
        loaded: Loaded,
        repo: Repo,
        mode: &Mode<'_>,
        landing: bool,
    ) -> Result<Self, Failure> {
        let inputs = Inputs::select(loaded, repo, mode)?;
        let tests = inputs.tests(mode, landing);
        Ok(Self { inputs, tests })
    }
}

pub(super) fn cache_policy(args: &ArgMatches, mut loaded: Loaded) -> Loaded {
    if args.get_flag("tree-cache") {
        loaded.enable_tree_cache_for_invocation();
    }
    super::required::configure_fresh(args, &mut loaded);
    loaded
}

impl Inputs {
    pub(super) fn load(args: &ArgMatches, mode: &Mode<'_>) -> Result<Self, Failure> {
        let loaded = cache_policy(args, crate::selection::load(args)?);
        let repo = Repo::open(&loaded.root)?;
        Self::select(loaded, repo, mode)
    }

    /// The scope step: the changed paths and the inventory from one Git comparison, or every
    /// tracked file. Opening the repository asks Git only where it is, so a caller can lock the
    /// checkout between the two and select under the lock.
    pub(super) fn select(loaded: Loaded, repo: Repo, mode: &Mode<'_>) -> Result<Self, Failure> {
        let scope = match mode.reference() {
            Some(reference) => {
                let (changed, inventory) = repo
                    .changed_inventory(reference, |path| loaded.compiled.ignores_untracked(path))?;
                Scope::Changed(changed, inventory)
            }
            None => Scope::All {
                tracked: repo.tracked()?,
            },
        };
        Ok(Self {
            loaded,
            repo,
            scope,
        })
    }

    pub(super) fn native(&self, kind: Kind) -> Result<pick::Pick, Failure> {
        pick::require_automatic(kind, &self.loaded)?;
        match &self.scope {
            Scope::Changed(changed, inventory) => {
                pick::pick(kind, &self.loaded, &self.repo, changed, inventory, None)
                    .and_then(|pick| pick.require_gate_coverage(&self.loaded))
            }
            Scope::All { tracked } => pick::full(kind, &self.loaded, &self.repo.files()?, tracked),
        }
    }

    pub(super) fn native_pair(&self) -> Result<[pick::Pick; 2], Failure> {
        for kind in [Kind::Lint, Kind::Typecheck] {
            pick::require_automatic(kind, &self.loaded)?;
        }
        match &self.scope {
            Scope::Changed(changed, inventory) => {
                let [lint, types] = pick::pair(&self.loaded, &self.repo, changed, inventory)?;
                Ok([
                    lint.require_gate_coverage(&self.loaded)?,
                    types.require_gate_coverage(&self.loaded)?,
                ])
            }
            Scope::All { tracked } => {
                let files = self.repo.files()?;
                Ok([
                    pick::full(Kind::Lint, &self.loaded, &files, tracked)?,
                    pick::full(Kind::Typecheck, &self.loaded, &files, tracked)?,
                ])
            }
        }
    }

    pub(super) fn tests(&self, mode: &Mode<'_>, landing: bool) -> Result<Picked, Failure> {
        let loaded = &self.loaded;
        if let Mode::Test(names) = mode
            && !names.is_empty()
        {
            let picked = runview::named(loaded, names)?;
            return Ok(super::super::land::presubmit::filter_targets(
                loaded, picked,
            ));
        }
        let parity = super::super::land::presubmit::requires_parity(loaded)?;
        let mut names = self
            .automatic_test_names()
            .filter(|name| parity || name.as_str() != "parity")
            .cloned()
            .peekable();
        if names.peek().is_none() {
            return Err(super::supervisor::fault(
                "the config declares no default or affected test target",
            ));
        }
        // A landing keeps its comparison for native checks and the repository hook.
        // Test targets start from the full automatic list and apply presubmit policies.
        if let Scope::Changed(changed, inventory) = &self.scope
            && !landing
        {
            let made = plan::changed_from(
                loaded,
                &loaded.compiled,
                mode.reference().expect("a change base"),
                Rung::Test,
                &self.repo,
                changed.clone(),
                Some(&inventory.tracked),
            )?;
            let picked = runview::from_plan(loaded, &made.plan, made.header, made.base);
            Ok(super::super::land::presubmit::filter_targets(
                loaded, picked,
            ))
        } else {
            let picked = runview::named(loaded, &names.collect::<Vec<_>>())?;
            Ok(super::super::land::presubmit::filter_targets(
                loaded, picked,
            ))
        }
    }

    pub(super) fn automatic_test_names(&self) -> impl Iterator<Item = &String> {
        let config = &self.loaded.config;
        config
            .model
            .targets
            .iter()
            .filter(|(name, target)| {
                target.rung == Rung::Test
                    && target.selection != SelectionKind::OptIn
                    && config.runs.contains_key(*name)
            })
            .map(|(name, _)| name)
    }

    pub(super) fn base(&self) -> Option<&str> {
        match &self.scope {
            Scope::Changed(changed, _) => Some(&changed.base),
            Scope::All { .. } => None,
        }
    }

    pub(super) fn tracked(&self) -> &[String] {
        match &self.scope {
            Scope::Changed(_, inventory) => &inventory.tracked,
            Scope::All { tracked } => tracked,
        }
    }

    /// The digest a lane worker must reproduce before it runs its lane: the checkout, its HEAD and
    /// index, the selection and the bytes of every changed and config file.
    pub(super) fn binding(&self, tests: Option<&Picked>) -> Result<String, Failure> {
        let head = self.repo.head()?;
        let all_changes = match (&self.scope, &head) {
            (Scope::All { .. }, Some(head)) => Some(self.repo.changed_since(head, |_| false)?),
            _ => None,
        };
        let changed = match &self.scope {
            Scope::Changed(changed, _) => Some(changed),
            Scope::All { .. } => all_changes.as_ref(),
        };
        let snapshot = self.snapshot(changed)?;
        let index = super::super::audit::digest(&self.repo.index_entries()?);
        let bytes = serde_json::to_vec(&(
            &self.loaded.root,
            &self.loaded.project,
            super::super::land::presubmit::policies(&self.loaded),
            head,
            index,
            self.base(),
            changed.map(|changed| ChangedPaths {
                inside: &changed.paths,
                outside: &changed.outside,
                tracked_link: changed.tracked_link.as_deref(),
                skipped_untracked: changed.skipped_untracked,
            }),
            snapshot,
            tests.map(|picked| &picked.targets),
        ))
        .map_err(|error| super::supervisor::fault(error.to_string()))?;
        Ok(super::super::audit::digest(&bytes))
    }

    fn snapshot(&self, changed: Option<&Changed>) -> Result<Snapshot, Failure> {
        let mut paths = if let Some(changed) = changed {
            let outside = changed
                .outside
                .iter()
                .map(|name| self.repo.top.join(name).display().to_string());
            changed.paths.iter().cloned().chain(outside).collect()
        } else {
            // With no HEAD, no path has a committed baseline.
            self.repo.file_candidates()?
        };
        paths.extend(
            self.loaded
                .consulted_files
                .keys()
                .map(|file| file.display().to_string()),
        );
        Snapshot::take(&self.loaded.root, &paths).map_err(super::supervisor::fault)
    }
}
