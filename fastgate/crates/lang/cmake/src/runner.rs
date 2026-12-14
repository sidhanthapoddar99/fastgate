//! One run of a target: build the project, list its tests, run them in one CTest, and read the
//! report. CTest alone schedules the tests, so fixtures, locks and every other property of a test
//! keep the meaning CTest gives them.

use crate::Builds;
use crate::build::{Builder, Built, Stop};
use crate::folder::{Folder, upkeep};
use crate::listing::Tests;
use crate::project::{COMPILERS, Project, compiler, environment, read_env};
use crate::report;
use fastgate_base::fs::claimed::Claimed;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::contract::{
    Capabilities, Executed, Filter, Grain, Listing, Report, ResultSink, RunCtx, RunEnd, Runner,
    ToolObservation,
};
use fastgate_run::session::Phase;
use fastgate_run::{CaseResult, Reported};
use fastgate_workspace::config::Suite;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::Instant;

/// The report's name in the folder CTest writes it to.
const REPORT: &str = "ctest.xml";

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
        let width = fastgate_run::width::test_width(self.suite.threads, ctx.width).to_string();
        let built = match self.build(ctx, &width) {
            Ok(built) => built,
            Err(stop) => return stop.into(),
        };
        let mut executed = match self.test(ctx, &built, &width, filter, sink) {
            Ok(executed) => executed,
            Err(fault) => Executed::stopped(*fault),
        };
        executed.compiled_inputs = Some(built.compiled);
        executed.tool = ToolObservation::Read(format!("cmake {}", built.version));
        executed
    }
}

