//! What one start of a tool left, and what it adds up to. A pass needs a whole report, a clean
//! exit and no error outside the cases.

use fastgate_base::process::ending::crash;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::contract::{
    Executed, Filter, Listing, Report, ResultSink, RunCtx, RunEnd, ToolObservation,
};
use fastgate_run::judge::said::Folders;
use fastgate_run::judge::tool_error::ToolError;
use fastgate_run::process::{Ended, Launcher};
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
    pub warning: Option<String>,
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

    /// The cases so far, with secrets masked in their IDs as in the run's report.
    pub(super) fn masked(&self, launcher: &Launcher) -> Vec<CaseResult> {
        let mut rows = self.rows.clone();
        for row in &mut rows {
            row.id.0 = launcher.redact(&row.id.0);
        }
        rows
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
    ctx: &RunCtx<'_>,
    tool: &str,
    ended: &Ended,
    results: Results<'_>,
) -> Executed {
    let Results { filter, rows, .. } = results;
    let outside = outside(ctx, tool, &results.errors);
    let silent = rows.is_empty() && outside.is_none() && results.fault.is_none() && !ended.killed;
    let inventory = match filter {
        Some(filter) if silent => Listing::Missed(missed(ctx.target, filter)),
        _ => Listing::Cases(judged(filter, &rows)),
    };
    // An error outside the cases has its own fault, which explains the exit when no case does.
    let exit = match ended.exit {
        Some(1) if outside.is_some() && !rows.iter().any(failed) => Some(0),
        exit => exit,
    };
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
    let mut executed = Executed::new(inventory, Some(end), outside.into_iter().collect());
    executed.tool = ToolObservation::Read(results.tool.unwrap_or_else(|| tool.to_owned()));
    executed.warnings.extend(results.warning.map(|why| {
        Diagnostic::warning(
            &code::FOREIGN_KEY,
            format!("target `{}`: {why}", ctx.target),
        )
    }));
    executed
}

/// The cases that must give a result. One that skips itself is counted apart, unless the run asks
/// for it by name, because then nothing else proves what was asked.
fn judged(filter: Option<&Filter>, rows: &[CaseResult]) -> Vec<CaseId> {
    let by_name = matches!(filter, Some(Filter::Case(_)));
    rows.iter()
        .filter(|row| by_name || row.reported != Reported::Skipped)
        .map(|row| row.id.clone())
        .collect()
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

pub(super) fn missed(target: &str, filter: &Filter) -> Diagnostic {
    Diagnostic::error(
        &code::FILTER_MATCHES_NOTHING,
        format!(
            "target `{target}`: {} `{}` matches none of its cases",
            filter.flag(),
            filter.text()
        ),
    )
}
