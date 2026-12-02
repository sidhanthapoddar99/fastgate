//! Collect one Git inventory for the native and test selectors.

use crate::commands::{
    native_check::{Kind, pick},
    plan,
};
use crate::frame::spec::Failure;
use crate::runview::{self, Picked};
use clap::ArgMatches;
use fast_gate_config::Loaded;
use fast_gate_git::{Changed, Inventory, Repo};
use fast_gate_lint::inputs::snapshot::Snapshot;
use fast_gate_select::{Rung, SelectionKind};

pub(super) enum Mode<'a> {
    Changed,
    Delta(&'a str),
    All,
}

impl<'a> Mode<'a> {
    pub(super) fn from(args: &'a ArgMatches) -> Self {
        if args.get_flag("all") {
            Self::All
        } else if let Some(base) = args.get_one::<String>("delta") {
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
        }
    }

    pub(super) fn reference(&self) -> Option<&str> {
        match self {
            Self::Changed => Some("HEAD"),
            Self::Delta(base) => Some(base),
            Self::All => None,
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
    All {
        tracked: Vec<String>,
        files: Vec<String>,
    },
}

#[derive(serde::Serialize)]
struct ChangedPaths<'a> {
    inside: &'a [String],
    outside: &'a [String],
    tracked_link: Option<&'a str>,
    skipped_untracked: usize,
}

impl Inputs {
    pub(super) fn load(args: &ArgMatches, mode: &Mode<'_>) -> Result<Self, Failure> {
        let loaded = crate::selection::load(args)?;
        let repo = Repo::open(&loaded.root)?;
        let scope = match mode.reference() {
            Some(reference) => {
                let (changed, inventory) = repo
                    .changed_inventory(reference, |path| loaded.compiled.ignores_untracked(path))?;
                Scope::Changed(changed, inventory)
            }
            None => Scope::All {
                tracked: repo.tracked()?,
                files: repo.files()?,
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
            }
            Scope::All { tracked, files } => pick::full(kind, &self.loaded, files, tracked),
        }
    }

    pub(super) fn tests(&self, mode: &Mode<'_>) -> Result<Picked, Failure> {
        let loaded = &self.loaded;
        let mut names = loaded
            .config
            .model
            .targets
            .iter()
            .filter(|(name, target)| {
                target.rung == Rung::Test
                    && target.selection != SelectionKind::OptIn
                    && loaded.config.runs.contains_key(*name)
            })
            .map(|(name, _)| name.clone())
            .peekable();
        if names.peek().is_none() {
            return Err(super::supervisor::fault(
                "the config declares no default or affected test target",
            ));
        }
        let Scope::Changed(changed, inventory) = &self.scope else {
            return runview::named(loaded, &names.collect::<Vec<_>>());
        };
        let made = plan::changed_from(
            loaded,
            &loaded.compiled,
            mode.reference().expect("a change base"),
            Rung::Test,
            &self.repo,
            changed.clone(),
            Some(&inventory.tracked),
        )?;
        Ok(runview::from_plan(
            loaded,
            &made.plan,
            made.header,
            made.base,
        ))
    }

    pub(super) fn tracked(&self) -> &[String] {
        match &self.scope {
            Scope::Changed(_, inventory) => &inventory.tracked,
            Scope::All { tracked, .. } => tracked,
        }
    }

    pub(super) fn base(&self) -> Option<&str> {
        match &self.scope {
            Scope::Changed(changed, _) => Some(&changed.base),
            Scope::All { .. } => None,
        }
    }

    pub(super) fn seal(&self, tests: Option<&Picked>) -> Result<String, Failure> {
        let mut paths = self.watch_paths();
        paths.sort();
        paths.dedup();
        let snapshot =
            Snapshot::take(&self.loaded.root, &paths).map_err(super::supervisor::fault)?;
        let bytes = serde_json::to_vec(&(
            &self.loaded.root,
            &self.loaded.project,
            self.repo.head()?,
            self.base(),
            self.tracked(),
            self.changes(),
            snapshot,
            tests.map(|picked| &picked.targets),
        ))
        .map_err(|error| super::supervisor::fault(error.to_string()))?;
        Ok(super::super::audit::digest(&bytes))
    }

    fn changes(&self) -> Option<ChangedPaths<'_>> {
        match &self.scope {
            Scope::Changed(changed, _) => Some(ChangedPaths {
                inside: &changed.paths,
                outside: &changed.outside,
                tracked_link: changed.tracked_link.as_deref(),
                skipped_untracked: changed.skipped_untracked,
            }),
            Scope::All { .. } => None,
        }
    }

    fn watch_paths(&self) -> Vec<String> {
        let mut paths = self.tracked().to_vec();
        match &self.scope {
            Scope::Changed(changed, _) => {
                paths.extend(changed.paths.iter().cloned());
                paths.extend(
                    changed
                        .outside
                        .iter()
                        .map(|name| self.repo.top.join(name).display().to_string()),
                );
            }
            Scope::All { files, .. } => paths.extend(files.iter().cloned()),
        }
        paths.extend(
            self.loaded
                .consulted_files
                .keys()
                .map(|file| file.display().to_string()),
        );
        paths
    }
}
