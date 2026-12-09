//! Shared selection and supervised execution for native Git-based checks.

#[cfg(target_os = "linux")]
mod execution;
#[cfg(target_os = "linux")]
mod gate;
#[cfg(target_os = "linux")]
mod history;
pub(super) mod pick;
mod probe;
#[cfg(target_os = "linux")]
mod worker;

#[cfg(target_os = "linux")]
pub(super) use gate::{SharedClippy, borrowed_rung};
#[cfg(not(target_os = "linux"))]
mod portable;
#[cfg(not(target_os = "linux"))]
pub(super) use portable::check as portable_check;

use super::load_args::load_args;
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use clap::{Arg, ArgMatches, Command};
use fastgate_diag::findings::{Summary, UnitResult, report};
use fastgate_diag::{Diagnostic, ExitClass, codes::lint as code};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::Rung;
use serde::Serialize;

pub(super) mod coverage;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub(super) enum Kind {
    Lint,
    Typecheck,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Lint => "lint",
            Self::Typecheck => "typecheck",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Lint => "lint or format",
            Self::Typecheck => "typecheck",
        }
    }

    fn rungs(self) -> &'static [Rung] {
        match self {
            Self::Lint => &[Rung::Lint, Rung::Format],
            Self::Typecheck => &[Rung::Typecheck],
        }
    }

    #[cfg(target_os = "linux")]
    fn initial_memory(self) -> u64 {
        match self {
            Self::Lint => 1 << 30,
            Self::Typecheck => 4 << 30,
        }
    }

    fn whole_unit(self) -> bool {
        matches!(self, Self::Typecheck)
    }
}

pub(super) const EXITS: &[(u8, &str)] = &[
    (
        0,
        "every selected check passed, or no change needed a check",
    ),
    (1, "a tool reported findings that fail the check"),
    (
        2,
        "a config or usage error, including an unknown base or unit",
    ),
    (3, "a selected check could not run"),
    (130, "the foreground user interrupted the check"),
];

pub(super) fn command(kind: Kind) -> Command {
    Command::new(kind.name())
        .arg(
            Arg::new("changed")
                .long("changed")
                .value_name("REF")
                .default_value("HEAD")
                .help("Compare with the merge base of this Git ref and HEAD"),
        )
        .arg(Arg::new("target").value_name("TARGET").help(format!(
            "Limit the check to this native {} unit",
            kind.label()
        )))
        .args(load_args())
}

#[cfg(target_os = "linux")]
pub(super) fn run(kind: Kind, ctx: &Ctx<'_>, m: &ArgMatches) -> Result<Outcome, Failure> {
    let reference = m.get_one::<String>("changed").expect("a default base");
    let mut base = None;
    let result = execution::execute(kind, ctx, m, reference, &mut base);
    let (outcome, receipt) = match result {
        Ok(report) => report,
        Err(failure) => (
            comparison(kind, reference, base.as_deref(), "").diagnostics(failure.0),
            Default::default(),
        ),
    };
    Ok(worker::publish(
        kind,
        ctx.json,
        reference,
        base.as_deref(),
        outcome,
        if ctx.run_worker.is_some() {
            worker::report::Publication::Provisional(&receipt)
        } else {
            worker::report::Publication::Public
        },
    ))
}

fn verify_receipt(
    receipt: &fastgate_lint::inputs::receipt::FileReceipt,
    loaded: &Loaded,
) -> Result<Option<Diagnostic>, Failure> {
    let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
    receipt.verify().map_err(|why| {
        probe::drift(redactor.apply(&format!(
            "could not verify a native input after the check: {why}"
        )))
    })?;
    match receipt.window_has_fifo() {
        Ok(_) => Ok(None),
        Err(why) if why.kind() == std::io::ErrorKind::InvalidData => {
            Err(probe::drift(redactor.apply(&scan_refusal(&why))))
        }
        Err(why) => Ok(Some(Diagnostic::warning(
            &fastgate_diag::codes::home::HOME_IO,
            redactor.apply(&scan_refusal(&why)),
        ))),
    }
}

fn scan_refusal(why: &std::io::Error) -> String {
    if why.kind() == std::io::ErrorKind::PermissionDenied {
        format!("scan refused: permission denied at {why}")
    } else {
        format!("scan refused: {why}")
    }
}

