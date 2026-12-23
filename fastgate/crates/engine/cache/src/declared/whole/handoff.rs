//! Serializable representation of [`Whole`] for coordinator-to-worker handoff inside one run.

use super::{Kept, Made, Whole};
use crate::declared::Place;
use crate::files::ignored::{Ignored, IgnoredHandoff};
use crate::files::{Files, Opens};
use fastgate_workspace::config::project::ProjectFile;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WholeHandoff {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    without: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    made_steps: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    made_rewrites: Vec<String>,
    ignored: IgnoredHandoff,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opens: Option<OpensHandoff>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    reach_all: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    links: Vec<(PathBuf, PathBuf)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    behind: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    widened: Option<WidenedRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum WidenedRef {
    /// Shares the bundle-level unscoped full-checkout widened look (`""`).
    Checkout,
    /// Target-specific whole-reach widened rows.
    Target(Vec<u8>),
}

impl WholeHandoff {
    pub(crate) fn uses_checkout_wide(&self) -> bool {
        matches!(self.widened, Some(WidenedRef::Checkout))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpensHandoff {
    digest: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    indices: Option<Vec<u32>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    extra: Vec<PathBuf>,
}

impl Whole {
    /// Exports this checkout view relative to `base_files`, returning `None` if it uses a check
    /// tool's static file-kind filter or carries non-empty prior moves.
    pub(crate) fn to_handoff(
        &self,
        base_files: &Arc<Files>,
        target: &str,
        max_bytes: usize,
    ) -> Option<WholeHandoff> {
        if !self.moved.is_empty() {
            return None;
        }
        let widened = if Arc::ptr_eq(&self.kept.files, base_files) {
            None
        } else if base_files
            .widened(target)
            .is_some_and(|wide| Arc::ptr_eq(&wide, &self.kept.files))
        {
            Some(WidenedRef::Target(
                base_files.export_widened_bounded(target, max_bytes)?,
            ))
        } else if base_files
            .widened("")
            .is_some_and(|wide| Arc::ptr_eq(&wide, &self.kept.files))
        {
            Some(WidenedRef::Checkout)
        } else {
            return None;
        };
        let opens = match &self.opens {
            None => None,
            Some((opens, digest)) => {
                if opens.every
                    || !opens.endings.is_empty()
                    || !opens.names.is_empty()
                    || opens.node
                    || opens.python
                {
                    return None;
                }
                let (indices, extra) = match &opens.within {
                    None => (None, Vec::new()),
                    Some(paths) => {
                        let mut indices = Vec::with_capacity(paths.len());
                        let mut extra = Vec::new();
                        for path in paths {
                            match self.kept.files.path_index(path) {
                                Some(idx) => indices.push(idx),
                                None => extra.push(path.clone()),
                            }
                        }
                        indices.sort_unstable();
                        extra.sort_unstable();
                        (Some(indices), extra)
                    }
                };
                Some(OpensHandoff {
                    digest: *digest,
                    indices,
                    extra,
                })
            }
        };
        let (made_steps, made_rewrites) = self.made.to_handoff();
        Some(WholeHandoff {
            without: self.kept.without().iter().cloned().collect(),
            made_steps,
            made_rewrites,
            ignored: self.ignored.to_handoff(),
            opens,
            reach_all: self.reach_all,
            links: (*self.links).clone(),
            behind: self.behind.clone(),
            widened,
        })
    }

    pub(crate) fn from_handoff(
        handoff: WholeHandoff,
        base_files: &Arc<Files>,
        checkout_wide: Option<&Arc<Files>>,
        target: &str,
        place: &Place<'_>,
        project: &ProjectFile,
        until: Instant,
    ) -> Option<Self> {
        let files = match handoff.widened {
            Some(WidenedRef::Checkout) => Arc::clone(checkout_wide?),
            Some(WidenedRef::Target(bytes)) => {
                base_files.import_widened(target, &bytes, place, project)?
            }
            None => Arc::clone(base_files),
        };
        let root = files.root().join(&place.repo.prefix);
        let made = Made::from_handoff(
            handoff.made_steps,
            handoff.made_rewrites,
            PathBuf::from(&place.repo.prefix),
            &root,
        )?;
        let opens = match handoff.opens {
            None => None,
            Some(opens) => {
                let within = match opens.indices {
                    None => None,
                    Some(indices) => {
                        let mut set = HashSet::with_capacity(indices.len() + opens.extra.len());
                        for idx in indices {
                            set.insert(files.path_at(idx)?);
                        }
                        set.extend(opens.extra);
                        Some(set)
                    }
                };
                Some((
                    Opens {
                        within,
                        ..Opens::default()
                    },
                    opens.digest,
                ))
            }
        };
        let without: BTreeSet<PathBuf> = handoff.without.into_iter().collect();
        Some(Self {
            kept: Kept::new(&files, without),
            preparation: None,
            parent_scope: None,
            stamped: BTreeSet::new(),
            made,
            ignored: Arc::new(Ignored::from_handoff(handoff.ignored)),
            moved: Arc::new(Vec::new()),
            opens,
            reach_all: handoff.reach_all,
            links: Arc::new(handoff.links),
            behind: handoff.behind,
            until,
        })
    }
}
