//! Selection rules must cover exact inputs that Git or the declared producer can supply.

use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, codes::run as code};
use fast_gate_observe::{Input, InputKind, InputSource, Presence, Unkeyable};
use fast_gate_select::{Compiled, Fate, Pattern, reach};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Instant,
};

pub(super) struct Inventory {
    files: BTreeSet<String>,
    directories: BTreeSet<String>,
    external: BTreeMap<String, String>,
}

impl Inventory {
    pub fn read(
        repo: &fast_gate_git::Repo,
        loaded: &Loaded,
        until: Instant,
    ) -> fast_gate_diag::Result<Self> {
        let files: BTreeSet<_> = repo.files()?.into_iter().collect();
        let directories = files
            .iter()
            .flat_map(|file| {
                Path::new(file)
                    .ancestors()
                    .skip(1)
                    .filter_map(Path::to_str)
                    .map(str::to_owned)
            })
            .collect();
        let external = super::policy::resolve_in_probe(loaded, repo, until).map_or_else(
            |_| BTreeMap::new(),
            |policy| {
                policy
                    .external
                    .into_iter()
                    .map(|provider| (provider.provider, provider.identity))
                    .collect()
            },
        );
        Ok(Self {
            files,
            directories,
            external,
        })
    }

    pub fn issues(
        &self,
        loaded: &Loaded,
        parent: &str,
        target: &str,
        inputs: &BTreeSet<Input>,
    ) -> Vec<Diagnostic> {
        inputs
            .iter()
            .filter_map(|input| self.missing(loaded, parent, target, input))
            .collect()
    }

    fn missing(
        &self,
        loaded: &Loaded,
        parent: &str,
        target: &str,
        input: &Input,
    ) -> Option<Diagnostic> {
        let path = input.path.to_str()?;
        match &input.source {
            InputSource::External { provider, identity } => {
                if self.external.get(provider) == Some(identity) {
                    return None;
                }
                return Some(Diagnostic::error(
                    &code::AUDIT_INCOMPLETE,
                    format!("target `{target}`: external provider `{provider}` changed or could not be verified"),
                ).next(format!("fast-gate audit {target}")));
            }
            InputSource::Derived { producer } => {
                let configured = loaded.config.runs.get(target)?;
                let parent_needs = loaded
                    .config
                    .runs
                    .get(parent)
                    .is_some_and(|run| run.needs.contains(producer));
                if !configured.needs.contains(producer) && !parent_needs {
                    return Some(undeclared(
                        target,
                        path,
                        &format!("add `{producer}` to its `needs`"),
                    ));
                }
                let step = &loaded.config.steps[producer];
                let outputs: Vec<_> = step
                    .outputs
                    .iter()
                    .filter(|output| !Path::new(&output.glob).is_absolute())
                    .map(|output| Pattern {
                        glob: output.glob.clone(),
                        source: output.source.clone(),
                    })
                    .collect();
                let patterns = fast_gate_select::matcher::PatternSet::new(
                    &outputs,
                    "producer outputs",
                    &mut Vec::new(),
                );
                if patterns.is_some_and(|patterns| patterns.is_match(path)) {
                    return None;
                }
                return Some(undeclared(
                    target,
                    path,
                    &format!("declare the path under `[step.{producer}].outputs`"),
                ));
            }
            InputSource::Project => {}
        }
        if input.presence == Presence::Missing
            && !loaded
                .root
                .join(path)
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return Some(undeclared(
                target,
                path,
                "the observed missing path no longer has a verified missing state",
            ));
        }
        if path == "."
            && matches!(
                input.kind,
                InputKind::WorkingDirectory | InputKind::Metadata
            )
        {
            return None;
        }
        if !rule_covers(&loaded.compiled, target, path) {
            return Some(undeclared(
                target,
                path,
                &format!("add a matching rule to `[target.{target}].reads`"),
            ));
        }
        if self.files.contains(path) || self.directories.contains(path) {
            return None;
        }
        if input.kind == InputKind::Metadata && input.presence == Presence::Missing {
            return None;
        }
        Some(undeclared(
            target,
            path,
            "track the input or declare a keyed producer for it",
        ))
    }
}

fn rule_covers(compiled: &Compiled, target: &str, path: &str) -> bool {
    let Ok(trace) = fast_gate_select::trace(compiled, path) else {
        return false;
    };
    if trace.readers.iter().any(|(name, _)| name == target) {
        return true;
    }
    let Fate::Owned { owner, .. } = trace.fate else {
        return false;
    };
    let reached = reach::reach(compiled.model(), &owner);
    reached.followed.contains_key(target) || reached.direct.contains_key(target)
}

fn undeclared(target: &str, path: &str, fix: &str) -> Diagnostic {
    Diagnostic::error(
        &code::UNDECLARED_INPUT,
        format!("target `{target}` observed input `{path}` outside its declared inventory"),
    )
    .note(fix)
}

pub(super) fn unkeyable(
    target: &str,
    reasons: &BTreeSet<Unkeyable>,
    strict: bool,
) -> Vec<Diagnostic> {
    reasons
        .iter()
        .filter(|reason| **reason != Unkeyable::InheritedEnvironment)
        .map(|reason| {
            let mut diagnostic = Diagnostic::error(
                &code::AUDIT_INCOMPLETE,
                format!("target `{target}` has incomplete input evidence ({reason:?})"),
            )
            .next(format!("fast-gate audit {target}"));
            if !strict && *reason == Unkeyable::UnboundPath {
                diagnostic.severity = fast_gate_diag::Severity::Warning;
            }
            diagnostic
        })
        .collect()
}

pub(super) fn severity(mut findings: Vec<Diagnostic>, strict: bool) -> Vec<Diagnostic> {
    if !strict {
        for finding in &mut findings {
            finding.severity = fast_gate_diag::Severity::Warning;
        }
    }
    findings
}