#[cfg(not(target_os = "linux"))]
pub(super) fn run(kind: Kind, ctx: &Ctx<'_>, m: &ArgMatches) -> Result<Outcome, Failure> {
    portable::run(kind, ctx, m)
}

fn load_pick(
    kind: Kind,
    m: &ArgMatches,
    reference: &str,
    base: &mut Option<String>,
) -> Result<(Loaded, Repo, pick::Pick), Failure> {
    let loaded = super::run::session_environment::load(m)?;
    let repo = Repo::open(&loaded.root)?;
    let (changed, inventory) =
        repo.changed_inventory(reference, |path| loaded.compiled.ignores_untracked(path))?;
    *base = Some(changed.base.clone());
    let target = m.get_one::<String>("target").map(String::as_str);
    let pick = pick::pick(kind, &loaded, &repo, &changed, &inventory, target)?;
    Ok((loaded, repo, pick))
}

fn comparison(kind: Kind, reference: &str, base: Option<&str>, text: &str) -> Outcome {
    let resolved = base.unwrap_or("unresolved");
    Outcome::new()
        .text(format!(
            "{header}{text}",
            header = header(kind, reference, resolved)
        ))
        .field("base_ref", reference)
        .field("base", base)
}

fn header(kind: Kind, reference: &str, resolved: &str) -> String {
    format!("{} changes from {reference} ({resolved})\n", kind.name())
}

fn outcome(
    json: bool,
    reference: &str,
    loaded: &Loaded,
    pick: &pick::Pick,
    results: &[UnitResult],
    skipped: &[String],
) -> Outcome {
    let kind = pick.kind;
    let uncovered = coverage::uncovered(loaded, pick, results);
    let no_work = results.is_empty() && uncovered.is_none();
    let summary = Summary::of(results);
    let exit = match summary.exit() {
        None => Exit::Passed,
        Some(ExitClass::Failed) => Exit::Failed,
        Some(_) => Exit::CouldNotRun,
    };
    let text = if json {
        String::new()
    } else if no_work {
        format!("no changed file required {} checks\n", kind.label())
    } else if results.is_empty() {
        String::new()
    } else {
        match results_text(kind, results) {
            Ok(text) => text,
            Err(why) => return comparison(kind, reference, Some(&pick.base), "").diagnostic(*why),
        }
    };
    let report = comparison(kind, reference, Some(&pick.base), &text)
        .field("root", &loaded.root)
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
        .field("summary", summary)
        .field("units", results)
        .field("skipped_units", skipped)
        .diagnostics(report::problems(results));
    let report = if summary.failed != 0 {
        report.diagnostic(Diagnostic::error(
            &code::FINDINGS,
            format!("a native {} check failed", kind.label()),
        ))
    } else {
        report
    };
    report.diagnostics(uncovered).exit(exit)
}

#[cfg(not(target_os = "linux"))]
fn results_text(kind: Kind, results: &[UnitResult]) -> fastgate_diag::Result<String> {
    let mut writer = crate::frame::emit::Bounded::new(8 << 20);
    let too_large = || {
        Diagnostic::error(
            &code::REPORT_LIMIT,
            "the native check report exceeded its output limit",
        )
        .boxed()
    };
    fastgate_diag::findings::report::write_text(&mut writer, results, kind.name())
        .map_err(|_| too_large())?;
    writer.finish().map_err(|_| too_large())
}

#[cfg(target_os = "linux")]
use worker::report::text as results_text;

fn report_budget() -> fastgate_lint::ReportBudget {
    fastgate_lint::ReportBudget::new(8 << 20, 20_000)
}

fn check_context<'a>(
    loaded: &'a fastgate_workspace::config::Loaded,
    pick: &'a pick::Pick,
    observed: &'a probe::Observation,
    threads: usize,
    report_budget: &'a fastgate_lint::ReportBudget,
    control: fastgate_lint::Control<'a>,
) -> fastgate_lint::Ctx<'a> {
    fastgate_lint::Ctx {
        root: &loaded.root,
        project_files: &pick.files,
        tracked_files: &pick.tracked,
        mode: fastgate_workspace::check::Mode::Check,
        threads,
        limit: fastgate_workspace::config::DEFAULT_TIMEOUT,
        control: fastgate_lint::Control {
            report_budget: Some(report_budget),
            publication_baseline: Some(observed.baseline()),
            receipts: Some(&observed.receipts),
            ..control
        },
    }
}
