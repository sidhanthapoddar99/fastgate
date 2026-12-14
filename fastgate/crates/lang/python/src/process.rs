//! pytest's processes: one alone, or several side by side, each with a job file that says which
//! files are its own and a private file its results come back in.

mod child;
mod job;
mod ran;

pub(crate) use child::variable;
pub(crate) use job::Job;
pub(crate) use ran::{Outcome, Ran};

use crate::env::Python;
use child::{Done, Ready};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::process::Retire;
use fastgate_run::CaseResult;
use fastgate_run::contract::RunCtx;
use fastgate_run::events::{EVENTS_ENV, Events};
use fastgate_run::process::finish_case_group;
use fastgate_workspace::config::Suite;
use std::cell::Cell;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const REPORTER: [(&str, &str); 2] = [
    (
        "run.py",
        include_str!("../../../../reporters/pytest/run.py"),
    ),
    (
        "plugin.py",
        include_str!("../../../../reporters/pytest/plugin.py"),
    ),
];
/// How often the results are read while the processes run.
const LOOK: Duration = Duration::from_millis(20);
/// A test may bind a Unix socket below its temporary folder, and a socket's path holds 104 bytes
/// on macOS and 108 on Linux, pytest's and the test's own folders included.
const LONGEST_TEMP: usize = 30;

/// Where a target's pytest processes run from, and what they share.
pub(crate) struct Bench<'a> {
    pub ctx: &'a RunCtx<'a>,
    suite: &'a Suite,
    pub python: Python,
    /// The reporter, the jobs and the results.
    files: TempDir,
    /// The tests' temporary folders, on a short path.
    temp: TempDir,
    started: Cell<usize>,
    until: Instant,
}

impl<'a> Bench<'a> {
    pub(crate) fn new(
        ctx: &'a RunCtx<'a>,
        suite: &'a Suite,
        python: Python,
    ) -> fastgate_diag::Result<Self> {
        let folders = || -> std::io::Result<_> {
            let files = ctx.scratch.producer()?;
            for (name, text) in REPORTER {
                std::fs::write(files.path().join(name), text)?;
            }
            let usual = std::env::temp_dir();
            let short = cfg!(windows) || usual.as_os_str().len() <= LONGEST_TEMP;
            let place = if short { usual } else { PathBuf::from("/tmp") };
            Ok((
                files,
                tempfile::Builder::new().prefix("fg-").tempdir_in(place)?,
            ))
        };
        let (files, temp) = folders().map_err(|why| cannot(&why))?;
        Ok(Self {
            ctx,
            suite,
            python,
            files,
            temp,
            started: Cell::new(0),
            until: Instant::now() + ctx.run.timeout,
        })
    }

    /// Runs every job, each in its own process at the same time, and hands `live` each case that
    /// ends well the moment it does. A failure waits, because a second look may explain it.
    ///
    /// `beside` says that the run starts several processes, now or before. A single job after
    /// others is one of them too: the launcher holds the ended leader of a process that it
    /// started alone, and the jobs after it could not prove that nothing is left.
    pub(crate) fn run(
        &self,
        jobs: &[Job],
        beside: bool,
        live: &mut dyn FnMut(CaseResult),
    ) -> fastgate_diag::Result<Vec<Ran>> {
        if beside {
            self.ctx.launcher.authorize_native_cases(self.until)?;
        }
        let ready: Vec<_> = jobs
            .iter()
            .map(|job| self.ready(job))
            .collect::<Result<_, _>>()?;
        let mut ran: Vec<_> = ready
            .iter()
            .map(|one| (Events::follow(&one.events), Ran::default()))
            .collect();
        let ended = self.children(&ready, beside, &mut || {
            for (events, ran) in &mut ran {
                // Every later call gives a fault again, so it is judged at the end.
                let _ = events.more(&mut |event| ran.take(event, live));
            }
        });
        // Every process has ended and been reaped here, so nothing of it may be left.
        let retired = if beside {
            finish_case_group()
        } else {
            (Retire::Clean, None)
        };
        if retired != (Retire::Clean, None) {
            let why = format!("the pytest processes did not end cleanly: {retired:?}");
            return Err(Diagnostic::error(&code::INTERRUPTED, why).boxed());
        }
        let mut all = Vec::new();
        for ((events, mut ran), ended) in ran.into_iter().zip(ended) {
            let (ended, output) = ended?;
            output.lines().for_each(|line| self.ctx.launcher.note(line));
            ran.finish(events, ended, live);
            all.push(ran);
        }
        Ok(all)
    }

