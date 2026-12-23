//! The projects of the story as the program lists them: the five that a person works on, and the
//! ones that trials and tests left in temporary folders.

use super::story::{AGENT_KS, CSWAP, DOCS, FASTGATE, HARBOR, HOME, NOW};
use crate::projects::{Going, Project, Removal, Stays};
use fastgate_status::{Part, Status, TemporaryProjects};

/// How many temporary ones there are.
const TRIALS: i64 = 12;
const HOUR: i64 = 3_600_000;

/// The program's side: what it keeps, and what it could not remove.
pub(crate) struct Machine {
    pub(crate) all: Vec<Project>,
    /// Why one cannot go although the list did not say so, by its ID.
    pub(crate) refuses: Vec<(String, String)>,
    /// Why the list cannot be read.
    pub(crate) fails: Option<String>,
}

fn trial(n: i64) -> String {
    format!("trial-{n:02}-{:012x}", 0x5a3f_9c11_0000 + n)
}

pub(crate) fn machine() -> Machine {
    let real = [
        (FASTGATE, 1_842, 0, 41_000_000_000),
        (HARBOR, 1_207, 1, 18_400_000_000),
        (AGENT_KS, 311, 3, 2_100_000_000),
        (CSWAP, 164, 26, 840_000_000),
        (DOCS, 12, 24 * 40, 9_000_000),
    ];
    let mut all: Vec<Project> = real
        .iter()
        .map(|(id, runs, hours, bytes)| Project {
            project: (*id).to_owned(),
            folder: id
                .rsplit_once('-')
                .map(|(name, _)| format!("{HOME}/projects/{name}")),
            runs: *runs,
            last_run_ms: Some(NOW - hours * HOUR),
            active: (*id == FASTGATE).then(|| "a run of it is alive".to_owned()),
            gone: *id == DOCS,
            bytes: Some(*bytes),
            ..Project::default()
        })
        .collect();
    all.extend((1..=TRIALS).map(|n| Project {
        project: trial(n),
        folder: Some(format!("/tmp/fg-trials/{n:02}/shop")),
        runs: 3 + n as u64 % 5,
        last_run_ms: Some(NOW - (20 + 7 * n) * HOUR),
        active: (n == 2).then(|| "a run of it is alive".to_owned()),
        temporary: true,
        gone: n % 3 == 0,
        bytes: Some(1_000_000 * (40 + n as u64)),
        ..Project::default()
    }));
    all.sort_by_key(|one| std::cmp::Reverse(one.last_run_ms));
    Machine {
        all,
        refuses: Vec::new(),
        fails: None,
    }
}

impl Machine {
    pub(crate) fn list(&self, measured: bool) -> Result<Vec<Project>, String> {
        if let Some(why) = &self.fails {
            return Err(why.clone());
        }
        let mut all = self.all.clone();
        all.iter_mut()
            .filter(|_| !measured)
            .for_each(|one| one.bytes = None);
        Ok(all)
    }

    pub(crate) fn preview(&self, ids: &[String]) -> Result<Removal, String> {
        self.list(true)?;
        let mut removal = Removal::default();
        for id in ids {
            let stays = |why: &str| Stays {
                project: id.clone(),
                why: why.to_owned(),
            };
            let Some(one) = self.all.iter().find(|one| one.project == *id) else {
                let why = "fastgate keeps nothing of it any more";
                removal.stay.push(stays(why));
                continue;
            };
            if let Some(why) = &one.active {
                removal.stay.push(stays(why));
                continue;
            }
            removal.go.push(Going {
                project: id.clone(),
                runs: one.runs,
                last_run_ms: one.last_run_ms,
                rows: one.runs * 14,
                bytes: one.bytes,
                removed: false,
            });
        }
        Ok(removal)
    }

    pub(crate) fn remove(&mut self, shown: &[Going]) -> Result<Removal, String> {
        let ids: Vec<String> = shown.iter().map(|one| one.project.clone()).collect();
        let mut removal = self.preview(&ids)?;
        let ran = |now: &Going| {
            let shown = shown.iter().find(|one| one.project == now.project);
            shown.is_some_and(|one| one.last_run_ms != now.last_run_ms)
        };
        for one in removal.go.extract_if(.., |one| ran(one)) {
            removal.stay.push(Stays {
                project: one.project,
                why: "it ran again after the preview".to_owned(),
            });
        }
        for one in &mut removal.go {
            let refused = self.refuses.iter().find(|(it, _)| *it == one.project);
            one.removed = refused.is_none();
            removal.stay.extend(refused.map(|(_, why)| Stays {
                project: one.project.clone(),
                why: why.clone(),
            }));
        }
        self.all
            .retain(|one| !removal.went().any(|went| went.project == one.project));
        Ok(removal)
    }
}

/// `doc` with the temporary projects: their runs in its lists and sums, and which ones they are.
pub(crate) fn with_trials(mut doc: Status) -> Status {
    let trials: Vec<String> = (1..=TRIALS).map(trial).collect();
    if let Some(Part::Read(c)) = &mut doc.commands {
        let run = c.runs.iter().find(|r| r.project == HARBOR).cloned();
        let run = run.expect("the story has a run of harbor");
        let day = c.days.iter().find(|d| d.project == HARBOR && !d.narrowed);
        let day = day.cloned().expect("and its day sums");
        for (n, project) in trials.iter().enumerate() {
            let mut one = run.clone();
            one.id = format!("{}-trial-{n:02}", run.id);
            one.project.clone_from(project);
            one.worktree = format!("/tmp/fg-trials/{:02}/shop", n + 1);
            c.runs.push(one);
            let mut one = day.clone();
            one.project.clone_from(project);
            c.days.push(one);
        }
        c.runs.sort_by_key(|r| std::cmp::Reverse(r.started_ms));
    }
    doc.temporary = Some(Part::Read(TemporaryProjects {
        projects: trials,
        read_at_ms: doc.at_ms,
    }));
    doc
}
