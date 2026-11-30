//! Read-only lint and format checks over the selected Git changes.

mod pick;
mod probe;
mod worker;

use super::load_args::{CONFIG_VARS, load_args};
use crate::frame::spec::{Ctx, Doc, Example, Exit, Failure, Group, Outcome, Spec};
use crate::selection;
use clap::{Arg, ArgMatches, Command};
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, ExitClass, codes::lint as code};
use fast_gate_git::Repo;
use fast_gate_lint::{Summary, UnitResult, report};

pub const SPEC: Spec = Spec {
    name: "lint",
    group: Group::Lint,
    command,
    run,
    docs: &[Doc {
        path: "lint",
        examples: &[
            Example {
                run: "fast-gate lint",
                does: "Lint and check formatting for the working tree changes since HEAD",
            },
            Example {
                run: "fast-gate lint --changed main python --config fast-gate.toml --tier fast --budget 1m",
                does: "Check one unit using changes since the merge base with main",
            },
        ],
        failing: &[Example {
            run: "fast-gate lint --changed no-such-ref",
            does: "Exit 2: the base does not name a commit",
        }],
        related: &["plan", "lint-tests", "queue"],
        exit_codes: &[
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
            (130, "the foreground user interrupted lint"),
        ],
        schema: Some(include_str!("../../../../schemas/commands/lint.json")),
        env: None,
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    Command::new("lint")
        .about("Lint changed files and check their formatting under a machine lease")
        .long_about("Run the configured lint and format units without editing files. Files are counted from the merge base of the given ref and HEAD, including staged and working tree edits. A tool config change checks the unit's full scope.")
        .arg(Arg::new("changed")
            .long("changed").value_name("REF").default_value("HEAD")
            .help("Compare with the merge base of this Git ref and HEAD"))
        .arg(Arg::new("target")
            .value_name("TARGET")
            .help("Limit the check to this native lint or format unit"))
        .args(load_args())
}

fn run(ctx: &Ctx<'_>, m: &ArgMatches) -> Result<Outcome, Failure> {
    let reference = m.get_one::<String>("changed").expect("a default base");
    let mut base = None;
    let result = execute(ctx, m, reference, &mut base);
    let outcome = match result {
        Ok(report) => report,
        Err(failure) => comparison(reference, base.as_deref(), "").diagnostics(failure.0),
    };
    Ok(worker::publish(
        ctx.json,
        reference,
        base.as_deref(),
        outcome,
    ))
}

fn execute(
    ctx: &Ctx<'_>,
    m: &ArgMatches,
    reference: &str,
    base: &mut Option<String>,
) -> Result<Outcome, Failure> {
    let (loaded, repo, pick) = load_pick(m, reference, base)?;
    let no_work = pick.units.is_empty()
        || (pick.paths.is_empty()
            && pick
                .jobs(&loaded)
                .iter()
                .all(|job| matches!(job.scope, fast_gate_lint::Scope::Changed(_))));
    let observed = probe::Observation::take(&loaded, &repo, &pick, !no_work)?;
    let seal = observed.seal(&loaded, &pick)?;
    if let Some(expected) = &ctx.run_worker
        && (!expected.matches(std::slice::from_ref(&seal)) || expected.target().is_some())
    {
        return Err(probe::drift(
            "the lint plan or its input baseline changed while it waited for a lease",
        ));
    }
    let report = if no_work {
        outcome(ctx.json, reference, &loaded, &pick, &[], &[])
            .diagnostics(loaded.warnings.iter().cloned())
    } else {
        worker::run(ctx, reference, &loaded, &pick, &observed, &seal)?
    };
    probe::Observation::confirm(m, reference, &seal, !no_work)?;
    Ok(report)
}

fn load_pick(
    m: &ArgMatches,
    reference: &str,
    base: &mut Option<String>,
) -> Result<(Loaded, Repo, pick::Pick), Failure> {
    let loaded = selection::load(m)?;
    let repo = Repo::open(&loaded.root)?;
    let changed = repo.changed(reference, |path| loaded.compiled.ignores_untracked(path))?;
    *base = Some(changed.base.clone());
    let target = m.get_one::<String>("target").map(String::as_str);
    let pick = pick::pick(&loaded, &repo, changed, target)?;
    Ok((loaded, repo, pick))
}

pub(super) fn comparison(reference: &str, base: Option<&str>, text: &str) -> Outcome {
    let resolved = base.unwrap_or("unresolved");
    Outcome::new()
        .text(format!(
            "lint changes from {reference} ({resolved})\n{text}"
        ))
        .field("base_ref", reference)
        .field("base", base)
}

fn outcome(
    json: bool,
    reference: &str,
    loaded: &Loaded,
    pick: &pick::Pick,
    results: &[UnitResult],
    skipped: &[String],
) -> Outcome {
    let summary = Summary::of(results);
    let exit = match summary.exit() {
        None => Exit::Passed,
        Some(ExitClass::Failed) => Exit::Failed,
        Some(_) => Exit::CouldNotRun,
    };
    let text = if json {
        String::new()
    } else if results.is_empty() {
        "no changed file required lint or format checks\n".to_owned()
    } else {
        match worker::report::text(results) {
            Ok(text) => text,
            Err(why) => return comparison(reference, Some(&pick.base), "").diagnostic(*why),
        }
    };
    let report = comparison(reference, Some(&pick.base), &text)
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
            "a native lint or format check failed",
        ))
    } else {
        report
    };
    report.exit(exit)
}