    /// Starts every process and waits for all, with a `look` at their results now and then.
    fn children(&self, ready: &[Ready], beside: bool, look: &mut dyn FnMut()) -> Vec<Done> {
        let (launcher, folder) = (self.ctx.launcher, self.ctx.folder);
        let cwd = self.ctx.run.cwd.as_deref().unwrap_or(self.ctx.root);
        let left = self.until.saturating_duration_since(Instant::now());
        std::thread::scope(|scope| {
            let start = |one| match beside {
                true => scope.spawn(move || Ready::beside(one, launcher, folder, cwd, left)),
                false => scope.spawn(move || Ready::alone(one, launcher, left)),
            };
            let children: Vec<_> = ready.iter().map(start).collect();
            while !children.iter().all(|child| child.is_finished()) {
                std::thread::sleep(LOOK);
                look();
            }
            let stopped = |_| Err(cannot(&"its thread stopped"));
            children
                .into_iter()
                .map(|child| child.join().unwrap_or_else(stopped))
                .collect()
        })
    }

    fn ready(&self, job: &Job) -> fastgate_diag::Result<Ready> {
        let index = self.started.replace(self.started.get() + 1);
        let file = |kind: &str| self.files.path().join(format!("{kind}-{index}"));
        let word = |path: PathBuf| path.display().to_string();
        let ctx = self.ctx;
        // Without a budget the target's own limit is the only one.
        let cap = ctx.run.budget.and(ctx.case_cap());
        std::fs::write(file("job"), job.text(ctx.root, cap, ctx.invocation))
            .map_err(|why| cannot(&why))?;
        let mut argv = vec![
            word(self.python.program.clone()),
            word(self.files.path().join("run.py")),
        ];
        argv.extend([word(file("job")), "--".to_owned(), "-o".to_owned()]);
        argv.push(format!("cache_dir={}", word(file("cache"))));
        argv.push(format!(
            "--basetemp={}",
            word(self.temp.path().join(index.to_string()))
        ));
        argv.push("--continue-on-collection-errors".to_owned());
        argv.extend(self.suite.args.iter().chain(&self.suite.paths).cloned());
        let mut env = self.active();
        env.push((EVENTS_ENV.to_owned(), word(file("events"))));
        env.extend(job.variables(ctx.invocation));
        Ok(Ready {
            argv,
            env,
            events: file("events"),
        })
    }

    /// The environment of `python` made active, as `uv run` and an activated shell have it, so a
    /// test that starts `python` or a package's own program gets the same one.
    fn active(&self) -> Vec<(String, String)> {
        let Some((env, programs)) = self.python.env.as_ref().zip(self.python.program.parent())
        else {
            return Vec::new();
        };
        let path = variable(self.ctx.launcher, "PATH").unwrap_or_default();
        let paths = [programs.to_owned()]
            .into_iter()
            .chain(std::env::split_paths(&path));
        let paths = std::env::join_paths(paths)
            .ok()
            .and_then(|path| path.into_string().ok());
        let env = ("VIRTUAL_ENV".to_owned(), env.display().to_string());
        paths
            .map(|path| ("PATH".to_owned(), path))
            .into_iter()
            .chain([env])
            .collect()
    }
}

fn cannot(why: &dyn std::fmt::Display) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::CANNOT_START,
        format!("pytest could not be started: {why}"),
    )
    .next_from_cause()
    .boxed()
}
