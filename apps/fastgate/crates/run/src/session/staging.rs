//! A worker's assignment to prepare or consume a separate, queue-owned output generation.

mod cache;
pub use cache::prepare_cache_key;

use super::{OwnedSlice, Request, steps};
use crate::machine::Share;
use crate::process::WriteProfile;
use fastgate_config::{Config, JobId};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_process::sandbox::launch::writes::{self, QueryBinding, Root};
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
        binding: &'a QueryBinding,
        steps: &'a [String],
        root: &'a Path,
        private: &'a [PathBuf],
        private_files: &'a [PathBuf],
        mode: PrepareMode,
    },
    Read {
        path: &'a Path,
        lookup: &'a str,
        binding: &'a QueryBinding,
        completed: &'a [String],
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

    pub(super) fn verify(self, req: &Request<'_>) -> fastgate_diag::Result<()> {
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
    run: &fastgate_config::Run,
) -> fastgate_diag::Result<crate::process::Launcher> {
    constrain_in(launcher, req, run, req.dir)
}

pub(super) fn constrain_in(
    launcher: crate::process::Launcher,
    req: &Request<'_>,
    run: &fastgate_config::Run,
    receipts: &crate::folder::Folder,
) -> fastgate_diag::Result<crate::process::Launcher> {
    let Some(Staging::Read { binding, .. }) = req.staging else {
        return Ok(launcher);
    };
    let (mut roots, temporary) = write_roots(req)?;
    for relative in &run.reader_build_cache {
        roots.push(Root::Directory(writable(
            req.root,
            relative,
            writes::directory,
        )?));
    }
    Ok(launcher.with_write_boundary(
        WriteProfile::Reader(binding.clone()),
        roots,
        temporary,
        receipts,
        false,
    ))
}

pub(super) fn constrain_prepare(
    launcher: crate::process::Launcher,
    req: &Request<'_>,
    step: &str,
) -> fastgate_diag::Result<crate::process::Launcher> {
    let (mut roots, temporary) = write_roots(req)?;
    let audit = match req.staging {
        Some(Staging::Produce {
            path, root, mode, ..
        }) => {
            roots.push(Root::Directory(writable(path, root, writes::directory)?));
            mode == PrepareMode::Audit
        }
        _ => false,
    };
    roots.extend(cache::mounts(req, step)?);
    let step = &req.config.steps[step];
    let declared = step
        .inputs
        .iter()
        .chain(&step.outputs)
        .flat_map(|path| [path.declared.clone(), PathBuf::from(&path.glob)])
        .collect();
    Ok(launcher.with_write_boundary(
        WriteProfile::Prepare {
            declared,
            producer: match req.staging {
                Some(Staging::Produce { binding, .. }) => Some(binding.clone()),
                _ => None,
            },
        },
        roots,
        temporary,
        req.dir,
        audit,
    ))
}

fn write_roots(req: &Request<'_>) -> fastgate_diag::Result<(Vec<Root>, PathBuf)> {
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
    Ok((
        vec![
            Root::Directory(req.scratch.path().to_owned()),
            Root::Directory(temporary.clone()),
        ],
        temporary,
    ))
}

fn writable(
    base: &Path,
    relative: &Path,
    prepare: impl FnOnce(&Path, &Path) -> std::io::Result<PathBuf>,
) -> fastgate_diag::Result<PathBuf> {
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

/// Local prepare commands run with the same read-only checkout as shared producers.
pub(super) fn verify_local_outputs(req: &Request<'_>) -> fastgate_diag::Result<()> {
    if req.staging.is_some() {
        return Ok(());
    }
    use super::parts::Selection;
    let leaves = req
        .targets
        .iter()
        .flat_map(|name| req.config.graph.leaves(name).into_iter().flatten());
    for leaf in leaves {
        let parent = match &leaf.id {
            JobId::Part { parent, .. } | JobId::Target(parent) => parent,
            _ => unreachable!("a configured leaf"),
        };
        if req.config.runs[parent].prepare_output.is_none() {
            // Legacy step outputs are read-only path checks on ordinary preparations.
            continue;
        }
        if let JobId::Part { name, .. } = &leaf.id
            && (req.part.is_some_and(|part| part != name)
                || matches!(Selection::for_part(name, req.filter), Selection::Excluded))
        {
            continue;
        }
        for name in &leaf.prepares {
            if let Some(output) = req.config.steps[name].outputs.first() {
                return Err(Diagnostic::error(
                    &code::CANNOT_START,
                    format!(
                        "prepare step `{name}` declares checkout or external output `{}` outside the writable prepare roots",
                        output.glob,
                    ),
                ).into());
            }
        }
    }
    Ok(())
}

fn verify_reader(
    config: &Config,
    targets: &[String],
    part: Option<&String>,
    completed: &[String],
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
        leaves
            .iter()
            .any(|leaf| leaf.id == id && !leaf.prepares.is_empty() && leaf.prepares == completed)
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
    use fastgate_config::{Find, LoadOptions};

    #[test]
    fn a_reader_needs_every_inherited_and_local_prepare() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("fastgate.toml"),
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
            fastgate_config::load(&LoadOptions::files_only(Find::Upward(dir.path().into())))
                .unwrap()
                .config;
        let targets = ["bundle".to_owned()];
        let part = "part".to_owned();
        for completion in [
            vec![],
            vec!["shared".into()],
            vec!["local".into()],
            vec!["local".into(), "shared".into()],
            vec!["shared".into(), "local".into(), "another".into()],
        ] {
            assert!(!verify_reader(&config, &targets, Some(&part), &completion));
        }
        let complete = ["shared".into(), "local".into()];
        assert!(verify_reader(&config, &targets, Some(&part), &complete));
        assert!(!verify_reader(&config, &targets, None, &complete));
    }
}
