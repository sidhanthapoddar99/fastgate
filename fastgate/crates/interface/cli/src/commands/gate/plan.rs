//! Collect one Git inventory for the native and test selectors.

use crate::commands::{
    native_check::{
        Kind,
        no_tool::NoTool,
        pick::{self, ChangedConfigs},
    },
    plan,
};
use crate::frame::spec::Failure;
use crate::runview::{self, Picked};
use crate::selection::unseen::{Seen, Sight};
use clap::ArgMatches;
use fastgate_base::started::Mark;
use fastgate_diag::Diagnostic;
use fastgate_lint::inputs::snapshot::Snapshot;
use fastgate_workspace::boundary::Tracking;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::{Changed, Inventory, Repo};
use fastgate_workspace::select::Rung;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

mod not_asked;
#[cfg(test)]
mod tests;

/// How long the check that the config files are as they were may list folders for includes.
const CONFIG_LIMIT: Duration = Duration::from_secs(4);

pub(super) enum Mode<'a> {
    Changed,
    Delta(&'a str),
    All,
    Test(Vec<String>),
}

impl<'a> Mode<'a> {
    pub(super) fn from(args: &'a ArgMatches) -> Self {
        if let Some(names) = args.get_many::<String>("test-target") {
            Self::Test(names.cloned().collect())
        } else if args.get_flag("test-all") {
            Self::Test(Vec::new())
        } else if args.get_flag("all") {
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
    /// Taken before the checkout was read for these inputs: while it is quiet, nothing that this
    /// process started can have moved one of them.
    pub(super) mark: Mark,
    pub(super) loaded: Loaded,
    /// The config the native rungs check with: each `tsc` unit on its chosen checker, and every
    /// unit that keeps state checking with none. The test rung's jobs load the project themselves
    /// and must agree with `loaded`, so only these rungs see it.
    pub(super) checked: Loaded,
    pub(super) repo: Repo,
    scope: Scope,
    /// The commit checked out, asked once for these inputs.
    head: OnceLock<Option<String>>,
    /// What the gate's test selection found out about the files that Git does not list, for each
    /// selection after it.
    pub(super) seen: Option<Seen>,
}

enum Scope {
    Changed(Box<Changed>, Inventory),
    /// Every file that Git tracks, and those that are new.
    All {
        tracked: Vec<String>,
        new: Vec<String>,
    },
}

#[derive(serde::Serialize)]
struct ChangedPaths<'a> {
    inside: &'a [String],
    outside: &'a [String],
    tracked_link: Option<&'a str>,
    hidden: Option<&'a str>,
    skipped_untracked: usize,
}

/// One gate's selection: its inputs and the test plan made from them. The supervisor makes it while
/// it holds the checkout lock and keeps it for the whole gate; its worker verifies it.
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
        sight: Sight<'_>,
    ) -> Result<Self, Failure> {
        let mut inputs = Inputs::select(loaded, repo, mode)?;
        if let Sight::Save(seen) = sight {
            inputs.seen = seen.cloned();
        }
        let tests = inputs.tests(mode);
        if let Ok(tests) = &tests {
            inputs.seen.clone_from(&tests.seen);
        }
        Ok(Self { inputs, tests })
    }
}

impl Inputs {
    /// Fails when the config is not the one that the gate began with.
    pub(super) fn same_config(&self, args: &ArgMatches) -> Result<(), Failure> {
        if self.loaded.unchanged(Instant::now() + CONFIG_LIMIT) {
            return Ok(());
        }
        // A file that cannot be shown to be as it was may still say the same.
        self.config_again(args).map(drop)
    }

    fn config_again(&self, args: &ArgMatches) -> Result<Loaded, Failure> {
        let loaded = crate::selection::load(args)?;
        let (now, then) = (&loaded, &self.loaded);
        if now.root != then.root
            || now.project != then.project
            || now.consulted_files != then.consulted_files
        {
            return Err(super::supervisor::fault(
                "the gate config changed while the ladder ran",
            ));
        }
        Ok(loaded)
    }

