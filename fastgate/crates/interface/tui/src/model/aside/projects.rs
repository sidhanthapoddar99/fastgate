//! Every row of the document that belongs to one project and is no part of what runs now. The queue
//! and fastgate's share stay whole, because a run that is alive uses the machine whoever started it.

use super::{join, split};
use crate::came::{builds, cases};
use fastgate_status::{
    Bucket, BuildDay, CaseTimes, CheckedKeys, CommandDay, CommandRun, FailureCause, InsightProject,
    Part, ProjectVulnerabilities, Status, TargetDay, WorktreeBuild, WrittenIn,
};
use std::collections::BTreeSet;

type Taken<T> = Vec<(usize, T)>;

#[derive(Debug, Default)]
pub(super) struct Projects {
    runs: Taken<CommandRun>,
    causes: Taken<FailureCause>,
    days: Taken<CommandDay>,
    targets: Taken<TargetDay>,
    written: Taken<WrittenIn>,
    placed: Taken<BuildDay>,
    slowest: Taken<CaseTimes>,
    hours: Taken<Bucket>,
    buckets: Taken<Bucket>,
    builds: Taken<WorktreeBuild>,
    storage: Taken<fastgate_status::StoredProject>,
    total: Option<u64>,
    insights: Taken<InsightProject>,
    packages: Taken<ProjectVulnerabilities>,
    secrets: Taken<CheckedKeys>,
}

impl Projects {
    pub(super) fn take(doc: &mut Status, hidden: &BTreeSet<String>) -> Self {
        let mut out = Self::default();
        let of = |project: &String| hidden.contains(project);
        if let Part::Read(c) = &mut doc.commands {
            out.runs = split(&mut c.runs, |r| of(&r.project));
            out.causes = split(&mut c.causes, |c| of(&c.project));
            out.days = split(&mut c.days, |d| of(&d.project));
            out.targets = split(&mut c.targets, |d| of(&d.project));
            // The sums of all projects count the hidden ones too, so they go as well.
            out.written = split(&mut c.written, |w| w.project.as_ref().is_none_or(of));
            out.placed = split(&mut c.builds, |b| of(&b.project));
        }
        if let Some(cases) = cases(doc) {
            out.slowest = split(&mut cases.slowest, |c| of(&c.project));
        }
        if let Part::Read(a) = &mut doc.activity {
            out.hours = split(&mut a.hours, |b| of(&b.project));
            out.buckets = split(&mut a.days, |b| of(&b.project));
        }
        if let Some(builds) = builds(doc) {
            out.builds = split(&mut builds.worktrees, |w| {
                w.project.as_ref().is_some_and(of)
            });
            builds.bytes = builds.bytes.saturating_sub(bytes(&out.builds));
            if let Some(Part::Read(store)) = &mut builds.storage {
                out.storage = split(&mut store.projects, |p| of(&p.project));
                out.total = store.total_bytes;
                store.total_bytes = store.projects.iter().map(|p| p.bytes).sum();
            }
        }
        if let Part::Read(i) = &mut doc.insights {
            out.insights = split(&mut i.projects, |p| of(&p.project));
        }
        if let Part::Read(v) = &mut doc.vulnerabilities {
            out.packages = split(&mut v.projects, |p| of(&p.project));
        }
        if let Some(Part::Read(s)) = &mut doc.secrets {
            out.secrets = split(&mut s.checkouts, |c| of(&c.project));
        }
        out
    }

    pub(super) fn give(self, doc: &mut Status) {
        if let Part::Read(c) = &mut doc.commands {
            join(&mut c.runs, self.runs);
            join(&mut c.causes, self.causes);
            join(&mut c.days, self.days);
            join(&mut c.targets, self.targets);
            join(&mut c.written, self.written);
            join(&mut c.builds, self.placed);
        }
        if let Some(cases) = cases(doc) {
            join(&mut cases.slowest, self.slowest);
        }
        if let Part::Read(a) = &mut doc.activity {
            join(&mut a.hours, self.hours);
            join(&mut a.days, self.buckets);
        }
        if let Some(builds) = builds(doc) {
            builds.bytes = builds.bytes.saturating_add(bytes(&self.builds));
            join(&mut builds.worktrees, self.builds);
            if let Some(Part::Read(store)) = &mut builds.storage {
                join(&mut store.projects, self.storage);
                store.total_bytes = self.total;
            }
        }
        if let Part::Read(i) = &mut doc.insights {
            join(&mut i.projects, self.insights);
        }
        if let Part::Read(v) = &mut doc.vulnerabilities {
            join(&mut v.projects, self.packages);
        }
        if let Some(Part::Read(s)) = &mut doc.secrets {
            join(&mut s.checkouts, self.secrets);
        }
    }
}

/// What these were counted with in the sum over the worktrees.
fn bytes(builds: &[(usize, WorktreeBuild)]) -> u64 {
    builds.iter().filter_map(|(_, build)| build.bytes).sum()
}
