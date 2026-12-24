//! One run of a target: build the project, list its tests, run them in one CTest, and read the
//! report. CTest alone schedules the tests, so fixtures, locks and every other property of a test
//! keep the meaning CTest gives them.

use crate::Builds;
use crate::build::{Builder, Built, Stop};
use crate::folder::{DIGEST, Folder};
use crate::listing::Tests;
use crate::project::{COMPILERS, Project, compiler, environment, read_env, start};
use crate::sharing::{self, Sharing};
use call::{Ended, Place};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::contract::{
    Capabilities, Executed, Filter, Grain, Listing, Report, ResultSink, RunCtx, Runner,
    ToolObservation,
};
use fastgate_run::session::Phase;
use fastgate_run::{CaseId, CaseResult, Reported};
use fastgate_workspace::config::{Run, Suite};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

mod apart;
mod call;
pub(crate) mod lanes;
mod leftovers;
#[cfg(target_os = "linux")]
mod programs;
mod reds;

pub(crate) struct CmakeRunner<'a> {
    pub suite: &'a Suite,
    pub project: Project<'a>,
    pub builds: Builds<'a>,
}

impl Runner for CmakeRunner<'_> {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            grain: Grain::Case,
            filter: true,
        }
    }

    fn execute(
        &self,
        ctx: &RunCtx<'_>,
        filter: Option<&Filter>,
        _phase: &mut Phase,
        sink: &mut dyn ResultSink,
    ) -> Executed {
        let width = fastgate_run::width::test_width(self.suite.parallel, ctx.width);
        let built = match self.build(ctx, width) {
            Ok(built) => built,
            Err(stop) => return Executed::from(stop),
        };
        let mut executed = match self.test(ctx, &built, width, filter, sink) {
            Ok(executed) => executed,
            Err(fault) => Executed::stopped(*fault),
        };
        executed.built.compiled_inputs = Some(built.compiled);
        executed.tool = ToolObservation::Read(format!("cmake {}", built.version));
        executed
    }
}