    /// The inputs as they are now: the config, which must not have changed since the ladder
    /// began, and the tree, compared with Git again, so a later rung checks a file saved while an
    /// earlier one ran.
    ///
    /// The tree is compared with the commit this gate resolved as its base when it began, not
    /// with the reference again: a commit made meanwhile would otherwise move the base and hide
    /// the files it holds. A base that is no longer HEAD's ancestor is a fault.
    pub(super) fn current(&self, args: &ArgMatches, mode: &Mode<'_>) -> Result<Self, Failure> {
        let loaded = self.config_again(args)?;
        self.repo.list_again()?;
        let repo = Repo::open(&loaded.root)?;
        let mut current = Self::select_at(loaded, repo, self.base().or(mode.reference()))?;
        current.seen.clone_from(&self.seen);
        if current.base() != self.base() {
            return Err(super::supervisor::fault(
                "the gate's comparison base is no longer an ancestor of HEAD",
            ));
        }
        Ok(current)
    }

    /// The check rung's own checks of the tree, against the tracked files still on disk.
    pub(super) fn check(&self) -> Result<crate::frame::spec::Outcome, Failure> {
        let tracked = self.repo.tracked_on_disk()?;
        Ok(crate::commands::check::gate(
            &self.loaded,
            &tracked,
            self.files(),
        ))
    }

    /// The files that this gate answers for: those of the change, or every one.
    fn files(&self) -> impl Iterator<Item = (&str, Tracking)> {
        let (paths, untracked, new) = match &self.scope {
            Scope::Changed(changed, _) => (&changed.paths, Some(&changed.untracked), &[][..]),
            Scope::All { tracked, new } => (tracked, None, &new[..]),
        };
        let paths = paths.iter().map(move |path| {
            let new = untracked.is_some_and(|files| files.contains(path));
            (path.as_str(), Tracking::of(new))
        });
        paths.chain(new.iter().map(|path| (path.as_str(), Tracking::Untracked)))
    }

