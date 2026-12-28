//! Vitest and Jest: the selected runtime starts the tool from the project's own `node_modules`, and fastgate's
//! reporter writes each case to a file of this start alone.

use super::chosen::Chosen;
use super::report::Results;
use super::{OLDEST_JEST, OLDEST_VITEST, Start, stopped};
use crate::near::{self, own_jest_sequencer};
use crate::{Folder, install};
use fastgate_base::env::NEAR_ENV;
use fastgate_run::events::{CaseKey, EVENTS_ENV, Event, Events, Fault, ROOT_ENV};
use fastgate_run::process::Ended;
use fastgate_workspace::config::SuiteTool;
use fastgate_workspace::near::Near;
use std::cell::RefCell;
use std::path::Path;
use std::time::{Duration, Instant};

const VITEST: &str = include_str!("../../../../../reporters/vitest.mjs");
const JEST: &str = include_str!("../../../../../reporters/jest.cjs");
const NEAR: &str = include_str!("../../../../../reporters/near.cjs");
const SEQUENCER: &str = include_str!("../../../../../reporters/jest-sequencer.cjs");
const FILES_ENV: &str = "FASTGATE_FILES";
/// How often new results are read while the tool prints.
const PAUSE: Duration = Duration::from_millis(50);

/// Runs the tool.
pub(super) fn run(
    start: &Start<'_>,
    jest_cache: Folder<'_>,
    fresh: bool,
    results: &mut Results<'_>,
) -> fastgate_diag::Result<Ended> {
    let ctx = start.ctx;
    let cache = match start.suite.tool {
        SuiteTool::Vitest { .. } => None,
        _ => Some(jest_cache()?),
    };
    let (program, mut ours) = match &cache {
        None => vitest(start)?,
        Some(cache) => jest(start, cache, fresh)?,
    };
    if start.allow_empty() {
        ours.push("--passWithNoTests".to_owned());
    }
    let events = start.folder.join("events");
    let root = fastgate_base::path::canonical(ctx.root)
        .map_err(|e| stopped(ctx, &format!("the project's folder could not be read: {e}")))?;
    let mut env = vec![
        (EVENTS_ENV.to_owned(), events.to_string_lossy().into_owned()),
        (ROOT_ENV.to_owned(), root.to_string_lossy().into_owned()),
    ];
    if fresh {
        env.push(("VITEST_FS_MODULE_CACHE".to_owned(), "false".to_owned()));
    }
    let selected = start.selected_paths();
    let files = match &cache {
        None => {
            if !selected.is_empty() {
                let body = super::exact::vitest_json(start.cwd, &selected);
                let exact = reporter(start, "files.json", &body)?;
                env.push((FILES_ENV.to_owned(), exact));
            }
            selected
        }
        Some(_) => super::exact::jest(start, &selected, &mut ours),
    };
    // The scan of the change ends with this start, before its folder goes.
    let _near = near(start, &mut env, &mut ours)?;
    let seen = RefCell::new(Seen {
        events: Events::follow(&events).telling(ctx.launcher.running()),
        results,
        read: Instant::now(),
        now: None,
    });
    let ended = ctx.launcher.run_observed(
        &start.argv(&program, files, ours),
        &env,
        ctx.target_cap(),
        &mut |_| {
            seen.borrow_mut().look();
            true
        },
        &mut |line| seen.borrow_mut().stderr(line, cache.is_some()),
    )?;
    let retired = ctx.launcher.freeze().map_err(|fault| fault.cause);
    let tool = start.suite.tool.name();
    seen.into_inner().finish(retired.err(), tool, &ended);
    Ok(ended)
}

/// What starts the tool, and the flags fastgate gives it.
type Command = (Vec<String>, Vec<String>);

fn vitest(start: &Start<'_>) -> fastgate_diag::Result<Command> {
    let mut program = program(start, OLDEST_VITEST)?;
    program.push("run".to_owned());
    let ours = vec![
        format!("--reporter={}", reporter(start, "vitest.mjs", VITEST)?),
        "--reporter=default".to_owned(),
        format!("--maxWorkers={}", start.width),
        // Vitest refuses a forgotten `.only` by itself only where it finds `CI`.
        "--allowOnly=false".to_owned(),
    ];
    Ok((program, ours))
}

fn jest(start: &Start<'_>, cache: &Path, fresh: bool) -> fastgate_diag::Result<Command> {
    let program = program(start, OLDEST_JEST)?;
    let mut ours = vec![
        format!("--maxWorkers={}", start.width),
        format!("--cacheDirectory={}", cache.display()),
        // A missing snapshot fails, and none is written.
        "--ci".to_owned(),
        // Jest would start Watchman's server, which outlives the run.
        "--watchman=false".to_owned(),
        format!("--reporters={}", reporter(start, "jest.cjs", JEST)?),
        "--reporters=default".to_owned(),
    ];
    ours.extend(fresh.then(|| "--no-cache".to_owned()));
    Ok((program, ours))
}

