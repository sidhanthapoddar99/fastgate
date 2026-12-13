//! The build folders of every worktree, and when a run last used each.

use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::model::runs::run_ended;
use crate::model::sum::Sum;
use fastgate_status::WorktreeBuild;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// A folder that no run used for so many days is called unused.
const IDLE: u32 = 7;

pub(crate) struct Folder {
    pub(crate) project: Option<String>,
    /// The checkout that holds the build folders.
    pub(crate) path: String,
    /// `None`: one of them could not be measured.
    pub(crate) bytes: Option<u64>,
    /// No run used it for a week or longer, and none is about to.
    pub(crate) idle: Option<Idle>,
}

impl Folder {
    pub(crate) fn sum(&self) -> Sum {
        let mut sum = Sum::default();
        sum.add_all(self.bytes, 1);
        sum
    }
}

/// For how many days no run used it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Idle {
    pub(crate) days: u32,
    /// False: for at least so many, because nothing older is kept.
    pub(crate) exact: bool,
}

impl Idle {
    /// The days that were looked at.
    pub(crate) fn kept(self) -> String {
        fmt::count(u64::from(self.days) + 1, "day", "days")
    }

    /// `9 days`, or `13+ days`.
    pub(crate) fn short(self) -> String {
        let more = if self.exact { "" } else { "+" };
        format!("{}{more} days", self.days)
    }
}

/// When each worktree was last used, read once for all of them.
struct Uses {
    /// Those where a run is, or waits to start.
    busy: BTreeSet<String>,
    /// How many days ago the newest kept run was there.
    ages: BTreeMap<String, u32>,
    /// How many days back the kept runs reach.
    kept: Option<u32>,
}

impl Uses {
    /// `None`: what runs now is not known, so no folder can be called unused.
    fn of(cx: &Cx<'_>) -> Option<Self> {
        let queue = cx.queue().ok()?;
        let running = queue.running.iter().map(|r| &r.worktree);
        let waiting = queue.waiting.iter().map(|w| &w.worktree);
        let mut uses = Self {
            busy: running.chain(waiting).map(|p| path(p)).collect(),
            ages: BTreeMap::new(),
            kept: None,
        };
        let Ok(c) = cx.commands() else {
            return Some(uses);
        };
        let age = |ms| cx.facts.time.age(ms);
        uses.kept = c.oldest_ms.map(|ms| {
            let oldest = c.targets.iter().map(|t| t.age).max().unwrap_or(0);
            age(ms).unwrap_or(oldest)
        });
        let runs = c
            .runs
            .iter()
            .filter_map(|r| Some((&r.worktree, age(run_ended(r))?)));
        for (tree, age) in runs.chain(c.targets.iter().map(|t| (&t.worktree, t.age))) {
            let newest = uses.ages.entry(tree.clone()).or_insert(age);
            *newest = age.min(*newest);
        }
        Some(uses)
    }

    fn idle(&self, worktree: &str) -> Option<Idle> {
        if self.busy.contains(worktree) {
            return None;
        }
        let used = self.ages.get(worktree);
        let days = used.copied().or(self.kept)?;
        let exact = used.is_some();
        (days >= IDLE).then_some(Idle { days, exact })
    }
}

fn path(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Every worktree with build folders that hold anything, the largest first as the document has
/// them.
pub(crate) fn folders(cx: &Cx<'_>) -> Result<Vec<Folder>, Gap> {
    let all = cx.builds()?.worktrees.iter();
    let uses = Uses::of(cx);
    let folder = |w: &WorktreeBuild| {
        let path = path(&w.worktree);
        Folder {
            project: w.project.clone().filter(|p| !p.is_empty()),
            idle: uses.as_ref().and_then(|uses| uses.idle(&path)),
            bytes: w.bytes,
            path,
        }
    };
    Ok(all.filter(|w| w.bytes != Some(0)).map(folder).collect())
}