    fn sight(&self) -> Sight<'_> {
        let first = self.seen.as_ref();
        first.map_or(Sight::Gate, |seen| Sight::Save(Some(seen)))
    }

    fn place(&self) -> (&Loaded, &Repo, Sight<'_>) {
        (&self.checked, &self.repo, self.sight())
    }

    /// The scope step: the changed paths and the inventory from one Git comparison, or every
    /// tracked file. Opening the repository asks Git only where it is, so a caller can lock the
    /// checkout between the two and select under the lock.
    pub(super) fn select(loaded: Loaded, repo: Repo, mode: &Mode<'_>) -> Result<Self, Failure> {
        Self::select_at(loaded, repo, mode.reference())
    }

    /// The scope step against `reference`, or over every tracked file when there is none.
    fn select_at(loaded: Loaded, repo: Repo, reference: Option<&str>) -> Result<Self, Failure> {
        let mark = Mark::now();
        runview::keep_indexes(&loaded, &repo);
        let mut checked = loaded.clone();
        crate::selection::cold(&mut checked);
        let scope = match reference {
            Some(reference) => {
                let (changed, inventory) = repo
                    .changed_inventory(reference, |path| loaded.compiled.ignores_untracked(path))?;
                Scope::Changed(Box::new(changed), inventory)
            }
            None => {
                // The listing of the gate's look at the files, which the binding, the native picks
                // and the first look at the stored passes read too.
                repo.listing()?;
                Scope::All {
                    tracked: repo.tracked()?,
                    new: repo.first_new()?,
                }
            }
        };
        Ok(Self {
            mark,
            loaded,
            checked,
            repo,
            scope,
            head: OnceLock::new(),
            seen: None,
        })
    }

    /// Whether changes select the checks, and not every unit that runs by itself.
    pub(super) fn picks_changes(&self) -> bool {
        matches!(self.scope, Scope::Changed(..))
    }

    /// The commit checked out, or `None` on a branch with no commit yet.
    pub(super) fn head(&self) -> Result<Option<&str>, Failure> {
        if let Some(head) = self.head.get() {
            return Ok(head.as_deref());
        }
        let head = self.repo.head()?;
        Ok(self.head.get_or_init(|| head).as_deref())
    }

    /// The config a native rung checks `pick` with: each `tsc` unit it picked on its chosen
    /// checker, checking with no state, and the notes that choice gives.
    pub(super) fn chosen(
        &self,
        pick: &pick::Pick,
    ) -> Result<(Loaded, crate::selection::Chosen), Failure> {
        let mut checked = self.checked.clone();
        let chosen = crate::selection::checkers(&mut checked, &pick.names())?;
        crate::selection::cold(&mut checked);
        Ok((checked, chosen))
    }

    pub(super) fn native(&self, kind: Kind) -> Result<pick::Pick, Failure> {
        pick::require_automatic(kind, &self.checked)?;
        match &self.scope {
            Scope::Changed(changed, inventory) => {
                pick::gate_pick(kind, self.place(), changed, inventory)
                    .and_then(|pick| pick.require_gate_coverage(&self.checked))
            }
            Scope::All { tracked, .. } => {
                let files = self.repo.first_files()?;
                Ok(pick::full(kind, &self.checked, &files, tracked))
            }
        }
    }

    pub(super) fn native_pair(&self) -> Result<[pick::Pick; 2], Failure> {
        for kind in [Kind::Lint, Kind::Typecheck] {
            pick::require_automatic(kind, &self.checked)?;
        }
        match &self.scope {
            Scope::Changed(changed, inventory) => {
                let [lint, types] = pick::pair(self.place(), changed, inventory)?;
                Ok([
                    lint.require_gate_coverage(&self.checked)?,
                    types.require_gate_coverage(&self.checked)?,
                ])
            }
            Scope::All { tracked, .. } => {
                let files = self.repo.first_files()?;
                Ok([
                    pick::full(Kind::Lint, &self.checked, &files, tracked),
                    pick::full(Kind::Typecheck, &self.checked, &files, tracked),
                ])
            }
        }
    }

    pub(super) fn tests(&self, mode: &Mode<'_>) -> Result<Picked, Failure> {
        let picked = self.pick_tests(mode)?;
        picked.require_available_resources(&self.loaded)?;
        Ok(picked)
    }

    fn pick_tests(&self, mode: &Mode<'_>) -> Result<Picked, Failure> {
        let loaded = &self.loaded;
        if let Mode::Test(names) = mode
            && !names.is_empty()
        {
            let mut picked = runview::named(loaded, names)?;
            let typed = picked.targets.clone();
            runview::covered::leave_out(loaded, &mut picked, &typed);
            return Ok(picked);
        }
        let names: Vec<_> = runview::automatic_tests(loaded).cloned().collect();
        if names.is_empty() {
            return Err(super::supervisor::fault(
                "the config has no test that runs without being asked for",
            ));
        }
        if let Scope::Changed(changed, inventory) = &self.scope {
            let made = plan::changed_from(
                loaded,
                mode.reference().expect("a change base"),
                Rung::Test,
                &self.repo,
                (**changed).clone(),
                Some(&inventory.tracked),
                (None, &BTreeMap::new(), self.sight()),
            )?;
            Ok(runview::from_changed(loaded, made))
        } else {
            let mut picked = runview::named(loaded, &names)?;
            picked.header = "the whole project".into();
            runview::covered::leave_out(loaded, &mut picked, &[]);
            Ok(picked)
        }
    }

    /// The command units on `rungs` that this gate's scope selects, or `None` when it selects none.
    /// They come from the plan, which also counts the files Git does not show, as the test rung's
    /// targets do, and the native units whose own config files changed, on any rung, so a command
    /// that follows one runs. `configs` holds those units when a native pick already found them.
    /// A command unit gives way only to another command unit that covers it and runs, as a test
    /// target does: a native unit's cover speaks for that unit, not for the command.
    pub(super) fn commands(
        &self,
        mode: &Mode<'_>,
        rungs: &[Rung],
        configs: Option<&ChangedConfigs>,
    ) -> Result<Option<Picked>, Failure> {
        if !rungs
            .iter()
            .any(|&rung| runview::automatic(&self.loaded, rung).next().is_some())
        {
            return Ok(None);
        }
        let found;
        let configs = match (configs, &self.scope) {
            (Some(configs), _) => configs,
            (None, Scope::Changed(changed, inventory)) => {
                found = pick::changed_configs_of(&self.loaded, &self.repo, changed, inventory)?;
                &found
            }
            (None, Scope::All { .. }) => &BTreeMap::new(),
        };
        let mut all: Option<Picked> = None;
        for &rung in rungs {
            let Some(picked) = self.commands_on(mode, rung, configs)? else {
                continue;
            };
            all = Some(match all {
                Some(mut all) => {
                    all.targets.extend(picked.targets);
                    all.reasons.extend(picked.reasons);
                    all.left_out.extend(picked.left_out);
                    all
                }
                None => picked,
            });
        }
        let Some(mut picked) = all else {
            return Ok(None);
        };
        let mut seen = std::collections::BTreeSet::new();
        picked.targets.retain(|name| seen.insert(name.clone()));
        let mut listed = std::collections::BTreeSet::new();
        picked
            .left_out
            .retain(|(name, _)| !seen.contains(name) && listed.insert(name.clone()));
        runview::covered::leave_out(&self.loaded, &mut picked, &[]);
        Ok(Some(picked).filter(|picked| !picked.targets.is_empty()))
    }

    /// The check units that this gate's changes pass over in their own boundary.
    pub(super) fn passed_over(&self, mode: &Mode<'_>) -> Result<Vec<Diagnostic>, Failure> {
        let (Scope::Changed(changed, inventory), Some(reference), false) =
            (&self.scope, mode.reference(), mode.test_only())
        else {
            return Ok(Vec::new());
        };
        plan::passed_over(
            (&self.loaded, &self.repo),
            (
                &[Rung::Format, Rung::Lint, Rung::Typecheck, Rung::Check],
                &[],
            ),
            reference,
            (changed, inventory),
            self.sight(),
        )
    }

    /// The code of this gate that no tool looks at, although nobody wrote so.
    pub(super) fn no_tool(&self, mode: &Mode<'_>) -> NoTool {
        match &self.scope {
            _ if mode.test_only() => NoTool::default(),
            Scope::All { .. } => NoTool::everywhere(&self.loaded),
            Scope::Changed(..) => NoTool::among(&self.loaded, self.files()),
        }
    }

    fn commands_on(
        &self,
        mode: &Mode<'_>,
        rung: Rung,
        configs: &ChangedConfigs,
    ) -> Result<Option<Picked>, Failure> {
        let loaded = &self.loaded;
        let names: Vec<_> = runview::automatic(loaded, rung).cloned().collect();
        if names.is_empty() {
            return Ok(None);
        }
        let picked = if let Scope::Changed(changed, inventory) = &self.scope {
            let made = plan::changed_from(
                loaded,
                mode.reference().expect("a change base"),
                rung,
                &self.repo,
                (**changed).clone(),
                Some(&inventory.tracked),
                (None, configs, self.sight()),
            )?;
            let covered: Vec<_> = made
                .plan
                .covered
                .iter()
                .map(|c| c.target.name.clone())
                .collect();
            let mut picked = runview::from_changed(loaded, made);
            picked.targets.extend(covered);
            picked.targets.retain(|name| names.contains(name));
            picked
                .left_out
                .retain(|(name, _)| !picked.targets.contains(name));
            picked
        } else {
            runview::named(loaded, &names)?
        };
        Ok(Some(picked))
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

    /// The digest a gate worker must reproduce before it runs: the checkout, its HEAD and
    /// index, the selection and the bytes of every changed and config file.
    pub(super) fn binding(&self, tests: Option<&Picked>) -> Result<String, Failure> {
        let head = self.head()?;
        let all_changes = match (&self.scope, &head) {
            (Scope::All { .. }, Some(head)) => {
                Some(self.repo.changed_since_listed(head, |_| false)?)
            }
            _ => None,
        };
        let changed = match &self.scope {
            Scope::Changed(changed, _) => Some(&**changed),
            Scope::All { .. } => all_changes.as_ref(),
        };
        let snapshot = self.snapshot(changed)?;
        let index = Sha256::digest(self.repo.index_entries()?);
        let bytes = serde_json::to_vec(&(
            &self.loaded.root,
            &self.loaded.project,
            (!self.loaded.project.resource.is_empty()).then(|| self.loaded.container_memory()),
            head,
            &index[..],
            self.base(),
            changed.map(|changed| ChangedPaths {
                inside: &changed.paths,
                outside: &changed.outside,
                tracked_link: changed.tracked_link.as_deref(),
                hidden: changed.hidden.as_ref().map(|hidden| hidden.path.as_str()),
                skipped_untracked: changed.skipped_untracked,
            }),
            snapshot,
            tests.map(|picked| (&picked.targets, &picked.rust_scopes)),
        ))
        .map_err(|error| super::supervisor::fault(error.to_string()))?;
        Ok(fastgate_base::hex::encode(Sha256::digest(bytes)))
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