/// Starts the scan that ranks the test files against the run's change, and tells the tool where its
/// answer goes. Only a run of every file over a change has one, and Jest only where the project
/// names no sequencer of its own.
fn near(
    start: &Start<'_>,
    env: &mut Vec<(String, String)>,
    ours: &mut Vec<String>,
) -> fastgate_diag::Result<Option<Near>> {
    let ctx = start.ctx;
    if ctx.changed.is_empty() || *start.chosen != Chosen::default() {
        return Ok(None);
    }
    match start.suite.tool {
        SuiteTool::Vitest { .. } => {}
        SuiteTool::Jest if !own_jest_sequencer(ctx.root, start.cwd, &start.suite.args) => {
            let sequencer = reporter(start, "jest-sequencer.cjs", SEQUENCER)?;
            ours.push(format!("--testSequencer={sequencer}"));
        }
        _ => return Ok(None),
    }
    reporter(start, "near.cjs", NEAR)?;
    let answer = start.folder.join("near");
    env.push((NEAR_ENV.to_owned(), answer.to_string_lossy().into_owned()));
    Ok(Some(near::start(
        ctx.root,
        ctx.changed,
        ctx.case_order,
        answer,
    )))
}

/// The target's own program, or Node with the tool's script.
fn program(start: &Start<'_>, oldest: u32) -> fastgate_diag::Result<Vec<String>> {
    if let Some(own) = start.executable() {
        return Ok(vec![own]);
    }
    let name = start.suite.tool.name();
    let found = install::tool(start.ctx.root, start.cwd, name, oldest)
        .map_err(|why| stopped(start.ctx, &why))?;
    let script = found.script.to_string_lossy().into_owned();
    Ok(match crate::runtime(start.suite) {
        "bun" => vec!["bun".into(), "--no-env-file".into(), "--bun".into(), script],
        _ => vec!["node".into(), script],
    })
}

/// Writes fastgate's reporter beside the report of this start.
fn reporter(start: &Start<'_>, name: &str, text: &str) -> fastgate_diag::Result<String> {
    let path = start.folder.join(name);
    std::fs::write(&path, text).map_err(|e| {
        stopped(
            start.ctx,
            &format!("its reporter could not be written: {e}"),
        )
    })?;
    Ok(path.to_string_lossy().into_owned())
}

/// The tool's results as they are written.
struct Seen<'r, 'a> {
    events: Events,
    results: &'r mut Results<'a>,
    read: Instant,
    /// What runs now in the tool's own process.
    now: Option<CaseKey>,
}

impl Seen<'_, '_> {
    fn stderr(&mut self, line: &str, jest: bool) {
        self.look();
        if jest
            && let Some(handles) = line.strip_prefix("fastgate: ending Jest after open handles: ")
        {
            self.results.warning = Some((
                &fastgate_diag::codes::run::OPEN_HANDLES,
                format!(
                    "Jest stayed open after its report. fastgate ended it after three more seconds \
                     with resources still active ({}).",
                    handles.trim()
                ),
            ));
        }
    }

    /// Reads what is new. A fault stays and is told at the end.
    fn look(&mut self) {
        if self.read.elapsed() >= PAUSE {
            let (results, now) = (&mut *self.results, &mut self.now);
            let _ = self.events.more(&mut |event| take(results, now, event));
            self.read = Instant::now();
        }
    }

    /// Reads the rest. `unretired` says why a process of the tool may still write.
    fn finish(mut self, unretired: Option<String>, tool: &str, ended: &Ended) {
        let (results, now) = (&mut *self.results, &mut self.now);
        let end = self.events.finish(&mut |event| take(results, now, event));
        if unretired.is_none()
            && matches!(end, Err(Fault::NoEnd))
            && let Some(now) = &self.now
            && self.results.died(now.id(), tool, ended)
        {
            return;
        }
        let fault = match end {
            Ok(_) => None,
            // The errors the tool reported are told one by one.
            Err(Fault::Tool(_)) if !self.results.errors.is_empty() => None,
            Err(why) => Some(why.to_string()),
        };
        let running: Vec<_> = self.events.running().map(|key| key.id().0).collect();
        self.results.fault = unretired.or(fault).map(|why| match running.as_slice() {
            [] => why,
            cases => format!("{why}. These cases had not ended: {}", cases.join(", ")),
        });
    }
}

fn take(results: &mut Results<'_>, now: &mut Option<CaseKey>, event: Event) {
    match event {
        Event::Now(it) if it.own => *now = Some(it.key),
        Event::File(_) => *now = None,
        Event::Modules { paths, .. } => results.built.loaded_modules(paths),
        Event::Start(start) => results.tool = Some(format!("{} {}", start.tool, start.version)),
        Event::Case(case) => results.case(case.result()),
        Event::Fault { message } => results.errors.push(message),
        _ => {}
    }
}
