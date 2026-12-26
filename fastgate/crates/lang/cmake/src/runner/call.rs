//! One call of CTest: what it is asked, and how it ended.

use super::lanes::{self, LANES};
use super::reds::Reds;
use super::{CmakeRunner, failed, fault};
use crate::build::Built;
use crate::listing::Tests;
use crate::project::Project;
use crate::report;
use fastgate_base::fs::claimed::Claimed;
use fastgate_run::contract::{Report, RunCtx, RunEnd};
use fastgate_run::{CaseId, CaseResult};
use std::collections::BTreeSet;

/// The names of the report and of the chosen tests' numbers in the folder of one CTest call.
const REPORT: &str = "ctest.xml";
const CHOSEN: &str = "chosen";
/// The file of a call's exit status, when two calls run at once.
const EXIT: &str = "exit";

/// CTest's exit status when tests failed and nothing else went wrong.
pub(super) const TESTS_FAILED: i32 = 8;

/// What the calls of CTest in one run share.
pub(super) struct Place<'a> {
    pub ctx: &'a RunCtx<'a>,
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    pub project: &'a Project<'a>,
    pub built: &'a Built,
    pub tests: &'a Tests,
    pub reds: Reds<'a>,
    /// How many tests may run at once.
    pub width: u32,
}

/// How one call of CTest ended.
pub(super) struct Ended {
    pub end: RunEnd,
    /// A test that CTest added for the asked ones failed, such as one that cleans up after them.
    pub others_failed: bool,
}

impl Ended {
    /// The end of a call for no test at all.
    pub(super) fn of_nothing() -> Self {
        let end = RunEnd {
            exit: Some(0),
            killed: false,
            report: Report::Read(Vec::new()),
            crashed: false,
            no_cases: true,
        };
        Self {
            end,
            others_failed: false,
        }
    }

    pub(super) fn rows(&self) -> &[CaseResult] {
        self.end.report.rows().unwrap_or_default()
    }

    /// Whether CTest itself came to its end and left its report.
    pub(super) fn is_whole(&self) -> bool {
        self.end.exit.is_some() && !self.end.killed && self.end.report.rows().is_some()
    }

    /// The exit status, or 0 when the failed rows alone explain it.
    pub(super) fn unexplained(&self) -> i32 {
        let explained = !self.others_failed && self.rows().iter().any(failed);
        match self.end.exit {
            Some(TESTS_FAILED) if explained => 0,
            exit => exit.unwrap_or_default(),
        }
    }
}

/// One call of CTest that is ready to start: its folder and its words.
struct Ready {
    folder: Claimed,
    argv: Vec<String>,
}

/// What a failed test printed is in the report, so it must not mix with CTest's own lines.
fn quiet() -> [(String, String); 1] {
    [("CTEST_OUTPUT_ON_FAILURE".to_owned(), "0".to_owned())]
}

