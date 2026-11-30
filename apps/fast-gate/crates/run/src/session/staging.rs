//! A worker's assignment to prepare or consume a separate, queue-owned output generation.

use super::{OwnedSlice, Request, steps};
use crate::machine::Share;
use fast_gate_config::{Config, JobId};
use fast_gate_diag::{Diagnostic, codes::run as code};
use fast_gate_process::sandbox::launch::writes::{self, Root};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PrepareMode {
    Run,
    Audit,
}

/// The directory is the generation view verified for this worker's exact queue registration.
/// The queue supplies a writable view to the producer and a read-only view to every reader.
#[derive(Clone, Copy)]
pub enum Staging<'a> {
    Produce {
        path: &'a Path,
        lookup: &'a str,
        steps: &'a [String],
        root: &'a Path,
        private: &'a [PathBuf],
        private_files: &'a [PathBuf],
        mode: PrepareMode,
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

pub(super) fn constrain(
    launcher: crate::process::Launcher,
    req: &Request<'_>,
    run: Option<&fast_gate_config::Run>,
) -> fast_gate_diag::Result<crate::process::Launcher> {
    let Some(staging) = req.staging else {
        return Ok(launcher);
    };
    let (extra, audit, allowed, files) = match staging {
        Staging::Produce {
            path,
            root,
            private,
            private_files,
            mode,
            ..
        } => (
            Some((path, root)),
            mode == PrepareMode::Audit,
            private,
            private_files,
        ),
        Staging::Read { .. } => (
            None,
            false,
            run.map_or(&[][..], |r| r.reader_build_cache.as_slice()),
            &[][..],
        ),
    };
    let mut roots = vec![Root::Directory(req.scratch.path().to_owned())];
    let temporary = if std::env::var_os("FG_TEMP_CONTROL").is_some() {
        std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .ok_or_else(|| {
                Diagnostic::error(
                    &code::CANNOT_START,
                    "the queue did not supply its private temporary directory",
                )
            })?
    } else {
        req.scratch.staging()
    };
    roots.push(Root::Directory(temporary.clone()));
    if let Some((base, relative)) = extra {
        roots.push(Root::Directory(writable(
            base,
            relative,
            writes::directory,
        )?));
    }
    for relative in allowed {
        roots.push(Root::Directory(writable(
            req.root,
            relative,
            writes::directory,
        )?));
    }
    for relative in files {
        roots.push(Root::File(writable(req.root, relative, writes::file)?));
    }
    Ok(launcher.with_write_boundary(roots, temporary, audit.then_some(req.dir)))
}

fn writable(
    base: &Path,
    relative: &Path,
    prepare: impl FnOnce(&Path, &Path) -> std::io::Result<PathBuf>,
) -> fast_gate_diag::Result<PathBuf> {
    prepare(base, relative).map_err(|why| {
        Diagnostic::error(
            &code::CANNOT_START,
            format!(
                "could not verify writable path `{}`: {why}",
                base.join(relative).display(),
            ),
        )
        .into()
    })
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
