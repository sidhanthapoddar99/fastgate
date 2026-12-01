//! Shared selection and supervised execution for native Git-based checks.

mod pick;
mod probe;
mod worker;

use super::load_args::load_args;
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use crate::selection;
use clap::{Arg, ArgMatches, Command};
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, ExitClass, codes::lint as code};
use fast_gate_git::Repo;
use fast_gate_lint::{Summary, UnitResult, report};
use fast_gate_select::Rung;
use serde::Serialize;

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
    let command = Command::new(kind.name())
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
        .args(load_args());
    if kind == Kind::Typecheck {
        command.arg(
            Arg::new("verify-warm-tools")
                .long("verify-warm-tools")
                .action(clap::ArgAction::SetTrue)
                .requires("json")
                .help("Compare one eligible mypy unit with dmypy in a separate queue scope"),
        )
    } else {
        command
    }
}

pub(super) fn run(kind: Kind, ctx: &Ctx<'_>, m: &ArgMatches) -> Result<Outcome, Failure> {
    let reference = m.get_one::<String>("changed").expect("a default base");
    let mut base = None;
    let result = execute(kind, ctx, m, reference, &mut base);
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

fn execute(
    kind: Kind,
    ctx: &Ctx<'_>,
    m: &ArgMatches,
    reference: &str,
    base: &mut Option<String>,
) -> Result<(Outcome, fast_gate_lint::inputs::receipt::FileReceipt), Failure> {
    let (loaded, repo, pick) = load_pick(kind, m, reference, base)?;
    let no_work = pick.units.is_empty()
        || (pick.paths.is_empty()
            && pick
                .jobs(&loaded)
                .iter()
                .all(|job| matches!(job.scope, fast_gate_lint::Scope::Changed(_))));
    let observed = probe::Observation::take(&loaded, &repo, &pick, !no_work)?;
    let seal = observed.seal(&loaded, &pick, reference)?;
    if let Some(expected) = &ctx.run_worker
        && (!expected.matches(std::slice::from_ref(&seal)) || expected.target().is_some())
    {
        return Err(probe::drift(format!(
            "the {} plan or its input baseline changed while it waited for a lease",
            kind.name()
        )));
    }
    let mut report = if no_work {
        outcome(ctx.json, reference, &loaded, &pick, &[], &[])
            .diagnostics(loaded.warnings.iter().cloned())
    } else {
        worker::run(ctx, reference, &loaded, &repo, &pick, &observed, &seal)?
    };
    if report.exit_code(ctx.json) == Exit::Interrupted.code() {
        return Ok((report, Default::default()));
    }
    if ctx.run_worker.is_none() {
        observed.confirm(m, reference, &loaded, &pick, !no_work)?;
    }
    let receipt = observed.finish()?;
    if ctx.run_worker.is_none() {
        receipt.verify_publication().map_err(|why| {
            probe::drift(format!(
                "the native inputs could not be verified at publication. {why}"
            ))
        })?;
        if !no_work
            && kind == Kind::Typecheck
            && m.get_flag("verify-warm-tools")
            && let [job] = pick.jobs(&loaded).as_slice()
        {
            super::run::warm::mypy::report(&loaded, &repo, job, &pick.files, &mut report);
        }
    }
    Ok((report, receipt))
}

fn load_pick(
    kind: Kind,
    m: &ArgMatches,
    reference: &str,
    base: &mut Option<String>,
) -> Result<(Loaded, Repo, pick::Pick), Failure> {
    let loaded = selection::load(m)?;
    let repo = Repo::open(&loaded.root)?;
    let (changed, inventory) =
        repo.changed_inventory(reference, |path| loaded.compiled.ignores_untracked(path))?;
    *base = Some(changed.base.clone());
    let target = m.get_one::<String>("target").map(String::as_str);
    let pick = pick::pick(kind, &loaded, &repo, changed, inventory, target)?;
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
    let summary = Summary::of(results);
    let exit = match summary.exit() {
        None => Exit::Passed,
        Some(ExitClass::Failed) => Exit::Failed,
        Some(_) => Exit::CouldNotRun,
    };
    let text = if json {
        String::new()
    } else if results.is_empty() {
        format!("no changed file required {} checks\n", kind.label())
    } else {
        match worker::report::text(kind, results) {
            Ok(text) => text,
            Err(why) => return comparison(kind, reference, Some(&pick.base), "").diagnostic(*why),
        }
    };
    let report = comparison(kind, reference, Some(&pick.base), &text)
        .field("root", &loaded.root)
        .field(
            "outcome",
            if results.is_empty() {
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
    report.exit(exit)
}
