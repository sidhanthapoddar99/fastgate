//! One agent session's runs in the order they are added: the time since its run before, and in
//! each project the streak since a failure and the last pass, to tell a repeat of a pass. The
//! state is kept per session in the store, so a run added later goes on from where its session
//! stood.

use rusqlite::{Connection, OptionalExtension, Transaction, params};

/// One run as the session sees it.
pub(super) struct Run<'a> {
    pub(super) project: &'a str,
    pub(super) exit: i64,
    pub(super) started_ms: i64,
    pub(super) day: &'a str,
    pub(super) commit: Option<&'a str>,
    pub(super) args: Option<&'a str>,
}

/// What a run's session says of it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct After {
    /// The time since the session's run before it.
    pub(super) gap_ms: Option<u64>,
    /// The runs a streak took, from the failure that began it to this pass, the pass included.
    pub(super) green: Option<u32>,
    /// It followed a pass in its project with the same commit and arguments.
    pub(super) same_again: bool,
}

/// One session as it stands after its last added run.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Session {
    /// The local day of its newest run, which keeps it while that day is kept.
    day: String,
    last_ms: Option<i64>,
    projects: Vec<Project>,
}

/// A project within one session.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Project {
    name: String,
    /// The last run passed, and its commit and arguments when both were recorded.
    passed: Option<(String, String)>,
    /// Runs since the failure that began the current streak.
    streak: Option<u32>,
}

impl Session {
    /// The session's fold over its full runs only, or over every run, as the store keeps it, or a
    /// new one.
    pub(super) fn load(
        conn: &Connection,
        (key, full_only): (&str, bool),
    ) -> rusqlite::Result<Self> {
        let found = conn
            .prepare_cached(
                "SELECT day, last_ms FROM session_state WHERE session = ?1 AND full_only = ?2",
            )?
            .query_row(params![key, full_only], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        let Some((day, last_ms)) = found else {
            return Ok(Self::default());
        };
        let mut statement = conn.prepare_cached(
            "SELECT project, passed_commit, passed_args, streak FROM session_project
             WHERE session = ?1 AND full_only = ?2 ORDER BY project",
        )?;
        let projects = statement.query_map(params![key, full_only], |row| {
            let commit: Option<String> = row.get(1)?;
            let args: Option<String> = row.get(2)?;
            Ok(Project {
                name: row.get(0)?,
                passed: commit.zip(args),
                streak: row.get(3)?,
            })
        })?;
        Ok(Self {
            day,
            last_ms: Some(last_ms),
            projects: projects.collect::<rusqlite::Result<_>>()?,
        })
    }

    /// Keeps the session as it stands.
    pub(super) fn save(
        &self,
        tx: &Transaction<'_>,
        (key, full_only): (&str, bool),
    ) -> rusqlite::Result<()> {
        let Some(last_ms) = self.last_ms else {
            return Ok(());
        };
        tx.prepare_cached(
            "INSERT INTO session_state (session, full_only, day, last_ms) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (session, full_only) DO UPDATE SET day = excluded.day,
               last_ms = excluded.last_ms",
        )?
        .execute(params![key, full_only, self.day, last_ms])?;
        for p in &self.projects {
            let (commit, args) = p.passed.as_ref().map(|(c, a)| (c, a)).unzip();
            tx.prepare_cached(
                "INSERT INTO session_project (session, full_only, project, passed_commit,
                   passed_args, streak)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (session, full_only, project) DO UPDATE SET
                   passed_commit = excluded.passed_commit, passed_args = excluded.passed_args,
                   streak = excluded.streak",
            )?
            .execute(params![key, full_only, p.name, commit, args, p.streak])?;
        }
        Ok(())
    }

    /// Moves on to `run`, the session's next one.
    pub(super) fn follow(&mut self, run: &Run<'_>) -> After {
        let gap_ms = self
            .last_ms
            .map(|ms| u64::try_from(run.started_ms - ms).unwrap_or(0));
        self.last_ms = Some(
            self.last_ms
                .map_or(run.started_ms, |ms| ms.max(run.started_ms)),
        );
        if run.day > self.day.as_str() {
            run.day.clone_into(&mut self.day);
        }
        let project = self.project(run.project);
        After {
            gap_ms,
            green: project.step(run.exit),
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
    /// ends it and gives how many runs it took.
    fn step(&mut self, exit: i64) -> Option<u32> {
        match (self.streak.as_mut(), exit) {
            (Some(runs), 0) => {
                let ended = *runs + 1;
                self.streak = None;
                Some(ended)
            }
            (Some(runs), _) => {
                *runs += 1;
                None
            }
            (None, 1) => {
                self.streak = Some(0);
                None
            }
            (None, _) => None,
        }
    }

    /// Whether `run` repeats the pass before it, and remembers `run` for the next one.
    fn repeat(&mut self, run: &Run<'_>) -> bool {
        let this = run.commit.zip(run.args);
        let same = matches!((&self.passed, this), (Some((c, a)), Some((commit, args))) if c == commit && a == args);
        self.passed = match (run.exit, this) {
            (0, Some((commit, args))) => Some((commit.to_owned(), args.to_owned())),
            _ => None,
        };
        same
    }
}
