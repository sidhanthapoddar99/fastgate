//! Carry the lint rung's Clippy passes to the typecheck rung of one gate run: the verdict of an
//! exact twin invocation, and the modules a passing lint Clippy type-checked.

use super::super::{
    Kind,
    coverage::lends,
    pick::Pick,
    probe::Observation,
    worker::{self, Borrowed, Scoped, SharedCheck},
};
use crate::frame::spec::Failure;
use fastgate_diag::findings::{Status, UnitResult};
use fastgate_lint::Scope;
use fastgate_lint::inputs::{receipt::FileReceipt, snapshot::Snapshot};
use fastgate_workspace::check::Tool;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::keys::target::CacheInputs;
use fastgate_workspace::git::Repo;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::commands) struct SharedClippy<'a> {
    lint: &'a Pick,
    scope: Scoped<'a>,
    aliases: BTreeMap<&'a str, &'a str>,
    /// The lint units whose pass also answers for the typecheck rung.
    providers: BTreeSet<&'a str>,
    evidence: Option<Evidence>,
    /// Whether a rung kept a pass that this evidence proved part of, by credit or by a shared
    /// twin run, so the gate confirms the evidence again after the rung's later work.
    pub(in crate::commands::native_check) lent: bool,
    /// Whether a process may have changed a file since the evidence was last observed. A look
    /// proves the checkout as it was, so a second look proves more only after something ran.
    moved: Cell<bool>,
}

/// The lint selection and every input it saw: one digest of all of it, and the files' identities,
/// which name the file that changed when the digest no longer matches.
pub(super) struct Bound {
    digest: String,
    files: Snapshot,
}

impl Bound {
    pub(super) fn of(
        observed: &Observation,
        loaded: &Loaded,
        pick: &Pick,
        reference: &str,
    ) -> Result<Self, Failure> {
        Ok(Self {
            digest: observed.binding(loaded, pick, reference)?,
            files: observed.baseline().identities.clone(),
        })
    }
}

/// What the lint rung proved, bound to the inputs it saw.
struct Evidence {
    bound: Bound,
    /// The receipt of the files the fresh units read. `None` when only stored passes answered.
    live: Option<FileReceipt>,
    units: Vec<UnitResult>,
    /// Those of `units` whose pass the store holds. It alone knows every file that their builds
    /// read, such as one that Git ignores or a package outside the checkout.
    stored: BTreeSet<String>,
}

impl<'a> SharedClippy<'a> {
    pub(in crate::commands) fn new(
        loaded: &'a Loaded,
        [lint, types]: &'a [Pick; 2],
        scope: Scoped<'a>,
    ) -> Option<Self> {
        let aliases = aliases(loaded, lint, types);
        let providers: BTreeSet<_> = lint
            .jobs(loaded)
            .into_iter()
            .map(|job| job.unit.name.as_str())
            .filter(|name| lends(loaded, name, Kind::Typecheck))
            .collect();
        (!aliases.is_empty() || !providers.is_empty()).then_some(Self {
            lint,
            scope,
            aliases,
            providers,
            evidence: None,
            lent: false,
            moved: Cell::new(false),
        })
    }

    /// Keeps the lint rung's passes that a later rung may take: fresh ones only with a live
    /// receipt, and stored ones, which each [`Self::confirm`] asks the store for again.
    pub(super) fn remember(
        &mut self,
        bound: Bound,
        live: FileReceipt,
        (fresh, answered, mut stored): (Vec<UnitResult>, Vec<UnitResult>, BTreeSet<String>),
    ) {
        let windowed = live.has_window();
        let fresh = fresh.into_iter().filter(|_| windowed);
        let units: Vec<_> = fresh
            .chain(answered)
            .filter(|unit| {
                unit.status() == Status::Passed
                    && unit
                        .stale_build_guard
                        .as_ref()
                        .is_none_or(|guard| !guard.retried)
                    && (self.providers.contains(unit.name())
                        || self.aliases.values().any(|name| *name == unit.name()))
            })
            .collect();
        // The rung observed these inputs after its last tool ended.
        self.moved.set(false);
        if !units.is_empty() {
            stored.retain(|name| units.iter().any(|unit| unit.name() == name));
            self.evidence = Some(Evidence {
                bound,
                live: windowed.then_some(live),
                units,
                stored,
            });
        }
    }

    /// Notes that a rung started a process, which may change a file the evidence covered.
    pub(in crate::commands) fn ran(&self) {
        self.moved.set(true);
    }

    /// Whether a kept rung used this evidence, as coverage or as an exact twin's shared run.
    pub(in crate::commands) fn lent(&self) -> bool {
        self.lent
    }

