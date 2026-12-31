//! Shared selection and supervised execution for native Git-based checks.

mod commands;
mod execution;
mod gate;
mod history;
pub(super) mod no_tool;
pub(super) mod pick;
mod probe;
mod worker;

pub(super) use gate::{RungEnd, SharedClippy, borrowed_rung};
pub(super) use probe::drift;
pub(super) use worker::Scoped;

use super::load_args::{load_args, set_arg};
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use crate::selection::unseen::{Seen, Sight};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::findings::{Summary, UnitResult, report};
use fastgate_diag::{Diagnostic, ExitClass, codes::lint as code};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::keys::gate::GateRung;
use fastgate_workspace::git::{Place, Repo};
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

pub(super) const EXITS: &[(u8, &str)] = &[
    (
        0,
        "every selected check passed, or no change needed a check",
    ),
    (1, "a tool reported findings that fail the check"),
    (
        2,
        "a config or usage error, including an unknown base or check",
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
        .arg(Arg::new("target").value_name("CHECK").help(format!(
            "Run only this check, such as `api.{}`",
            kind.name()
        )))
        .arg(
            Arg::new("no-cache")
                .long("no-cache")
                .action(ArgAction::SetTrue)
                .help("Run every check fresh, also an unchanged one, and use no answer from mypy's cache. It saves no pass"),
        )
        .arg(
            Arg::new("agent")
                .long("agent")
                .action(ArgAction::SetTrue)
                .help("Print a compact summary with the first findings and the verdict. --json takes precedence"),
        )
        .args(load_args())
        .arg(set_arg())
}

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

/// Fails unless the checked files held still while the command checked them. The worker calls it
/// once its tools have ended, before it keeps a pass, and the window answers from that check at
/// the command's end. False asks for one fresh check before any pass is kept.
fn verify_receipt(
    receipt: &mut fastgate_lint::inputs::receipt::FileReceipt,
    loaded: &Loaded,
    can_repeat: bool,
) -> Result<bool, Failure> {
    let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
    receipt.verify().map_err(|why| {
        probe::drift(redactor.apply(&format!(
            "could not verify a native input after the check: {why}"
        )))
    })?;
    match receipt.verify_window() {
        Ok(_) => Ok(true),
        Err(e) if can_repeat && fastgate_lint::inputs::receipt::uncertain_folder(&e) => Ok(false),
        Err(e) => Err(scan_failed(&e, loaded)),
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

fn load_pick(
    kind: Kind,
    m: &ArgMatches,
    (reference, sight): (&str, Sight<'_>),
    base: &mut Option<String>,
    notices: Option<&mut Vec<Diagnostic>>,
) -> Result<(Loaded, Repo, pick::Pick, Option<Seen>), Failure> {
    let mut loaded = super::run::session_environment::load(m)?;
    let repo = Repo::open(&loaded.root)?;
    crate::runview::keep_indexes(&loaded, &repo);
    let (changed, inventory) =
        repo.changed_inventory(reference, |path| loaded.compiled.ignores_untracked(path))?;
    *base = Some(changed.base.clone());
    let target = m.get_one::<String>("target").map(String::as_str);
    let (mut pick, seen) = pick::pick(kind, (&loaded, &repo, sight), &changed, &inventory, target)?;
    let chosen = crate::selection::checkers(&mut loaded, &pick.names())?;
    pick.warnings.extend(chosen.notes);
    pick.checkers = chosen.checkers;
    if let Some(notices) = notices {
        let names: Vec<_> = pick.units.iter().map(|unit| unit.name.clone()).collect();
        notices.extend(crate::selection::boundaries::warnings(
            &loaded,
            &names,
            Some(&inventory.tracked),
            || Ok(&repo),
        )?);
    }
    Ok((loaded, repo, pick, seen))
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Output {
    Full,
    Agent,
    Json,
}

fn outcome(
    output: Output,
    reference: &str,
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
    let summary = Summary::of(results);
    let exit = match summary.exit() {
        None => Exit::Passed,
        Some(ExitClass::Failed) => Exit::Failed,
        Some(_) => Exit::CouldNotRun,
    };
    let no_tool = pick.no_tool(loaded);
    let text = match human_text(output, kind, no_work, results, (&credited, &waived)) {
        Ok(text) if output == Output::Json => text,
        Ok(text) => text + &coverage::stand_in_text(kind, loaded, results) + &no_tool.text(),
        Err(why) => {
            let outcome = comparison(kind, reference, Some(&pick.base), "").diagnostic(*why);
            return Judged {
                outcome,
                credited: false,
            };
        }
    };
    let report = comparison(kind, reference, Some(&pick.base), &text)
        .field("root", &loaded.root)
        .field("checkout", Place::of(&loaded.root))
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
    let report = if no_tool.is_empty() {
        report
    } else {
        report.field("without_tool", no_tool.document())
    };
    let report = if summary.failed != 0 {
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

/// The report's text: nothing for JSON, the units' results, and what the rung took from another.
fn human_text(
    output: Output,
    kind: Kind,
    no_work: bool,
    results: &[UnitResult],
    (credited, waived): (
        &std::collections::BTreeMap<String, Vec<String>>,
        &coverage::Waivers,
    ),
) -> fastgate_diag::Result<String> {
    if output == Output::Json {
        return Ok(String::new());
    }
    let mut text = if no_work {
        format!("no changed file required {} checks\n", kind.label())
    } else if results.is_empty() {
        String::new()
    } else {
        results_text(kind, results, output == Output::Agent)?
    };
    text.push_str(&coverage::credit_text(kind.name(), credited));
    text.push_str(&coverage::waived_text(
        kind.name(),
        &waived.shown,
        waived.count,
    ));
    Ok(text)
}

/// A native rung's report, and whether a pass carried from another rung proved part of it, which
/// the gate must confirm again before it keeps the rung.
struct Judged {
    outcome: Outcome,
    credited: bool,
}

use worker::report::text as results_text;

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
