//! Selection and execution of the checks that fastgate runs with a tool it knows: lint, format and
//! types.

pub(super) mod no_tool;
pub(super) mod pick;
mod probe;
mod rung;
mod worker;

pub(super) use probe::drift;
pub(super) use rung::{RungEnd, SharedClippy, borrowed_rung};
pub(super) use worker::Scoped;

use crate::frame::spec::{Exit, Failure, Outcome};
use crate::selection::step::Step;
use fastgate_diag::findings::{Status, UnitResult, report};
use fastgate_diag::{Diagnostic, ExitClass, codes::lint as code};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::keys::gate::GateRung;
use fastgate_workspace::select::Rung;
use serde::Serialize;

pub(super) mod coverage;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub(super) enum Kind {
    Lint,
    Typecheck,
}

impl Kind {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Lint => "lint",
            Self::Typecheck => "typecheck",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Lint => "lint or format",
            Self::Typecheck => "typecheck",
        }
    }

    /// The unit rung whose proof this command asks for: a format unit never proves lint.
    fn unit_rung(self) -> Rung {
        match self {
            Self::Lint => Rung::Lint,
            Self::Typecheck => Rung::Typecheck,
        }
    }

    pub(in crate::commands) fn step(self) -> Step {
        match self {
            Self::Lint => Step::Lint,
            Self::Typecheck => Step::Typecheck,
        }
    }

    /// The one that a step of a run checks itself.
    pub(in crate::commands) fn of_step(step: Step) -> Option<Self> {
        [Self::Lint, Self::Typecheck]
            .into_iter()
            .find(|kind| kind.step() == step)
    }

    /// This kind's one of a pair that was made for both.
    pub(in crate::commands) fn of<T>(self, [lint, typecheck]: &[T; 2]) -> &T {
        match self {
            Self::Lint => lint,
            Self::Typecheck => typecheck,
        }
    }

    pub(in crate::commands) fn rungs(self) -> &'static [Rung] {
        self.gate_rung().units()
    }

    pub(in crate::commands) fn gate_rung(self) -> GateRung {
        match self {
            Self::Lint => GateRung::Lint,
            Self::Typecheck => GateRung::Typecheck,
        }
    }

    fn whole_unit(self) -> bool {
        matches!(self, Self::Typecheck)
    }
}

/// Fails unless the checked files held still while the tools checked them. It is asked once they
/// have ended, before a pass is kept, and the window answers from that look at the rung's end. False
/// asks for one more check, where the caller `repeats` one: a folder changed, and no file is known to.
fn verify_receipt(
    receipt: &mut fastgate_lint::inputs::receipt::FileReceipt,
    loaded: &Loaded,
    repeats: bool,
) -> Result<bool, Failure> {
    let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
    receipt.verify().map_err(|why| {
        probe::drift(redactor.apply(&format!(
            "could not verify a native input after the check: {why}"
        )))
    })?;
    match receipt.verify_window() {
        Ok(_) => Ok(true),
        Err(why) if repeats && fastgate_lint::inputs::receipt::uncertain_folder(&why) => Ok(false),
        Err(why) => Err(scan_failed(&why, loaded)),
    }
}

/// A scan window that could not start, or could not be read, gives no pass, because it cannot
/// tell an edit during the check from no edit.
fn scan_failed(why: &std::io::Error, loaded: &Loaded) -> Failure {
    let unsure = "could not confirm that no file changed during the check: scan refused";
    let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
    let failed = fastgate_lint::inputs::receipt::failed_at(why);
    let hint = || {
        let path = failed?;
        let root = fastgate_base::path::canonical(&loaded.root).ok()?;
        let relative = path.strip_prefix(root).ok()?;
        redactor.visible_ignored(relative)?;
        loaded.project.fastignore.hint(relative)
    };
    let text = match why.kind() {
        std::io::ErrorKind::InvalidData if failed.is_some_and(|path| path.is_dir()) => {
            format!("scan refused: {why}. Something is writing there")
        }
        std::io::ErrorKind::InvalidData => format!("scan refused: {why}"),
        std::io::ErrorKind::PermissionDenied => {
            let mut text = format!(
                "{unsure}: permission denied at {why}. Give the user that runs fastgate read \
                 access to it."
            );
            if let Some(hint) = hint() {
                text.push(' ');
                text.push_str(&hint);
            }
            text
        }
        _ => format!("{unsure}: {why}"),
    };
    probe::drift(redactor.apply(&text))
}

/// What a rung says of its units: each one's result, and what covers the changed files.
fn outcome(
    loaded: &Loaded,
    pick: &pick::Pick,
    results: &[UnitResult],
    skipped: &[String],
    borrowed: (&[&UnitResult], &[String]),
) -> Judged {
    let kind = pick.kind;
    let coverage::Decision {
        uncovered,
        credited,
        waived,
    } = coverage::decide(loaded, pick, results, borrowed);
    let no_work = results.is_empty() && credited.is_empty() && uncovered.is_none();
    let exit = match report::exit(results) {
        None => Exit::Passed,
        Some(ExitClass::Failed) => Exit::Failed,
        Some(_) => Exit::CouldNotRun,
    };
    let report = Outcome::new()
        .field(
            "outcome",
            if uncovered.is_some() {
                "could-not-run"
            } else if no_work {
                "no-work"
            } else {
                "checked"
            },
        )
        .field("units", results)
        .field("skipped_units", skipped)
        .diagnostics(pick.warnings.iter().cloned())
        .diagnostics(report::problems(results));
    let report = if pick.checkers.is_empty() {
        report
    } else {
        report.field("checkers", &pick.checkers)
    };
    let report = if credited.is_empty() {
        report
    } else {
        report.field("lint_credit", &credited)
    };
    let report = if waived.count == 0 {
        report
    } else {
        report
            .field("waived", &waived.shown)
            .field("waived_count", waived.count)
    };
    let failed = (results.iter()).any(|unit| unit.status() == Status::Failed);
    let report = if failed {
        report.diagnostic(Diagnostic::error(
            &code::FINDINGS,
            format!("a native {} check failed", kind.label()),
        ))
    } else {
        report
    };
    Judged {
        outcome: report.diagnostics(uncovered).exit(exit),
        credited: !credited.is_empty(),
    }
}

/// A native rung's report, and whether a pass carried from another rung proved part of it, which
/// the run must confirm again before it keeps the rung.
struct Judged {
    outcome: Outcome,
    credited: bool,
}

/// What each native unit's report may hold. Every unit gets its own allowance under these.
const REPORT_LIMITS: fastgate_lint::ReportLimits = fastgate_lint::ReportLimits {
    bytes: 8 << 20,
    findings: 20_000,
};

fn check_context<'a>(
    loaded: &'a fastgate_workspace::config::Loaded,
    pick: &'a pick::Pick,
    observed: &'a probe::Observation,
    threads: usize,
    control: fastgate_lint::Control<'a>,
) -> fastgate_lint::Ctx<'a> {
    fastgate_lint::Ctx {
        root: &loaded.root,
        project_files: &pick.files,
        threads,
        limit: fastgate_workspace::config::DEFAULT_TIMEOUT,
        control: fastgate_lint::Control {
            report_limits: Some(REPORT_LIMITS),
            publication_baseline: Some(observed.baseline()),
            receipts: Some(&observed.receipts),
            pass_env: &loaded.config.pass_env,
            strip_session_env: &loaded.config.strip_session_env,
            loose: fastgate_lint::run::Loose::of(
                loaded,
                &pick.files,
                &pick.tracked,
                &pick.configuration,
            )
            .with_cached(observed.loose()),
            ..control
        },
    }
}