    /// Fails with what moved unless the evidence still stands: the fresh units' receipt still
    /// verifies and, once a process ran since the evidence was last observed, the lint selection
    /// and every input it bound are as they were and the store still answers each pass it holds.
    /// Such a call observes the files again.
    pub(in crate::commands) fn confirm(
        &self,
        reference: &str,
        loaded: &Loaded,
        repo: &Repo,
    ) -> Result<(), String> {
        let stands = self.stands(reference, loaded, repo);
        let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
        stands.map_err(|why| redactor.apply(&why))
    }

    fn stands(&self, reference: &str, loaded: &Loaded, repo: &Repo) -> Result<(), String> {
        let evidence = self.evidence.as_ref().ok_or("the lint rung kept none")?;
        if let Some(live) = &evidence.live {
            live.verify().map_err(|why| why.to_string())?;
            if live.window_has_fifo().map_err(|why| why.to_string())? {
                return Err("a named pipe is among the files".to_owned());
            }
        }
        if !self.moved.get() {
            return Ok(());
        }
        let unread = |_| "they could not be read again".to_owned();
        let observed = Observation::take(loaded, repo, self.lint, true).map_err(unread)?;
        let bound = Bound::of(&observed, loaded, self.lint, reference).map_err(unread)?;
        if bound.digest != evidence.bound.digest {
            return Err(moved(&bound.files, &evidence.bound.files));
        }
        // Only the lint rung's own look clears the flag, because a caller may hold a plan older than
        // the process that ran.
        let jobs = self.lint.jobs(loaded);
        worker::stand(loaded, &jobs, &observed, self.scope, repo, &evidence.stored)
    }

    /// What the typecheck rung takes from the lint rung: each exact twin's result, once its
    /// evidence is confirmed, and each lint pass that checked a changed source of the rung or, for a
    /// whole run with no typecheck unit, every lint pass. The caller confirms the credit again
    /// after the rung's own work, before it keeps a pass that used it.
    pub(super) fn typecheck(
        &self,
        reference: &str,
        loaded: &Loaded,
        repo: &Repo,
        pick: &Pick,
    ) -> Borrowed<'_> {
        let Some(evidence) = &self.evidence else {
            return Borrowed::default();
        };
        let credit = evidence
            .units
            .iter()
            .filter(|unit| self.providers.contains(unit.name()))
            .filter(|unit| {
                pick.borrows_whole()
                    || pick
                        .gate_sources
                        .iter()
                        .any(|path| unit.covered_paths().contains(path))
            })
            .collect();
        let aliases = self.aliased(loaded, pick, evidence);
        let aliases = if !aliases.is_empty() && self.confirm(reference, loaded, repo).is_ok() {
            aliases
        } else {
            Vec::new()
        };
        Borrowed { aliases, credit }
    }

    fn aliased<'e>(
        &self,
        loaded: &Loaded,
        pick: &Pick,
        evidence: &'e Evidence,
    ) -> Vec<SharedCheck<'e>> {
        let mut shared = Vec::new();
        for job in pick.jobs(loaded) {
            let name = &job.unit.name;
            let Some(original) = self
                .aliases
                .get(name.as_str())
                .and_then(|name| evidence.units.iter().find(|unit| unit.name() == *name))
            else {
                continue;
            };
            let definition = loaded.project.target.get(name);
            let never =
                definition.is_some_and(|unit| unit.value.cache_inputs == CacheInputs::Never);
            if never && original.reused_from().is_some() {
                continue;
            }
            if pick.gate_sources.iter().any(|path| {
                path.ends_with(".rs")
                    && job.unit.from_root(path).is_some()
                    && !original.covered_paths().contains(path)
            }) {
                continue;
            }
            shared.push(SharedCheck {
                original,
                name: name.clone(),
            });
        }
        shared
    }
}

/// The first file that `now` and `before` tell apart, or that the selection itself changed.
fn moved(now: &Snapshot, before: &Snapshot) -> String {
    let changed = now.changed_since(before);
    let gone = before.changed_since(now);
    match changed.first().or(gone.first()) {
        Some(path) => format!("`{path}`"),
        None => "the units, the config or the files they choose from".to_owned(),
    }
}

pub(super) fn aliases<'a>(
    loaded: &'a Loaded,
    lint: &'a Pick,
    types: &'a Pick,
) -> BTreeMap<&'a str, &'a str> {
    if lint.base != types.base
        || lint.paths != types.paths
        || lint.files != types.files
        || lint.tracked != types.tracked
    {
        return BTreeMap::new();
    }
    let sources = lint.jobs(loaded);
    types
        .jobs(loaded)
        .iter()
        .filter_map(|alias| {
            if alias.unit.tool != Tool::Clippy || !matches!(alias.scope, Scope::Full) {
                return None;
            }
            let source = sources.iter().find(|source| {
                matches!(source.scope, Scope::Full)
                    && source.limit == alias.limit
                    && source.unit.same_invocation(alias.unit)
            })?;
            Some((alias.unit.name.as_str(), source.unit.name.as_str()))
        })
        .collect()
}