impl CmakeRunner<'_> {
    /// One call of CTest for the tests `taken`, at most `width` at once. `each` gets their results
    /// as they end. CTest adds the tests that set up what a taken one needs.
    pub(super) fn call(
        &self,
        place: &Place<'_>,
        taken: &BTreeSet<&CaseId>,
        width: u32,
        each: &mut dyn FnMut(CaseResult),
    ) -> fastgate_diag::Result<Ended> {
        let ctx = place.ctx;
        let scratch = ctx.scratch.producer();
        let scratch = scratch.map_err(|why| fault(ctx, &why.to_string()))?;
        let ready = self.ready(place, scratch.path(), taken, width)?;
        let _run = fastgate_base::trace::target_span("ctest", ctx.target);
        let mut heard = Heard::new(place, taken);
        let ended = ctx
            .launcher
            .run(&ready.argv, &quiet(), ctx.target_cap(), &mut |line| {
                heard.line(line, each);
                true
            })?;
        ctx.launcher.freeze()?;
        self.ended(place, &ready.folder, taken, ended.exit, ended.killed)
    }

    /// Two calls of CTest at once, each for its tests at its width, under one producer.
    pub(super) fn lanes(
        &self,
        place: &Place<'_>,
        calls: [(&BTreeSet<&CaseId>, u32); 2],
        each: &mut dyn FnMut(CaseResult),
    ) -> fastgate_diag::Result<[Ended; 2]> {
        let ctx = place.ctx;
        let [first, second] = calls;
        let scratch = [ctx.scratch.producer(), ctx.scratch.producer()];
        let [one, two] = scratch.map(|made| made.map_err(|why| fault(ctx, &why.to_string())));
        let (one, two) = (one?, two?);
        let ready = [
            self.ready(place, one.path(), first.0, first.1)?,
            self.ready(place, two.path(), second.0, second.1)?,
        ];
        let exits = ready.each_ref().map(|ready| ready.folder.path().join(EXIT));
        let fastgate =
            fastgate_base::own_program::startable().map_err(|why| fault(ctx, &why.to_string()))?;
        let mut argv = vec![fastgate.display().to_string(), LANES.to_owned()];
        argv.extend(lanes::words(&[
            (&exits[0], &ready[0].argv),
            (&exits[1], &ready[1].argv),
        ]));
        let taken: BTreeSet<&CaseId> = first.0.union(second.0).copied().collect();
        let _run = fastgate_base::trace::target_span("ctest", ctx.target);
        let mut heard = Heard::new(place, &taken);
        let ended = ctx
            .launcher
            .run(&argv, &quiet(), ctx.target_cap(), &mut |line| {
                heard.line(line, each);
                true
            })?;
        ctx.launcher.freeze()?;
        let status = |ready: &Ready| {
            let text = ready.folder.read(EXIT).ok().flatten().unwrap_or_default();
            lanes::status(&String::from_utf8_lossy(&text))
        };
        Ok([
            self.ended(
                place,
                &ready[0].folder,
                first.0,
                status(&ready[0]),
                ended.killed,
            )?,
            self.ended(
                place,
                &ready[1].folder,
                second.0,
                status(&ready[1]),
                ended.killed,
            )?,
        ])
    }

    /// The folder, below `scratch`, and the words of a call of CTest for the tests `taken`.
    fn ready(
        &self,
        place: &Place<'_>,
        scratch: &std::path::Path,
        taken: &BTreeSet<&CaseId>,
        width: u32,
    ) -> fastgate_diag::Result<Ready> {
        let Place {
            ctx, built, tests, ..
        } = *place;
        let folder = Claimed::claim(&scratch.join("work"));
        let folder = folder.map_err(|why| fault(ctx, &why))?;
        let file = |name: &str| folder.path().join(name).display().to_string();
        let mut words: Vec<String> = vec![
            format!("-j{width}"),
            "--no-tests=error".into(),
            "--output-junit".into(),
            file(REPORT),
        ];
        let cap = ctx.case_cap().as_secs_f64();
        words.extend(["--timeout".into(), format!("{cap:.3}")]);
        if taken.len() < tests.ids().len() {
            let numbers = tests.numbers(taken);
            let kept = folder.replace(CHOSEN, numbers.as_bytes());
            kept.map_err(|why| fault(ctx, &why))?;
            words.extend(["-I".into(), file(CHOSEN)]);
        }
        let argv = self.ctest(built, &words);
        place.reds.ask(taken);
        Ok(Ready { folder, argv })
    }

    /// How a call that has ended went, from its report in `folder`.
    fn ended(
        &self,
        place: &Place<'_>,
        folder: &Claimed,
        taken: &BTreeSet<&CaseId>,
        exit: Option<i32>,
        killed: bool,
    ) -> fastgate_diag::Result<Ended> {
        let ctx = place.ctx;
        let (report, others) = read(folder, place.built, place.tests, taken);
        // CTest adds the tests that set up what a chosen one needs, whatever it was told.
        if let Some(ran) = others.iter().find(|row| ctx.left_out.contains(&row.id)) {
            let why = format!(
                "`{}` cannot be skipped, because it sets up or cleans up a fixture that other tests need",
                ran.id
            );
            return Err(fault(ctx, &why));
        }
        let others_failed = others.iter().any(failed);
        for row in report.rows().unwrap_or_default() {
            place.reds.hear(row);
            if failed(row) {
                ctx.launcher.note(&row.log_block());
            }
        }
        let end = RunEnd {
            exit,
            killed,
            report,
            crashed: exit.is_none() && !killed,
            no_cases: false,
        };
        Ok(Ended { end, others_failed })
    }
}

/// What the lines of a call say of its tests while it runs.
struct Heard<'a> {
    place: &'a Place<'a>,
    /// The tests that the call was asked for.
    taken: &'a BTreeSet<&'a CaseId>,
    /// Those that started and have not ended.
    running: BTreeSet<CaseId>,
}

impl<'a> Heard<'a> {
    fn new(place: &'a Place<'a>, taken: &'a BTreeSet<&'a CaseId>) -> Self {
        Self {
            place,
            taken,
            running: BTreeSet::new(),
        }
    }

    /// Gives `each` the result that `line` reports, when it is one of the tests asked for.
    fn line(&mut self, line: &str, each: &mut dyn FnMut(CaseResult)) {
        let (tests, running) = (self.place.tests, self.place.ctx.launcher.running());
        if let Some(id) = report::start(line, tests) {
            running.began(id.clone());
            self.running.insert(id.clone());
            return;
        }
        let Some(row) = report::line(line, tests) else {
            return;
        };
        running.ended(&row.id);
        self.running.remove(&row.id);
        if self.taken.contains(&row.id) {
            self.place.reds.hear(&row);
            each(row);
        }
    }
}

/// The call ended, so a test with no end of its own runs no more.
impl Drop for Heard<'_> {
    fn drop(&mut self) {
        let running = self.place.ctx.launcher.running();
        self.running.iter().for_each(|id| running.cut(id));
    }
}

/// The report's rows of the tests `taken`, and those of the tests that CTest added.
fn read(
    folder: &Claimed,
    built: &Built,
    tests: &Tests,
    taken: &BTreeSet<&CaseId>,
) -> (Report, Vec<CaseResult>) {
    let text = match folder.read(REPORT) {
        Ok(Some(bytes)) => String::from_utf8(bytes).map_err(|why| why.to_string()),
        Ok(None) => return (Report::Missing, Vec::new()),
        Err(why) => Err(why),
    };
    match text.and_then(|text| report::rows(&text, tests, built.place.as_ref())) {
        Ok(rows) => {
            let (rows, others): (Vec<_>, Vec<_>) =
                rows.into_iter().partition(|row| taken.contains(&row.id));
            (Report::Read(rows), others)
        }
        Err(why) => (Report::Unreadable(why), Vec::new()),
    }
}
