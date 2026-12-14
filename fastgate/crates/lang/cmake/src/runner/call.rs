//! One call of CTest: what it is asked, and how it ended.

use super::{CmakeRunner, failed, fault};
use crate::build::Built;
use crate::listing::Tests;
use crate::report;
use fastgate_base::fs::claimed::Claimed;
use fastgate_run::contract::{Report, RunCtx, RunEnd};
use fastgate_run::{CaseId, CaseResult};
use std::collections::BTreeSet;

/// The names of the report and of the chosen tests' numbers in the folder of one CTest call.
const REPORT: &str = "ctest.xml";
const CHOSEN: &str = "chosen";

/// CTest's exit status when tests failed and nothing else went wrong.
const TESTS_FAILED: i32 = 8;

/// What the calls of CTest in one run share.
pub(super) struct Place<'a> {
    pub ctx: &'a RunCtx<'a>,
    pub built: &'a Built,
    pub tests: &'a Tests,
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
        let Place {
            ctx, built, tests, ..
        } = *place;
        let scratch = ctx.scratch.producer();
        let scratch = scratch.map_err(|why| fault(ctx, &why.to_string()))?;
        let folder = Claimed::claim(&scratch.path().join("work"));
        let folder = folder.map_err(|why| fault(ctx, &why))?;
        let file = |name: &str| folder.path().join(name).display().to_string();
        let mut words: Vec<String> = vec![
            format!("-j{width}"),
            "--no-tests=error".into(),
            "--output-junit".into(),
            file(REPORT),
        ];
        if let Some(cap) = ctx.case_cap() {
            words.extend(["--timeout".into(), format!("{:.3}", cap.as_secs_f64())]);
        }
        if taken.len() < tests.ids().len() {
            let numbers = tests.numbers(taken);
            let kept = folder.replace(CHOSEN, numbers.as_bytes());
            kept.map_err(|why| fault(ctx, &why))?;
            words.extend(["-I".into(), file(CHOSEN)]);
        }
        // What a failed test printed is in the report, so it must not mix with CTest's own lines.
        let quiet = [("CTEST_OUTPUT_ON_FAILURE".to_owned(), "0".to_owned())];
        let _run = fastgate_base::trace::target_span("ctest", ctx.target);
        let argv = self.ctest(built, &words);
        let ended = ctx
            .launcher
            .run(&argv, &quiet, ctx.target_cap(), &mut |line| {
                let row = report::line(line, tests);
                if let Some(row) = row.filter(|row| taken.contains(&row.id)) {
                    each(row);
                }
                true
            })?;
        ctx.launcher.freeze()?;
        let (report, others) = read(&folder, built, tests, taken);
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
            if failed(row) {
                ctx.launcher.note(&row.log_block());
            }
        }
        let end = RunEnd {
            exit: ended.exit,
            killed: ended.killed,
            report,
            crashed: ended.exit.is_none() && !ended.killed,
            no_cases: false,
        };
        Ok(Ended { end, others_failed })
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