impl CmakeRunner<'_> {
    /// Builds the target, with shared compiles when they are on.
    fn build(&self, ctx: &RunCtx<'_>, width: u32) -> Result<Built, Stop> {
        let env = environment(ctx.launcher);
        let (all, sharing) = self.site(ctx.root, ctx.run, &env)?;
        match self.build_in(ctx, width, &all, &env, sharing.as_ref()) {
            Err(Stop::Apart(why)) => {
                let why = format!("shares no compiled files with other worktrees: {why}");
                ctx.launcher.note(&why);
                self.build_in(ctx, width, &all, &env, None)
            }
            built => built,
        }
    }

    /// The build folder that the target takes, and keeps until its last test has ended.
    pub(crate) fn folder(
        &self,
        root: &Path,
        run: &Run,
        env: &BTreeMap<String, String>,
    ) -> fastgate_diag::Result<PathBuf> {
        let (all, sharing) = self.site(root, run, env)?;
        Ok(all.join(self.id(root, run, env, sharing.is_some())))
    }

    /// The project's folder of builds, and how the target's compiles are shared there, when they
    /// are.
    fn site(
        &self,
        root: &Path,
        run: &Run,
        env: &BTreeMap<String, String>,
    ) -> fastgate_diag::Result<(PathBuf, Option<Sharing>)> {
        let all = (self.builds)()?;
        let get = |name: &str| env.get(name).cloned();
        if !sharing::wanted(&self.project, root, start(run, root), &get) {
            return Ok((all, None));
        }
        // The compilers see each folder by its own name, with no link above it.
        let all = fastgate_base::path::canonical(&all).unwrap_or(all);
        let sharing = Sharing::find(&all);
        Ok((all, sharing))
    }

    fn build_in(
        &self,
        ctx: &RunCtx<'_>,
        width: u32,
        all: &Path,
        env: &BTreeMap<String, String>,
        sharing: Option<&Sharing>,
    ) -> Result<Built, Stop> {
        let limit = Instant::now() + ctx.run.timeout;
        let waits = || {
            let why = "waits for another run that uses this checkout's build folder";
            ctx.launcher.note(why);
        };
        let folder = Folder::take(
            all,
            &self.id(ctx.root, ctx.run, env, sharing.is_some()),
            ctx.root,
            limit,
            &waits,
        );
        let folder = folder.map_err(|why| fault(ctx, &why))?;
        let builder = Builder {
            ctx,
            project: &self.project,
            sharing,
            env,
            width: width.to_string(),
        };
        let _build = fastgate_base::trace::target_span("cmake_build", ctx.target);
        builder.build(folder)
    }

    /// The name of the target's build folder: what CMake settles in a folder once, so another value
    /// needs a folder of its own.
    fn id(&self, root: &Path, run: &Run, env: &BTreeMap<String, String>, shared: bool) -> String {
        let get = |name: &str| env.get(name).cloned();
        let source = self.project.source(root);
        let cwd = start(run, root);
        let compilers = COMPILERS.map(|row| compiler(&self.project, row, cwd, &get));
        let said = (
            &source,
            self.project.preset,
            self.project.build_type,
            self.project.words,
            &run.wrap,
            compilers,
            self.project.generator(cwd, &get),
            read_env(env.clone().into_iter()).collect::<Vec<_>>(),
        );
        // A folder made before compiles were shared keeps its name, and no shared build takes it.
        let kind = if shared { " shared" } else { "" };
        let digest = Sha256::digest(format!("{said:?}{kind}"));
        fastgate_base::hex::encode(&digest[..DIGEST])
    }

    /// `ctest` on the build, with the target's own words first, so fastgate's are the ones that
    /// count.
    fn ctest(&self, built: &Built, words: &[String]) -> Vec<String> {
        let mut argv = vec![built.ctest.clone()];
        argv.extend_from_slice(&self.suite.args);
        argv.extend(["--test-dir".to_owned(), built.dir.display().to_string()]);
        if let Some(config) = &built.config {
            argv.extend(["-C".to_owned(), config.clone()]);
        }
        argv.extend_from_slice(words);
        argv
    }

    fn list(&self, ctx: &RunCtx<'_>, built: &Built) -> fastgate_diag::Result<Tests> {
        fastgate_base::trace::record_list_call();
        let _list = fastgate_base::trace::agg_target_span("test_list", ctx.target);
        let argv = self.ctest(built, &["--show-only=json-v1".to_owned()]);
        // Listing runs no test, so it is a question; one a plain child cannot answer is asked
        // under the guard, whose log keeps what CTest said.
        let printed = match ctx.launcher.ask_plainly(&argv, ctx.run.timeout) {
            Some(printed) => printed,
            None => listed_under_guard(ctx, &argv)?,
        };
        ctx.launcher.freeze()?;
        Tests::read(&printed, &built.dir).map_err(|why| fault(ctx, &why))
    }

    fn test(
        &self,
        ctx: &RunCtx<'_>,
        built: &Built,
        width: u32,
        filter: Option<&Filter>,
        sink: &mut dyn ResultSink,
    ) -> fastgate_diag::Result<Executed> {
        let tests = self.list(ctx, built)?;
        let ids = tests.ids();
        let mut chosen = tests.chosen(filter);
        if filter.is_some() && chosen.is_empty() {
            return Ok(Executed::new(Listing::Cases(ids), None, Vec::new()));
        }
        if ids.is_empty() {
            let nothing = Ended::of_nothing().end;
            return Ok(Executed::new(
                Listing::Cases(ids),
                Some(nothing),
                vec![no_tests(ctx, &built.dir)],
            ));
        }
        let left_out = left_out(ctx, &tests, &mut chosen)?;
        let place = Place {
            ctx,
            built,
            tests: &tests,
            reds: reds::Reds::new(ctx.target, built),
            width,
        };
        #[cfg(target_os = "linux")]
        let (decided, kept) = {
            let _decide = fastgate_base::trace::target_span("cmake_programs_decide", ctx.target);
            programs::decide(&place, &mut chosen)
        };
        #[cfg(not(target_os = "linux"))]
        let kept: Vec<CaseResult> = Vec::new();
        // CTest reads a choice of no test as a choice of every test.
        let ran = match chosen.is_empty() {
            true => Ok((Ended::of_nothing().end, Vec::new(), apart::Again(false))),
            false => self.run(&place, &chosen, sink),
        };
        place.reds.all_ended();
        let (mut end, warnings, again) = ran?;
        let rows = end.report.rows().unwrap_or_default();
        place.reds.hear_last(rows, ctx.run.budget);
        #[cfg(target_os = "linux")]
        if let (Some(decided), Some(rows)) = (decided, end.report.rows()) {
            let _settle = fastgate_base::trace::target_span("cmake_programs_settle", ctx.target);
            programs::settle(&place, decided, rows, again);
        }
        #[cfg(not(target_os = "linux"))]
        let apart::Again(_) = again;
        end.no_cases &= kept.is_empty();
        if let Report::Read(rows) = &mut end.report {
            rows.extend(left_out);
            rows.extend(kept);
        }
        let rows = end.report.rows().unwrap_or_default();
        let cases = Listing::Cases(selected(ids, rows, filter));
        let mut executed = Executed::new(cases, Some(end), Vec::new());
        executed.warnings = warnings;
        Ok(executed)
    }
}

