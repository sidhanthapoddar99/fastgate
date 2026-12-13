//! Carry the verdict of an exact Clippy invocation between two rows of one gate run.

use super::super::{pick::Pick, probe::Observation, worker::SharedCheck};
use fastgate_diag::findings::{Status, UnitResult};
use fastgate_lint::{Scope, inputs::receipt::FileReceipt};
use fastgate_workspace::check::Tool;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use std::collections::BTreeMap;

pub(in crate::commands) struct SharedClippy<'a> {
    lint: &'a Pick,
    aliases: BTreeMap<&'a str, &'a str>,
    evidence: Option<Evidence>,
}

struct Evidence {
    binding: String,
    live: FileReceipt,
    units: Vec<UnitResult>,
}

impl<'a> SharedClippy<'a> {
    pub(in crate::commands) fn new(
        loaded: &'a Loaded,
        [lint, types]: &'a [Pick; 2],
    ) -> Option<Self> {
        let aliases = aliases(loaded, lint, types);
        (!aliases.is_empty()).then_some(Self {
            lint,
            aliases,
            evidence: None,
        })
    }

    pub(super) fn remember(
        &mut self,
        binding: String,
        live: FileReceipt,
        mut units: Vec<UnitResult>,
    ) {
        units.retain(|unit| {
            unit.status() == Status::Passed
                && unit
                    .stale_build_guard
                    .as_ref()
                    .is_none_or(|guard| !guard.retried)
                && self.aliases.values().any(|name| *name == unit.name())
        });
        if !units.is_empty() {
            self.evidence = Some(Evidence {
                binding,
                live,
                units,
            });
        }
    }

    pub(super) fn confirm(&self, reference: &str, loaded: &Loaded, repo: &Repo) -> bool {
        let Some(evidence) = &self.evidence else {
            return false;
        };
        let current = Observation::take(loaded, repo, self.lint, true)
            .and_then(|observed| observed.binding(loaded, self.lint, reference));
        current.is_ok_and(|binding| binding == evidence.binding)
            && evidence.live.verify().is_ok()
            && evidence.live.window_has_fifo().is_ok_and(|fifo| !fifo)
    }

    pub(super) fn typecheck(
        &self,
        reference: &str,
        loaded: &Loaded,
        repo: &Repo,
        pick: &Pick,
    ) -> Vec<SharedCheck> {
        let mut shared = Vec::new();
        let Some(evidence) = self
            .evidence
            .as_ref()
            .filter(|_| self.confirm(reference, loaded, repo))
        else {
            return shared;
        };
        for job in pick.jobs(loaded) {
            let name = &job.unit.name;
            let Some(original) = self
                .aliases
                .get(name.as_str())
                .and_then(|name| evidence.units.iter().find(|unit| unit.name() == *name))
            else {
                continue;
            };
            if pick.gate_sources.iter().any(|path| {
                path.ends_with(".rs")
                    && job.unit.from_root(path).is_some()
                    && !original.covered_paths().contains(path)
            }) {
                continue;
            }
            shared.push(SharedCheck {
                result: original.clone().reported_as(name),
                source: original.name().to_owned(),
            });
        }
        shared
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
