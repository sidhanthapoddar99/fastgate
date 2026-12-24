//! Every project that fastgate keeps something of here, by what the store and the home say.

use crate::busy::Queue;
use crate::holds::{self, Bytes};
use crate::place::{Places, Temporary};
use fastgate_analytics::projects::Stored;
use fastgate_analytics::timings;
use fastgate_base::fs::io_fault;
use fastgate_base::time::now_ms;
use fastgate_diag::{Diagnostic, codes::home as code};
use fastgate_store::{Area, Home, Kind, ProjectId, run_graphs};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// How long after its last run a temporary project is removed by itself.
const TEMPORARY_FOR_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// What fastgate keeps of one project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Project {
    /// Its ID.
    pub project: String,
    /// The checkout of its newest run, when one is known.
    pub folder: Option<String>,
    /// Every checkout that a run was in, as far as the kept history goes.
    pub checkouts: usize,
    pub runs: u64,
    /// When its newest kept run started.
    pub last_run_ms: Option<i64>,
    /// Why it can not be removed now.
    pub active: Option<String>,
    /// Whether all of it lies in folders for temporary files.
    pub temporary: bool,
    /// Whether no folder of it is there any more.
    pub folder_gone: bool,
    /// When a removal of it began that was stopped before its end.
    pub removal_began_ms: Option<i64>,
    /// What it takes on the disk, once measured.
    pub bytes: Option<Bytes>,
    /// Its last run or its last check for vulnerabilities.
    #[serde(skip)]
    pub(crate) last_use_ms: Option<i64>,
}

impl Project {
    /// Measures what it takes on the disk, which walks its folders in the home.
    pub fn measure(&mut self, home: &Home) {
        self.bytes = self.id().map(|id| Bytes::of(home, &id));
    }

    /// Whether all of it goes by itself: it is temporary, and nothing used it for a week.
    pub fn goes(&self) -> bool {
        let long_ago = i64::try_from(now_ms()).unwrap_or(0) - TEMPORARY_FOR_MS;
        let is_unused = self.last_use_ms.is_some_and(|last| last < long_ago);
        self.temporary && is_unused && self.active.is_none()
    }

    pub(crate) fn id(&self) -> Option<ProjectId> {
        ProjectId::explicit(&self.project).ok()
    }
}

/// Every project here, the one that ran last first. Nothing is measured yet.
pub fn read(home: &Home) -> fastgate_diag::Result<Vec<Project>> {
    let found = known(home)?;
    let queue = Queue::now(home)?;
    let temporary = Temporary::of_this_machine();
    let mut all = Vec::new();
    for (name, stored) in &found {
        // The store takes any text. One that is no ID was never written by fastgate.
        let Ok(id) = ProjectId::explicit(name) else {
            continue;
        };
        let places = places(&id, stored);
        let named = stored.checkouts.iter().filter(|(name, _)| !name.is_empty());
        let newest = named.max_by_key(|(_, last)| **last);
        let last_use_ms = stored.checkouts.values().copied().max().flatten();
        all.push(Project {
            folder: newest.map(|(folder, _)| folder.clone()),
            checkouts: stored.checkouts.len(),
            runs: stored.runs,
            last_run_ms: stored.last_ms,
            active: queue.uses(home, &id),
            temporary: places.temporary(&temporary),
            folder_gone: places.gone(),
            removal_began_ms: crate::removal::began(home, &id),
            bytes: None,
            last_use_ms: last_use_ms.max(stored.last_ms),
            project: name.clone(),
        });
    }
    all.sort_by(|a, b| (b.last_run_ms.cmp(&a.last_run_ms)).then_with(|| a.project.cmp(&b.project)));
    Ok(all)
}

/// The IDs of the projects that lie only in folders for temporary files. It asks neither the queue
/// nor how much each takes, so a view can read it again and again.
pub fn temporary(home: &Home) -> fastgate_diag::Result<BTreeSet<String>> {
    let folders = Temporary::of_this_machine();
    let is_temporary = |(name, stored): (String, Stored)| {
        let id = ProjectId::explicit(&name).ok()?;
        places(&id, &stored).temporary(&folders).then_some(name)
    };
    Ok(known(home)?.into_iter().filter_map(is_temporary).collect())
}

fn places(id: &ProjectId, stored: &Stored) -> Places {
    Places::of(id, stored.checkouts.keys().map(String::as_str))
}

/// What the store holds of each project, and an empty entry for one that has only a folder.
pub(crate) fn known(home: &Home) -> fastgate_diag::Result<BTreeMap<String, Stored>> {
    let mut found = match timings::open_reader(home)? {
        Some(reader) => fastgate_analytics::projects::stored(&reader)?,
        None => BTreeMap::new(),
    };
    // The queue's folders do not record their project, and one that has a folder there ran. The
    // graphs have a note of their own.
    let recorded = holds::areas().filter(|area| area.kind() == Kind::PerProject);
    for area in recorded.chain([Area::Removed]) {
        for project in home.projects_in(area)? {
            found.entry(project.to_string()).or_default();
        }
    }
    let graphs = home.path(Area::RunGraphs);
    let graphs = run_graphs::all(home).map_err(|e| io_fault(&graphs, "listed", &e))?;
    for project in graphs.into_iter().filter_map(|graph| graph.project) {
        found.entry(project.to_string()).or_default();
    }
    let checked = fastgate_vulnerabilities::checkouts(home);
    for (project, checkout, at_ms) in checked.map_err(|why| unread(&why))? {
        let checkouts = &mut found.entry(project).or_default().checkouts;
        let last = checkouts.entry(checkout).or_default();
        *last = (*last).max(i64::try_from(at_ms).ok());
    }
    Ok(found)
}

fn unread(why: &str) -> Box<Diagnostic> {
    Diagnostic::error(&code::STORE_OPEN, why).boxed()
}