/// Takes the tests that the project's skip list names out of `chosen`, and gives each a row that
/// says it was skipped. CTest's report tells two tests of one name apart by their order alone, so
/// one of them can stay out of no run.
fn left_out(
    ctx: &RunCtx<'_>,
    tests: &Tests,
    chosen: &mut BTreeSet<&CaseId>,
) -> fastgate_diag::Result<Vec<CaseResult>> {
    let mut rows = Vec::new();
    for id in ctx.left_out.iter().filter(|id| chosen.contains(id)) {
        if !tests.named_once(id) {
            let why = format!(
                "`{id}` cannot be skipped alone, because the project has another test of its name"
            );
            return Err(fault(ctx, &why));
        }
        rows.push(CaseResult::new(id.clone(), Reported::Skipped, None));
    }
    chosen.retain(|id| !ctx.left_out.contains(id));
    Ok(rows)
}

fn failed(row: &CaseResult) -> bool {
    matches!(row.reported, Reported::Failed | Reported::TimedOut)
}

/// The cases to judge. A disabled test, or one that asked to be skipped, is no failure to CTest, so
/// it is counted as skipped beside the others. When nothing else was chosen it stays, and has no
/// result, because then nothing ran.
fn selected(ids: Vec<CaseId>, rows: &[CaseResult], filter: Option<&Filter>) -> Vec<CaseId> {
    let skipped = |id: &CaseId| {
        let mut rows = rows.iter();
        rows.any(|row| row.id == *id && row.reported == Reported::Skipped)
    };
    let chosen = |id: &&CaseId| filter.is_none_or(|filter| filter.matches(id));
    if ids.iter().filter(chosen).all(skipped) {
        return ids;
    }
    ids.into_iter().filter(|id| !skipped(id)).collect()
}

/// Why CTest lists no test. A project often builds its tests only when an option is on.
fn no_tests(ctx: &RunCtx<'_>, dir: &std::path::Path) -> Diagnostic {
    let cache = std::fs::read_to_string(dir.join("CMakeCache.txt")).unwrap_or_default();
    let off = cache
        .lines()
        .filter_map(|line| line.strip_suffix(":BOOL=OFF"));
    let option = off
        .filter(|name| name.contains("TEST") && !name.contains("GTEST"))
        .max_by_key(|name| name.contains("BUILD"));
    let why = match option {
        Some(name) => format!(
            "the option `{name}` is off. If it holds the tests back, set `configure = \
             [\"-D{name}=ON\"]` in the target"
        ),
        None => "if an option holds the tests back, turn it on with `configure = \
                 [\"-D<option>=ON\"]` in the target"
            .to_owned(),
    };
    Diagnostic::error(
        &code::NO_TESTS,
        format!("target `{}`: CTest lists no test; {why}", ctx.target),
    )
}

fn fault(ctx: &RunCtx<'_>, why: &str) -> Box<Diagnostic> {
    ctx.cannot_start(why).boxed()
}

/// What CTest printed for `argv` as a supervised child, or why it could not list the tests.
fn listed_under_guard(ctx: &RunCtx<'_>, argv: &[String]) -> fastgate_diag::Result<String> {
    let mut printed = String::new();
    let ended = ctx.launcher.run(argv, &[], ctx.target_cap(), &mut |line| {
        printed.push_str(line);
        printed.push('\n');
        false
    })?;
    if ended.exit != Some(0) {
        let why = format!("CTest could not list the tests (exit {:?})", ended.exit);
        return Err(fault(ctx, &why));
    }
    Ok(printed)
}
