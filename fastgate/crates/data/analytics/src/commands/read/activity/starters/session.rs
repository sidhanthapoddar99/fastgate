//! One agent session's runs in the order they started: the time between two of them, and in each
//! project the streak since a failure and the last run, to tell a repeat of a pass.

use rusqlite::Row;

/// One command as the query gives it.
pub(super) struct Run<'a> {
    pub(super) age: u32,
    pub(super) starter: &'a str,
    pub(super) session: Option<&'a str>,
    project: &'a str,
    pub(super) exit: i64,
    /// Asks for everything, for no reuse, and arguments not recorded.
    pub(super) flags: [bool; 3],
    started_ms: i64,
    commit: Option<&'a str>,
    args: Option<&'a str>,
}

impl<'a> Run<'a> {
    pub(super) fn of(row: &'a Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            age: row.get(0)?,
            starter: row.get_ref(1)?.as_str()?,
            session: row.get_ref(2)?.as_str_or_null()?,
            project: row.get_ref(3)?.as_str()?,
            exit: row.get(4)?,
            flags: [row.get(5)?, row.get(6)?, row.get(7)?],
            started_ms: row.get(8)?,
            commit: row.get_ref(9)?.as_str_or_null()?,
            args: row.get_ref(10)?.as_str_or_null()?,
        })
    }
}

/// What a run's session says of it.
#[derive(Default)]
pub(super) struct After {
    /// The time since the session's run before it, and that run's age.
    pub(super) gap: Option<(u64, u32)>,
    /// The runs a streak took, the pass included, and the age of the failure that began it.
    pub(super) green: Option<(u32, u32)>,
    /// It followed a pass in its project with the same commit and arguments.
    pub(super) same_again: bool,
}

/// The session being folded.
#[derive(Default)]
pub(super) struct Session {
    key: Option<String>,
    /// Whether it is counted in each range yet.
    pub(super) counted: [bool; 4],
    /// Its last run's start and age.
    last: Option<(i64, u32)>,
    projects: Vec<Project>,
}

/// A project within one session.
struct Project {
    name: String,
    /// The last run passed, and its commit and arguments when both were recorded.
    passed: Option<(String, String)>,
    /// Runs since the failure that began the current streak, and that failure's age.
    streak: Option<(u32, u32)>,
}

impl Session {
    /// Moves on to `run`, which comes after every run of its session that started before it.
    pub(super) fn follow(&mut self, run: &Run<'_>) -> After {
        if self.key.as_deref() != run.session {
            *self = Self {
                key: run.session.map(str::to_owned),
                ..Self::default()
            };
        }
        if run.session.is_none() {
            return After::default();
        }
        let gap = self
            .last
            .map(|(ms, age)| (u64::try_from(run.started_ms - ms).unwrap_or(0), age));
        self.last = Some((run.started_ms, run.age));
        let project = self.project(run.project);
        After {
            gap,
            green: project.step(run.exit, run.age),
            same_again: project.repeat(run),
        }
    }

    fn project(&mut self, name: &str) -> &mut Project {
        let at = match self.projects.iter().position(|p| p.name == name) {
            Some(at) => at,
            None => {
                self.projects.push(Project {
                    name: name.to_owned(),
                    passed: None,
                    streak: None,
                });
                self.projects.len() - 1
            }
        };
        &mut self.projects[at]
    }
}

impl Project {
    /// Moves the streak on by one run. A failure begins a streak when none runs; the next pass
    /// ends it and gives how many runs it took and the failure's age.
    fn step(&mut self, exit: i64, age: u32) -> Option<(u32, u32)> {
        match (self.streak.as_mut(), exit) {
            (Some((runs, failed_age)), 0) => {
                let ended = (*runs + 1, *failed_age);
                self.streak = None;
                Some(ended)
            }
            (Some((runs, _)), _) => {
                *runs += 1;
                None
            }
            (None, 1) => {
                self.streak = Some((0, age));
                None
            }
            (None, _) => None,
        }
    }

    /// Whether `run` repeats the pass before it, and remembers `run` for the next one.
    fn repeat(&mut self, run: &Run<'_>) -> bool {
        let this = run.commit.zip(run.args);
        let same = matches!((&self.passed, this), (Some((c, a)), Some((commit, args))) if c == commit && a == args);
        match (run.exit, this) {
            (0, Some((commit, args))) => {
                let (c, a) = self.passed.get_or_insert_with(Default::default);
                commit.clone_into(c);
                args.clone_into(a);
            }
            _ => self.passed = None,
        }
        same
    }
}
