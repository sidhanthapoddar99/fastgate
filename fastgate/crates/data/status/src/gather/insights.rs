//! The suggestions of every project, as their newest runs leave them.

use crate::advice::configured_at;
use crate::ignored;
use crate::{Insight, InsightProject, Part, ProjectInsights, Shared, Tracked};
use fastgate_analytics::insights::{Current, View};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Only a project that ran since the last read has something new to work out.
const EVERY: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct Reader {
    view: View,
    last: Option<(Instant, Part<Shared<ProjectInsights>>)>,
}

impl Reader {
    pub(super) fn get(
        &mut self,
        home: &Result<PathBuf, String>,
        now: Instant,
        at_ms: u64,
    ) -> Part<Shared<ProjectInsights>> {
        if let Some((at, part)) = &self.last
            && now.saturating_duration_since(*at) < EVERY
        {
            return part.clone();
        }
        let part = match home {
            Ok(home) => read(&mut self.view, home, at_ms).map(Shared::from),
            Err(why) => Part::Unknown { why: why.clone() },
        };
        self.last = Some((now, part.clone()));
        part
    }
}

fn read(view: &mut View, home: &Path, at_ms: u64) -> Part<ProjectInsights> {
    let projects = match view.read(home, None, &configured_at) {
        Ok(projects) => projects,
        Err(why) => return Part::Unknown { why },
    };
    if projects.is_empty() {
        return Part::None {
            why: "no project insights have been recorded yet".into(),
        };
    }
    Part::Read(ProjectInsights {
        projects: projects.into_iter().map(of_project).collect(),
        read_at_ms: at_ms,
    })
}

fn of_project(of: Current) -> InsightProject {
    let suggestions = of.snapshot.suggestions.into_iter();
    let list = ignored::listed_at(of.worktree.as_deref());
    let tracked = ignored::with_list(of.tracked, &list);
    InsightProject {
        project: of.project,
        read_at_ms: of.snapshot.read_at_ms,
        suggestions: suggestions.map(Insight::from).collect(),
        tracked: tracked.into_iter().map(Tracked::from).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_keeps_its_last_insight_read_until_its_clock_expires() {
        let now = Instant::now();
        let mut reader = Reader::default();
        let first = reader.get(&Err("first".into()), now, 100);
        let kept = reader.get(&Err("second".into()), now + Duration::from_secs(1), 101);
        let refreshed = reader.get(&Err("second".into()), now + EVERY, 110);
        assert_eq!(first.why(), Some("first"));
        assert_eq!(kept, first);
        assert_eq!(refreshed.why(), Some("second"));
    }
}
