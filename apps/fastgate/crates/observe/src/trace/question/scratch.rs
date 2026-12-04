//! An authenticated private temporary directory and the call evidence needed to replay its names.

use super::{Asked, QuestionLog};
use crate::{
    Unkeyable, forbidden,
    trace::{Parsed, fields},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub(crate) enum PrivateScratch {
    Lease(PathBuf),
    Stable(PathBuf, (u64, u64)),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Evidence {
    #[serde(with = "super::transport::path::option")]
    pub(super) root: Option<PathBuf>,
    #[serde(default)]
    stable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<(u64, u64)>,
    #[serde(with = "super::transport::path::map")]
    pub(super) targets: BTreeMap<u64, PathBuf>,
    pub(super) starts: BTreeMap<u64, u64>,
}

impl Evidence {
    pub(super) fn retained_bytes(&self) -> Option<usize> {
        let targets = self.targets.values().try_fold(0_usize, |bytes, target| {
            bytes
                .checked_add(size_of::<(u64, PathBuf)>())?
                .checked_add(target.as_os_str().len())
        })?;
        let starts = self.starts.len().checked_mul(size_of::<(u64, u64)>())?;
        let root = self.root.as_ref().map_or(0, |root| root.as_os_str().len());
        targets.checked_add(starts)?.checked_add(root)
    }

    pub(super) fn renumber(&mut self, lines: &[u64]) {
        let index = |order| lines.partition_point(|&line| line < order) as u64;
        self.targets = std::mem::take(&mut self.targets)
            .into_iter()
            .map(|(end, path)| (index(end), path))
            .collect();
        self.starts = std::mem::take(&mut self.starts)
            .into_iter()
            .map(|(end, start)| (index(end), index(start)))
            .collect();
    }
}

impl Asked {
    pub(crate) fn with_private_scratch(mut self, scratch: Option<PrivateScratch>) -> Self {
        match scratch {
            Some(PrivateScratch::Lease(path)) => self.scratch_evidence.root = Some(path),
            Some(PrivateScratch::Stable(path, identity)) => {
                self.scratch_evidence.root = Some(path);
                self.scratch_evidence.stable = true;
                self.scratch_evidence.identity = Some(identity);
            }
            None => {}
        }
        self
    }
}

pub(super) fn call(
    trace: &mut Parsed,
    name: &str,
    args: &[&str],
    successful: bool,
    names: &[Option<PathBuf>],
) -> Option<()> {
    let evidence = &mut trace.questions.as_mut()?.scratch_evidence;
    let Some(root) = &evidence.root else {
        return Some(());
    };
    let order = trace.at as u64;
    if trace.call_start < trace.at && names.iter().any(Option::is_some) {
        evidence.starts.insert(order, trace.call_start as u64);
    }
    if successful
        && matches!(name, "symlink" | "symlinkat")
        && let Some(path) = names.last().and_then(Option::as_deref)
        && path.starts_with(root)
    {
        let target = PathBuf::from(fields::quoted(args.first()?)?);
        if forbidden(&target)
            || path
                .parent()
                .is_some_and(|dir| forbidden(&dir.join(&target)))
        {
            trace.faults.insert(Unkeyable::ForbiddenPath);
        } else {
            evidence.targets.insert(order, target);
        }
    }
    Some(())
}

impl QuestionLog {
    /// Carries a closed child's temporary-directory observation into a joined log.
    pub fn with_shifted_scratch_from(mut self, child: &Self, offset: u64) -> Option<Self> {
        if self.scratch_evidence.is_some() {
            return None;
        }
        let Some(evidence) = child.scratch_evidence.as_deref() else {
            return Some(self);
        };
        let root = evidence.root.as_deref()?;
        if self.questions.iter().chain(&self.outputs).any(|call| {
            call.order < offset && (super::target(call).starts_with(root)
                || matches!(&call.kernel, Some(super::Kernel::Path(path) | super::Kernel::Deleted(path)) if path.starts_with(root)))
        }) {
            return None;
        }
        let targets = evidence
            .targets
            .iter()
            .map(|(&end, path)| Some((end.checked_add(offset)?, path.clone())))
            .collect::<Option<_>>()?;
        let starts = evidence
            .starts
            .iter()
            .map(|(&end, &start)| Some((end.checked_add(offset)?, start.checked_add(offset)?)))
            .collect::<Option<_>>()?;
        self.scratch_evidence = Some(Box::new(Evidence {
            root: evidence.root.clone(),
            stable: evidence.stable,
            identity: evidence.identity,
            targets,
            starts,
        }));
        Some(self)
    }

    /// The exact private TMPDIR established empty at this producer's launch.
    pub fn private_scratch(&self) -> Option<&Path> {
        self.scratch_evidence.as_ref()?.root.as_deref()
    }

    /// Whether the bound private root has an ordinary, persistent parent.
    pub fn stable_private_scratch(&self) -> bool {
        self.scratch_evidence
            .as_ref()
            .is_some_and(|proof| proof.root.is_some() && proof.stable)
    }

    /// The device and inode of the stable root authenticated at the held launch.
    pub fn stable_scratch_identity(&self) -> Option<(u64, u64)> {
        self.scratch_evidence.as_ref()?.identity
    }

    /// Link text, before path resolution, of a successful symlink in the private scratch.
    pub fn scratch_symlink(&self, order: u64) -> Option<&Path> {
        self.scratch_evidence
            .as_ref()?
            .targets
            .get(&order)
            .map(PathBuf::as_path)
    }

    /// The start of a path call, in the same order space as the call's end.
    pub fn scratch_call_start(&self, order: u64) -> u64 {
        self.scratch_evidence
            .as_ref()
            .and_then(|proof| proof.starts.get(&order).copied())
            .unwrap_or(order)
    }

    /// Supply scratch metadata for a synthetic replay or fixture. This does not bind a launch.
    #[must_use]
    pub fn with_scratch_evidence(
        mut self,
        root: PathBuf,
        symlinks: BTreeMap<u64, PathBuf>,
        starts: BTreeMap<u64, u64>,
    ) -> Self {
        self.scratch_evidence = Some(Box::new(Evidence {
            root: Some(root),
            stable: false,
            identity: None,
            targets: symlinks,
            starts,
        }));
        self
    }
    /// Supply stable scratch metadata for synthetic replay. This does not bind a launch.
    #[must_use]
    pub fn with_stable_scratch_evidence(
        mut self,
        root: PathBuf,
        symlinks: BTreeMap<u64, PathBuf>,
        starts: BTreeMap<u64, u64>,
    ) -> Self {
        self.scratch_evidence = Some(Box::new(Evidence {
            root: Some(root),
            stable: true,
            identity: None,
            targets: symlinks,
            starts,
        }));
        self
    }
}
