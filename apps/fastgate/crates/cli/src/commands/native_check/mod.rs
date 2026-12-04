//! Shared selection and supervised execution for native Git-based checks.

mod cache;
mod execution;
mod fifo;
mod gate;
mod history;
pub(super) mod pick;
mod probe;
mod shadow;
mod tree;
mod worker;

pub(super) use gate::{EditClippy, borrowed, borrowed_rung, credited_batch};

use super::load_args::load_args;
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use clap::{Arg, ArgMatches, Command};
use fastgate_config::Loaded;
use fastgate_diag::{Diagnostic, ExitClass, codes::lint as code};
use fastgate_git::Repo;
use fastgate_lint::{Summary, UnitResult, report};
use fastgate_select::Rung;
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
        .args(load_args())
        .arg(
            Arg::new("no-cache")
                .long("no-cache")
                .action(clap::ArgAction::SetTrue)
                .help("Run every selected unit without reading or writing stored verdicts"),
        );
    if kind == Kind::Typecheck {
        command
            .arg(
                Arg::new("verify-warm-tools")
                    .long("verify-warm-tools")
                    .action(clap::ArgAction::SetTrue)
                    .requires("json")
                    .help("Compare one eligible mypy unit with dmypy in a separate queue scope"),
            )
            .arg(
                Arg::new("use-warm-tools")
                    .long("use-warm-tools")
                    .action(clap::ArgAction::SetTrue)
                    .requires("json")
                    .conflicts_with("verify-warm-tools")
                    .help("Use a passing dmypy verdict after three agreements on the same inputs"),
            )
    } else {
        command
    }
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

fn settle(
    receipt: &mut worker::report::Evidence,
    loaded: &Loaded,
    repo: &Repo,
    cache_paths: &std::collections::BTreeMap<String, fastgate_lint::run::CacheWatch>,
) -> Result<(Vec<Diagnostic>, bool), Failure> {
    if receipt.live.is_empty() && receipt.cache.is_empty() {
        return Ok((Vec::new(), false));
    }
    let records = std::mem::take(&mut receipt.cache);
    let reused = records
        .iter()
        .any(|record| matches!(record, cache::Pending::Hit(_)));
    let has_fifo = match receipt.live.publication_has_fifo() {
        Ok(has_fifo) => has_fifo,
        Err(why) if reused || input_changed(&why) => return Err(probe::drift(scan_refusal(&why))),
        Err(why) => return Ok((vec![publication_warning(loaded, &scan_refusal(&why))], true)),
    };
    if receipt.fifo == fifo::FifoProof::Opened {
        let why = "a native checker opened a FIFO";
        if reused {
            return Err(probe::drift(why));
        }
        return Ok((vec![publication_warning(loaded, why)], true));
    }
    if has_fifo {
        if reused {
            return Err(probe::drift(
                "a FIFO was found after legacy reuse chose a verdict",
            ));
        }
        return Ok((Vec::new(), true));
    }
    match cache::finish(records, loaded, repo, cache_paths) {
        Ok(warnings) => Ok((warnings, false)),
        Err(failure) if reused => Err(failure),
        Err(failure) => Ok((
            failure
                .0
                .iter()
                .map(|why| publication_warning(loaded, &why.cause))
                .collect(),
            true,
        )),
    }
}

fn input_changed(why: &std::io::Error) -> bool {
    why.kind() == std::io::ErrorKind::InvalidData
}

fn scan_refusal(why: &std::io::Error) -> String {
    if why.kind() == std::io::ErrorKind::PermissionDenied {
        format!("scan refused: permission denied at {why}")
    } else {
        format!("scan refused: {why}")
    }
}

fn publication_warning(loaded: &Loaded, why: &str) -> Diagnostic {
    let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
    Diagnostic::warning(&fastgate_diag::codes::home::HOME_IO, redactor.apply(why))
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
    cache: &[cache::Note],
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
    let mut text = if json {
        String::new()
    } else if no_work {
        format!("no changed file required {} checks\n", kind.label())
    } else if results.is_empty() {
        String::new()
    } else {
        match worker::report::text(kind, results) {
            Ok(text) => text,
            Err(why) => return comparison(kind, reference, Some(&pick.base), "").diagnostic(*why),
        }
    };
    if !json {
        use std::fmt::Write;
        for note in cache {
            let _ = writeln!(text, "  cache {}: {}", note.target, note.why);
        }
    }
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
        .field("cache", cache)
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
