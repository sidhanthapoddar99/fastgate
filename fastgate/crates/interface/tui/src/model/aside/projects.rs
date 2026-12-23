//! Every row of the document that belongs to one project and is no part of what runs now. The queue
//! and fastgate's share stay whole, because a run that is alive uses the machine whoever started it.

use super::{join, split};
use fastgate_status::{
    Bucket, Builds, CaseLists, CaseTimes, CommandDay, CommandRun, FailureCause, InsightProject,
    Part, ProjectStats, ProjectVulnerabilities, RunResult, Status, TargetDay, TargetTimes,
    WorktreeBuild,
};
use std::collections::BTreeSet;

type Taken<T> = Vec<(usize, T)>;

#[derive(Debug, Default)]
pub(super) struct Projects {
    runs: Taken<CommandRun>,
    causes: Taken<FailureCause>,
    days: Taken<CommandDay>,
    targets: Taken<TargetDay>,
    finished: Taken<RunResult>,
    times: Taken<TargetTimes>,
    slowest: Taken<CaseTimes>,
    slowing: Taken<CaseTimes>,
    hours: Taken<Bucket>,
    buckets: Taken<Bucket>,
    stats: Taken<ProjectStats>,
    builds: Taken<WorktreeBuild>,
    insights: Taken<InsightProject>,
    packages: Taken<ProjectVulnerabilities>,
}

impl Projects {
    pub(super) fn take(doc: &mut Status, hidden: &BTreeSet<String>) -> Self {
        let mut out = Self::default();
        if hidden.is_empty() {
            return out;
        }
        let of = |project: &String| hidden.contains(project);
        if let Some(Part::Read(c)) = &mut doc.commands {
            out.runs = split(&mut c.runs, |r| of(&r.project));
            out.causes = split(&mut c.causes, |c| of(&c.project));
            out.days = split(&mut c.days, |d| of(&d.project));
            out.targets = split(&mut c.targets, |d| of(&d.project));
        }
        if let Part::Read(h) = &mut doc.history {
            out.finished = split(&mut h.runs, |r| of(&r.project));
        }
        if let Part::Read(t) = &mut doc.timings {
            out.times = split(&mut t.targets, |t| of(&t.project));
        }
        if let Some(cases) = cases(doc) {
            out.slowest = split(&mut cases.slowest, |c| of(&c.project));
            out.slowing = split(&mut cases.slowing, |c| of(&c.project));
        }
        if let Part::Read(a) = &mut doc.activity {
            out.hours = split(&mut a.hours, |b| of(&b.project));
            out.buckets = split(&mut a.days, |b| of(&b.project));
        }
        if let Part::Read(a) = &mut doc.analytics {
            out.stats = split(&mut a.projects, |p| of(&p.project));
        }
        if let Some(builds) = builds(doc) {
            out.builds = split(&mut builds.worktrees, |w| {
                w.project.as_ref().is_some_and(of)
            });
            builds.bytes = builds.bytes.saturating_sub(bytes(&out.builds));
        }
        if let Some(Part::Read(i)) = &mut doc.insights {
            out.insights = split(&mut i.projects, |p| of(&p.project));
        }
        if let Some(Part::Read(v)) = &mut doc.vulnerabilities {
            out.packages = split(&mut v.projects, |p| of(&p.project));
        }
        out
    }

    pub(super) fn give(self, doc: &mut Status) {
        if let Some(Part::Read(c)) = &mut doc.commands {
            join(&mut c.runs, self.runs);
            join(&mut c.causes, self.causes);
            join(&mut c.days, self.days);
            join(&mut c.targets, self.targets);
        }
        if let Part::Read(h) = &mut doc.history {
            join(&mut h.runs, self.finished);
        }
        if let Part::Read(t) = &mut doc.timings {
            join(&mut t.targets, self.times);
        }
        if let Some(cases) = cases(doc) {
            join(&mut cases.slowest, self.slowest);
            join(&mut cases.slowing, self.slowing);
        }
        if let Part::Read(a) = &mut doc.activity {
            join(&mut a.hours, self.hours);
            join(&mut a.days, self.buckets);
        }
        if let Part::Read(a) = &mut doc.analytics {
            join(&mut a.projects, self.stats);
        }
        if let Some(builds) = builds(doc) {
            builds.bytes = builds.bytes.saturating_add(bytes(&self.builds));
            join(&mut builds.worktrees, self.builds);
        }
        if let Some(Part::Read(i)) = &mut doc.insights {
            join(&mut i.projects, self.insights);
        }
        if let Some(Part::Read(v)) = &mut doc.vulnerabilities {
            join(&mut v.projects, self.packages);
        }
    }
}

fn cases(doc: &mut Status) -> Option<&mut CaseLists> {
    match &mut doc.timings {
        Part::Read(timings) => match &mut timings.cases {
            Part::Read(cases) => Some(cases),
            _ => None,
        },
        _ => None,
    }
}

fn builds(doc: &mut Status) -> Option<&mut Builds> {
    match &mut doc.analytics {
        Part::Read(analytics) => match &mut analytics.builds {
            Part::Read(builds) => Some(builds),
            _ => None,
        },
        _ => None,
    }
}

/// What these were counted with in the sum over the worktrees.
fn bytes(builds: &[(usize, WorktreeBuild)]) -> u64 {
    builds.iter().filter_map(|(_, build)| build.bytes).sum()
}
