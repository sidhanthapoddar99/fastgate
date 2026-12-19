//! Shared selection and supervised execution for native Git-based checks.

mod execution;
mod gate;
mod history;
pub(super) mod pick;
mod probe;
mod worker;

pub(super) use gate::{SharedClippy, borrowed_rung};

use super::load_args::{load_args, set_arg};
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use clap::{Arg, ArgMatches, Command};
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

    pub(in crate::commands) fn rungs(self) -> &'static [Rung] {
        self.gate_rung().units()
    }

    fn gate_rung(self) -> GateRung {
        match self {
            Self::Lint => GateRung::Lint,
            Self::Typecheck => GateRung::Typecheck,
        }
    }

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
/// the command's end.
fn verify_receipt(
    receipt: &mut fastgate_lint::inputs::receipt::FileReceipt,
    loaded: &Loaded,
    pick: &pick::Pick,
) -> Result<(), Failure> {
    let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
    receipt.verify().map_err(|why| {
        probe::drift(redactor.apply(&format!(
            "could not verify a native input after the check: {why}"
        )))
    })?;
    receipt
        .verify_window()
        .map_err(|why| scan_failed(&why, loaded, pick))?;
    Ok(())
}

/// A scan window that could not start, or could not be read, gives no pass, because it cannot
/// tell an edit during the check from no edit. The scan reads every file below the checkout,
/// Git-ignored ones too, but the names `[cache] exclude` lists where Git tracks nothing, so a path
/// it cannot read must become readable or be left out.
fn scan_failed(why: &std::io::Error, loaded: &Loaded, pick: &pick::Pick) -> Failure {
    let unsure = "could not confirm that no file changed during the check: scan refused";
    let text = match why.kind() {
        std::io::ErrorKind::InvalidData => format!("scan refused: {why}"),
        std::io::ErrorKind::PermissionDenied => match exclusion(why, loaded, pick) {
            Some(name) => format!(
                "{unsure}: permission denied at {why}. Give the user that runs fastgate read \
                 access to it, or, if no check reads it, leave it out of the scan with \
                 `exclude = [{name}]` under `[cache]` in fastgate.toml. The scan reads every \
                 file below the checkout, even one Git ignores, but leaves out each name that \
                 list holds where Git tracks nothing"
            ),
            None => format!(
                "{unsure}: permission denied at {why}. Give the user that runs fastgate read \
                 access to it, or move it out of the folders the check reads; the scan reads \
                 every file there, even one Git ignores"
            ),
        },
        _ => format!("{unsure}: {why}"),
    };
    let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
    probe::drift(redactor.apply(&text))
}

/// The name, written as TOML writes it, that `[cache] exclude` takes to leave out the path `why`
/// names. None when that path is not below the checkout, Git tracks it or something below it, the
/// key refuses its name, or the list holds it already.
fn exclusion(why: &std::io::Error, loaded: &Loaded, pick: &pick::Pick) -> Option<String> {
    let path = fastgate_lint::inputs::receipt::failed_at(why)?;
    let root = fastgate_base::path::canonical(&loaded.root).ok()?;
    let parts = path.strip_prefix(root).ok()?.components();
    let parts: Option<Vec<_>> = parts.map(|part| part.as_os_str().to_str()).collect();
    let below = parts?.join("/");
    let name = path.file_name()?.to_str()?;
    let tracked = |file: &String| {
        file.strip_prefix(&below)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    let listed = loaded
        .project
        .cache
        .exclude
        .iter()
        .any(|listed| listed.value == name);
    let usable = fastgate_workspace::config::CacheSection::takes_exclusion(name);
    (!below.is_empty() && usable && !listed && !pick.tracked.iter().any(tracked))
        .then(|| toml::Value::String(name.to_owned()).to_string())
}

fn load_pick(
    kind: Kind,
    m: &ArgMatches,
    reference: &str,
    base: &mut Option<String>,
    notices: Option<&mut Vec<Diagnostic>>,
) -> Result<(Loaded, Repo, pick::Pick), Failure> {
    let mut loaded = super::run::session_environment::load(m)?;
    let repo = Repo::open(&loaded.root)?;
    let (changed, inventory) =
        repo.changed_inventory(reference, |path| loaded.compiled.ignores_untracked(path))?;
    *base = Some(changed.base.clone());
    let target = m.get_one::<String>("target").map(String::as_str);
    let pick = pick::pick(kind, &loaded, &repo, &changed, &inventory, target)?;
    let mut pick = pick.require_native(kind)?;
    let chosen = crate::selection::checkers(&mut loaded, &pick.names())?;
    pick.warnings.extend(chosen.notes);
    pick.checkers = chosen.checkers;
    if let Some(notices) = notices {
        let names: Vec<_> = pick.units.iter().map(|unit| unit.name.clone()).collect();
        notices.extend(crate::selection::boundaries::warnings(
            &loaded,
            &names,
            Some(&inventory.tracked),
        )?);
    }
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