impl CmakeRunner<'_> {
    fn build(&self, ctx: &RunCtx<'_>, width: &str) -> Result<Built, Stop> {
        let all = (self.builds)()?;
        upkeep::expire(&all);
        let env = environment(&ctx.run.env);
        let limit = Instant::now() + ctx.run.timeout;
        let waits = || {
            let why = "waits for another run that uses this checkout's build folder";
            ctx.launcher.note(why);
        };
        let folder = Folder::take(&all, &self.id(ctx, &env), ctx.root, limit, &waits);
        let folder = folder.map_err(|why| fault(ctx, &why))?;
        let builder = Builder {
            ctx,
            project: &self.project,
            env: &env,
            width: width.to_owned(),
        };
        let _build = fastgate_base::trace::target_span("cmake_build", ctx.target);
        builder.build(folder)
    }

    /// The name of the target's build folder: what CMake settles in a folder once, so another value
    /// needs a folder of its own.
    fn id(&self, ctx: &RunCtx<'_>, env: &BTreeMap<String, String>) -> String {
        let get = |name: &str| env.get(name).cloned();
        let source = self.project.source(ctx.root);
        let compilers = COMPILERS.map(|row| compiler(&self.project, row, &get));
        let said = (
            &source,
            self.project.preset,
            self.project.build_type,
            self.project.words,
            &ctx.run.wrap,
            compilers,
            self.project.generator(&get),
            read_env(env.clone().into_iter()).collect::<Vec<_>>(),
        );
        let digest = Sha256::digest(format!("{said:?}"));
        fastgate_base::hex::encode(&digest[..12])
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
        let mut printed = String::new();
        let ended = ctx
            .launcher
            .run(&argv, &[], ctx.target_cap(), &mut |line| {
                printed.push_str(line);
                printed.push('\n');
                false
            })?;
        ctx.launcher.freeze()?;
        if ended.exit != Some(0) {
            let why = format!("CTest could not list the tests (exit {:?})", ended.exit);
            return Err(fault(ctx, &why));
        }
        Tests::read(&printed, &built.dir).map_err(|why| fault(ctx, &why))
    }

    fn test(
        &self,
        ctx: &RunCtx<'_>,
        built: &Built,
        width: &str,
        filter: Option<&Filter>,
        sink: &mut dyn ResultSink,
    ) -> fastgate_diag::Result<Executed> {
        let tests = self.list(ctx, built)?;
        let ids = tests.ids();
        let only = match filter.map(|filter| tests.selection(filter)) {
            Some(None) => return Ok(Executed::new(Listing::Cases(ids), None, Vec::new())),
            Some(Some(only)) => only.to_vec(),
            None => Vec::new(),
        };
        if ids.is_empty() {
            let nothing = RunEnd {
                exit: Some(0),
                killed: false,
                report: Report::Read(Vec::new()),
                crashed: false,
                no_cases: true,
            };
            return Ok(Executed::new(
                Listing::Cases(ids),
                Some(nothing),
                vec![no_tests(ctx, &built.dir)],
            ));
        }
        let takes = |row: &CaseResult| filter.is_none_or(|filter| filter.matches(&row.id));
        let end = self.run(ctx, built, (&tests, width, &only), &takes, sink)?;
        let rows = end.report.rows().unwrap_or_default();
        Ok(Executed::new(
            Listing::Cases(selected(ids, rows, filter)),
            Some(end),
            Vec::new(),
        ))
    }

    /// Runs the tests, and keeps the rows `takes` takes. CTest adds the tests that set up what a
    /// chosen one needs.
    fn run(
        &self,
        ctx: &RunCtx<'_>,
        built: &Built,
        (tests, width, only): (&Tests, &str, &[String]),
        takes: &dyn Fn(&CaseResult) -> bool,
        sink: &mut dyn ResultSink,
    ) -> fastgate_diag::Result<RunEnd> {
        let scratch = ctx.scratch.producer();
        let scratch = scratch.map_err(|why| fault(ctx, &why.to_string()))?;
        let folder = Claimed::claim(&scratch.path().join("work"));
        let folder = folder.map_err(|why| fault(ctx, &why))?;
        let mut words: Vec<String> = vec![
            format!("-j{width}"),
            "--no-tests=error".into(),
            "--output-junit".into(),
            folder.path().join(REPORT).display().to_string(),
        ];
        if let Some(cap) = ctx.case_cap() {
            words.extend(["--timeout".into(), format!("{:.3}", cap.as_secs_f64())]);
        }
        words.extend_from_slice(only);
        // What a failed test printed is in the report, so it must not mix with CTest's own lines.
        let quiet = [("CTEST_OUTPUT_ON_FAILURE".to_owned(), "0".to_owned())];
        let _run = fastgate_base::trace::target_span("ctest", ctx.target);
        let argv = self.ctest(built, &words);
        let ended = ctx
            .launcher
            .run(&argv, &quiet, ctx.target_cap(), &mut |line| {
                if let Some(row) = report::line(line, tests).filter(takes) {
                    sink.case(row);
                }
                true
            })?;
        ctx.launcher.freeze()?;
        let report = read(&folder, tests, takes);
        for row in report.rows().unwrap_or_default() {
            if matches!(row.reported, Reported::Failed | Reported::TimedOut) {
                ctx.launcher.note(&row.log_block());
            }
        }
        Ok(RunEnd {
            exit: ended.exit,
            killed: ended.killed,
            report,
            crashed: ended.exit.is_none() && !ended.killed,
            no_cases: false,
        })
    }
}

fn read(folder: &Claimed, tests: &Tests, takes: &dyn Fn(&CaseResult) -> bool) -> Report {
    let text = match folder.read(REPORT) {
        Ok(Some(bytes)) => String::from_utf8(bytes).map_err(|why| why.to_string()),
        Ok(None) => return Report::Missing,
        Err(why) => Err(why),
    };
    match text.and_then(|text| report::rows(&text, tests)) {
        Ok(mut rows) => {
            rows.retain(takes);
            Report::Read(rows)
        }
        Err(why) => Report::Unreadable(why),
    }
}

/// The cases to judge. A disabled test, or one that asked to be skipped, is no failure to CTest, so
/// it is counted as skipped beside the others. When nothing else was chosen it stays, and has no
/// result, because then nothing ran.
fn selected(
    ids: Vec<fastgate_run::CaseId>,
    rows: &[CaseResult],
    filter: Option<&Filter>,
) -> Vec<fastgate_run::CaseId> {
    let skipped = |id: &fastgate_run::CaseId| {
        let mut rows = rows.iter();
        rows.any(|row| row.id == *id && row.reported == Reported::Skipped)
    };
    let chosen = |id: &&fastgate_run::CaseId| filter.is_none_or(|filter| filter.matches(id));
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
    Diagnostic::error(
        &code::CANNOT_START,
        format!("target `{}`: {why}", ctx.target),
    )
    .boxed()
}
