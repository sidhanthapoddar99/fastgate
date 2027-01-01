//! What one start of a tool left, and what it adds up to. A pass needs a whole report, a clean
//! exit and no error outside the cases.

use fastgate_base::process::ending::crash;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::contract::{
    Executed, Filter, Listing, Report, ResultSink, RunCtx, RunEnd, SkipCounts, ToolObservation,
    judged_rows,
};
use fastgate_run::judge::said::Folders;
use fastgate_run::judge::tool_error::ToolError;
use fastgate_run::process::Ended;
use fastgate_run::{CaseId, CaseResult, Reported};

/// What the tool reported so far.
pub(super) struct Results<'a> {
    filter: Option<&'a Filter>,
    sink: &'a mut dyn ResultSink,
    rows: Vec<CaseResult>,
    /// The tool and its version, in its own words.
    pub tool: Option<String>,
    /// Errors that belong to no case, such as a rejection nobody handled. Each is the code's fault.
    pub errors: Vec<String>,
    /// Why the report is no evidence.
    pub fault: Option<String>,
    /// The tool ran a test in its own process, and the test ended it.
    pub died: bool,
    pub built: fastgate_run::contract::Built,
    pub warning: Option<(&'static fastgate_diag::Code, String)>,
}

impl<'a> Results<'a> {
    pub(super) fn new(filter: Option<&'a Filter>, sink: &'a mut dyn ResultSink) -> Self {
        Self {
            filter,
            sink,
            rows: Vec::new(),
            tool: None,
            errors: Vec::new(),
            fault: None,
            died: false,
            built: Default::default(),
            warning: None,
        }
    }

    /// Keeps the case, unless the filter left it out: the tool reports such a case as skipped, and
    /// its pattern can take a few too many. A failure always stays, because it explains the exit.
    pub(super) fn case(&mut self, row: CaseResult) {
        if failed(&row) || self.filter.is_none_or(|filter| filter.matches(&row.id)) {
            self.sink.case(row.clone());
            self.rows.push(row);
        }
    }
}

impl Results<'_> {
    /// Fails the case or file `id`, which ran in the tool's own process when that ended. Says
    /// whether it did: a signal from outside, or an end without an error, is no test's failure.
    pub(super) fn died(&mut self, id: CaseId, tool: &str, ended: &Ended) -> bool {
        let crash = crash(ended.exit, ended.signal).map(|crash| format!("crashed with {crash}"));
        let code = ended.exit.filter(|code| *code != 0);
        let exited = || code.map(|code| format!("exited {code}"));
        let Some(how) = crash.or_else(exited).filter(|_| !ended.killed) else {
            return false;
        };
        let mut row = CaseResult::new(id, Reported::Failed, None);
        row.message = Some(format!(
            "{tool} {how} while this ran in its own process, so nothing after it ran"
        ));
        self.died = true;
        self.case(row);
        true
    }
}

fn failed(row: &CaseResult) -> bool {
    matches!(row.reported, Reported::Failed | Reported::TimedOut)
}

pub(super) fn executed(
    start: &super::Start<'_>,
    ended: &Ended,
    mut results: Results<'_>,
) -> Executed {
    let (ctx, tool) = (start.ctx, start.suite.tool.name());
    let Results { filter, rows, .. } = results;
    let outside = outside(ctx, tool, &results.errors);
    let silent = rows.is_empty() && outside.is_none() && results.fault.is_none() && !ended.killed;
    let inventory = match filter {
        Some(filter) if silent => Listing::Missed(filter.missed(ctx.target)),
        _ => Listing::Cases(judged_rows(&rows, filter, SkipCounts::ByName)),
    };
    // An error outside the cases has its own fault, which explains the exit when no case does.
    let exit = match ended.exit {
        Some(1) if outside.is_some() && !rows.iter().any(failed) => Some(0),
        exit => exit,
    };
    let mut faults: Vec<_> = outside.into_iter().collect();
    if ended.exit == Some(1)
        && !ended.killed
        && rows.is_empty()
        && faults.is_empty()
        && let super::Discovery::Candidate(file) = &start.discovery
    {
        let file = ctx.launcher.redact(file);
        match &mut results.fault {
            Some(why) => why.push_str(&format!(". Check whether {tool} includes {file}")),
            None => faults.push(Diagnostic::error(
                &code::NO_TESTS,
                format!(
                    "target {}: {tool} found no tests. Check whether it includes {file}",
                    ctx.target
                ),
            )),
        }
    }
    let end = RunEnd {
        exit,
        killed: ended.killed,
        crashed: ended.exit.is_none() && !ended.killed && !results.died,
        no_cases: silent,
        report: match results.fault {
            Some(why) => Report::Unreadable(why),
            None => Report::Read(rows),
        },
    };
    let mut executed = Executed::new(inventory, Some(end), faults);
    executed.built = results.built;
    executed.tool = ToolObservation::Read(results.tool.unwrap_or_else(|| tool.to_owned()));
    executed.warnings.extend(results.warning.map(|(code, why)| {
        let why = format!("target `{}`: {why}", ctx.target);
        Diagnostic::warning(code, why).of_check(ctx.target)
    }));
    executed
}

fn outside(ctx: &RunCtx<'_>, tool: &str, errors: &[String]) -> Option<Diagnostic> {
    let (target, folders) = (ctx.target, Folders::of(ctx.root, ctx.run));
    let first = errors.first()?;
    let fault = Diagnostic::error(
        &code::TARGET_FAILED,
        format!("target `{target}`: {tool} met an error outside its cases"),
    );
    let error = ToolError {
        text: first.clone(),
        place: folders.place(first, None),
    };
    let fault = ToolError::explain(Some(error), fault);
    Some(
        errors[1..]
            .iter()
            .fold(fault, |fault, more| fault.note(more)),
    )
}
