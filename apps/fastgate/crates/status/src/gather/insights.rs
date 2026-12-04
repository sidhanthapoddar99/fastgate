use crate::insights::speculation;
use crate::read::config::Read as Config;
use crate::{
    CrossCheckoutCoverage, CrossCheckoutCredits, InsightProject, Part, ProjectInsights, insights,
};
use fastgate_home::ProjectId;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Insight snapshots are small and independent of the store's case rows.
const EVERY: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct Reader(Option<(Instant, Part<ProjectInsights>)>);

impl Reader {
    pub(super) fn get(
        &mut self,
        home: &Result<PathBuf, String>,
        config: Option<&Config>,
        now: Instant,
        at_ms: u64,
    ) -> Part<ProjectInsights> {
        if let Some((at, part)) = &self.0
            && now.saturating_duration_since(*at) < EVERY
        {
            return part.clone();
        }
        let part = match home {
            Ok(home) => read(home, config, at_ms),
            Err(why) => Part::Unknown { why: why.clone() },
        };
        self.0 = Some((now, part.clone()));
        part
    }
}

fn read(home: &Path, config: Option<&Config>, at_ms: u64) -> Part<ProjectInsights> {
    let projects = match insights::read_projects(home)
        .and_then(|projects| with_preview(home, config, projects))
    {
        Ok(projects) => projects,
        Err(error) => {
            return Part::Unknown {
                why: format!("the project insights could not be read: {error}"),
            };
        }
    };
    let projects = display_projects(
        projects,
        speculation::read(home).unwrap_or_default(),
        speculation::read_cross_checkout(home).unwrap_or_default(),
    );
    if projects.is_empty() {
        return Part::None {
            why: "no project insights have been recorded yet".into(),
        };
    }
    Part::Read(ProjectInsights {
        projects,
        read_at_ms: at_ms,
    })
}

fn display_projects(
    snapshots: Vec<(String, insights::Snapshot)>,
    mut pregate: speculation::Saved<speculation::Metrics>,
    mut cross_checkout: speculation::Saved<u64>,
) -> Vec<InsightProject> {
    let mut rows: Vec<_> = snapshots
        .into_iter()
        .map(|(project, snapshot)| InsightProject {
            pregate: pregate.projects.remove(&project),
            cross_checkout: cross_checkout
                .projects
                .remove(&project)
                .map(partial_credits),
            project,
            read_at_ms: snapshot.read_at_ms,
            suggestions: snapshot.suggestions,
        })
        .collect();
    let projects: BTreeSet<_> = pregate
        .projects
        .keys()
        .chain(cross_checkout.projects.keys())
        .cloned()
        .collect();
    rows.extend(projects.into_iter().map(|project| {
        let speculation = pregate.projects.remove(&project);
        let credits = cross_checkout
            .projects
            .remove(&project)
            .map(partial_credits);
        let pregate_time = speculation.map_or(0, |_| pregate.read_at_ms);
        let cross_checkout_time = credits.map_or(0, |_| cross_checkout.read_at_ms);
        InsightProject {
            project,
            read_at_ms: pregate_time.max(cross_checkout_time),
            suggestions: Vec::new(),
            pregate: speculation,
            cross_checkout: credits,
        }
    }));
    rows
}

fn partial_credits(hits: u64) -> CrossCheckoutCredits {
    CrossCheckoutCredits {
        hits,
        coverage: CrossCheckoutCoverage::Partial,
    }
}

fn with_preview(
    home: &Path,
    config: Option<&Config>,
    mut projects: Vec<(String, insights::Snapshot)>,
) -> std::io::Result<Vec<(String, insights::Snapshot)>> {
    if let Some(project) = config.and_then(current_project)
        && !projects.iter().any(|(p, _)| p == project.as_str())
        && let Some(snapshot) = insights::preview(home, &project)?
    {
        projects.insert(0, (project.as_str().to_owned(), snapshot));
    }
    Ok(projects)
}

fn current_project(config: &Config) -> Option<ProjectId> {
    if let Some(id) = &config.explicit_project {
        return ProjectId::explicit(id).ok();
    }
    let repo = fastgate_git::Repo::open(&config.view.read()?.root).ok()?;
    Some(ProjectId::from_git_common_dir(&repo.common_dir().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_keeps_its_last_insight_read_until_its_clock_expires() {
        let now = Instant::now();
        let mut reader = Reader::default();
        let first = reader.get(&Err("first".into()), None, now, 100);
        let kept = reader.get(
            &Err("second".into()),
            None,
            now + Duration::from_secs(1),
            101,
        );
        let refreshed = reader.get(&Err("second".into()), None, now + EVERY, 110);
        assert_eq!(first.why(), Some("first"));
        assert_eq!(kept, first);
        assert_eq!(refreshed.why(), Some("second"));
    }

    #[test]
    fn stored_cross_checkout_credits_remain_partial_without_a_listener() {
        let projects = display_projects(
            vec![("first".into(), insights::Snapshot::default())],
            speculation::Saved::default(),
            speculation::Saved {
                read_at_ms: 50,
                projects: [("first".into(), 3), ("second".into(), 4)].into(),
            },
        );
        let shown = serde_json::to_value(projects).unwrap();
        assert_eq!(
            shown[0]["cross_checkout"],
            serde_json::json!({"hits": 3, "coverage": "partial"})
        );
        assert_eq!(
            shown[1]["cross_checkout"],
            serde_json::json!({"hits": 4, "coverage": "partial"})
        );
        assert_eq!(shown[1]["read_at_ms"], 50);
        assert!(shown[1].get("pregate").is_none());
    }
}
