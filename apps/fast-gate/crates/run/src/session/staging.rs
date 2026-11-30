//! A worker's assignment to prepare or consume a separate, queue-owned output generation.

use super::{OwnedSlice, Request, steps};
use crate::machine::Share;
use fast_gate_config::{Config, JobId};
use fast_gate_diag::{Diagnostic, codes::run as code};
use std::collections::BTreeSet;
use std::path::Path;

/// The directory is the generation view verified for this worker's exact queue registration.
/// The queue supplies a writable view to the producer and a read-only view to every reader.
#[derive(Clone, Copy)]
pub enum Staging<'a> {
    Produce {
        path: &'a Path,
        lookup: &'a str,
        steps: &'a [String],
    },
    Read {
        path: &'a Path,
        lookup: &'a str,
        completed: &'a BTreeSet<String>,
    },
}

impl<'a> Staging<'a> {
    pub(super) fn path(self) -> &'a Path {
        match self {
            Self::Produce { path, .. } | Self::Read { path, .. } => path,
        }
    }

    pub(super) fn lookup(self) -> &'a str {
        match self {
            Self::Produce { lookup, .. } | Self::Read { lookup, .. } => lookup,
        }
    }

    pub(super) fn verify(self, req: &Request<'_>) -> fast_gate_diag::Result<()> {
        let valid = self.path().is_absolute()
            && match self {
                Self::Produce { steps, .. } => {
                    req.targets.is_empty()
                        && req.part.is_none()
                        && !steps.is_empty()
                        && steps.iter().collect::<BTreeSet<_>>().len() == steps.len()
                        && steps.iter().all(|name| req.config.steps.contains_key(name))
                }
                Self::Read { completed, .. } => {
                    verify_reader(req.config, req.targets, req.part, completed)
                }
            };
        if valid {
            Ok(())
        } else {
            Err(Diagnostic::error(
                &code::CANNOT_START,
                "the worker could not verify its shared prepare assignment",
            )
            .into())
        }
    }
}

fn verify_reader(
    config: &Config,
    targets: &[String],
    part: Option<&String>,
    completed: &BTreeSet<String>,
) -> bool {
    let [parent] = targets else {
        return false;
    };
    let id = match part {
        Some(name) => JobId::Part {
            parent: parent.clone(),
            name: name.clone(),
        },
        None => JobId::Target(parent.clone()),
    };
    config.graph.leaves(parent).is_some_and(|leaves| {
        leaves.iter().any(|leaf| {
            leaf.id == id
                && !leaf.needs.is_empty()
                && leaf.needs.iter().all(|job| match job {
                    JobId::Step(name) => completed.contains(name),
                    _ => false,
                })
        })
    })
}

pub(super) fn produce(
    req: &Request<'_>,
    names: &[String],
    slice: Option<&OwnedSlice>,
    share: &dyn Share,
) -> Vec<super::StepReport> {
    let mut done = steps::Done::default();
    for name in names {
        if !steps::run_one(req, name, &mut done, slice, share) {
            break;
        }
    }
    done.reports
}

#[cfg(test)]
mod tests {
    use super::*;
    use fast_gate_config::{Find, LoadOptions};

    #[test]
    fn a_reader_needs_every_inherited_and_local_prepare() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("fast-gate.toml"),
            r#"
[target.bundle]
runner = 'parts'
parts = ['part']
needs = ['shared']
[target.part]
runner = 'command'
command = ['true']
selection = 'opt-in'
needs = ['local']
[step.shared]
command = ['true']
[step.local]
command = ['true']
"#,
        )
        .unwrap();
        let config =
            fast_gate_config::load(&LoadOptions::files_only(Find::Upward(dir.path().into())))
                .unwrap()
                .config;
        let targets = ["bundle".to_owned()];
        let part = "part".to_owned();
        for completion in [
            BTreeSet::new(),
            ["shared".into()].into(),
            ["local".into()].into(),
        ] {
            assert!(!verify_reader(&config, &targets, Some(&part), &completion));
        }
        let complete = ["shared".into(), "local".into()].into();
        assert!(verify_reader(&config, &targets, Some(&part), &complete));
        assert!(!verify_reader(&config, &targets, None, &complete));
    }
}
