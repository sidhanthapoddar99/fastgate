//! An authenticated lease temporary directory and the call evidence needed to replay its names.

use super::{Asked, QuestionLog};
use crate::{
    Unkeyable, forbidden,
    trace::{Parsed, fields},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Evidence {
    pub(super) root: Option<PathBuf>,
    pub(super) targets: BTreeMap<u64, PathBuf>,
    pub(super) starts: BTreeMap<u64, u64>,
}

impl Evidence {
    pub(super) fn is_empty(&self) -> bool {
        self.root.is_none() && self.targets.is_empty() && self.starts.is_empty()
    }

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
    pub(crate) fn with_private_scratch(mut self, root: Option<PathBuf>) -> Self {
        self.scratch_evidence.root = root;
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
    /// The exact queue-owned TMPDIR established empty at this producer's launch.
    pub fn private_scratch(&self) -> Option<&Path> {
        self.scratch_evidence.root.as_deref()
    }

    /// Link text, before path resolution, of a successful symlink in the private scratch.
    pub fn scratch_symlink(&self, order: u64) -> Option<&Path> {
        self.scratch_evidence
            .targets
            .get(&order)
            .map(PathBuf::as_path)
    }

    /// The start of a path call, in the same order space as the call's end.
    pub fn scratch_call_start(&self, order: u64) -> u64 {
        self.scratch_evidence
            .starts
            .get(&order)
            .copied()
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
        self.scratch_evidence = Evidence {
            root: Some(root),
            targets: symlinks,
            starts,
        };
        self
    }
}
