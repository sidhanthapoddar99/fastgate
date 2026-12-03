//! Shared selection and supervised execution for native Git-based checks.

mod cache;
mod fifo;
mod gate;
pub(super) mod pick;
mod probe;
mod shadow;
mod tree;
mod worker;

pub(super) use gate::borrowed;

use super::load_args::load_args;
use super::run::{
    ordinary_cache::checkout_lock,
    warm::{self, mypy},
};
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use clap::{Arg, ArgMatches, Command};
use fastgate_config::Loaded;
use fastgate_diag::{Diagnostic, ExitClass, codes::lint as code};
use fastgate_git::Repo;
use fastgate_lint::inputs::receipt::FileReceipts;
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
) -> Result<(Outcome, worker::report::Evidence), Failure> {
    let (loaded, repo, pick) = load_pick(kind, m, reference, base)?;
    let no_work = pick.no_work(&loaded);
    let mut observed = probe::Observation::take(&loaded, &repo, &pick, !no_work)?;
    let seal = observed.seal(&loaded, &pick, reference)?;
    let eligible = cache_access(ctx, m, &loaded, &pick);
    let fence = (ctx.run_worker.is_none() && eligible.is_enabled() && !no_work)
        .then(|| checkout_lock(&repo.git_dir, true).ok())
        .flatten();
    let access = cache_mode(ctx, kind, &seal, eligible, fence.is_some())?;
    let job = if kind == Kind::Typecheck && ctx.run_worker.is_none() && !no_work {
        let jobs = pick.jobs(&loaded);
        if jobs.len() == 1 {
            jobs.into_iter().next()
        } else {
            None
        }
    } else {
        None
    };
    let warm_window = job
        .as_ref()
        .filter(|job| {
            job.unit.tool == fastgate_lint::Tool::Mypy && warm::mode(m) == Some(warm::Mode::Credit)
        })
        .and_then(|_| warm_window(&loaded.root));
    let prepared = job
        .as_ref()
        .filter(|_| warm_window.is_some())
        .map(|job| mypy::Qualified::prepare(&loaded, &repo, job, &pick.files, &seal));
    let (qualified, unavailable) = match prepared {
        Some(Ok(qualified)) => (qualified, None),
        Some(Err(reason)) => (None, Some(reason)),
        None => (None, None),
    };
    if let Some(qualified) = &qualified
        && let Some(pass) = qualified.try_pass()
        && observed.confirm(m, reference, &loaded, &pick, true).is_ok()
        && warm_window
            .as_ref()
            .is_some_and(FileReceipts::legacy_can_reuse)
    {
        return Ok((
            warm_outcome(reference, &loaded, &pick, pass),
            Default::default(),
        ));
    }
    let mut report = if no_work {
        outcome(ctx.json, reference, &loaded, &pick, &[], &[], &[])
            .diagnostics(loaded.warnings.iter().cloned())
    } else {
        worker::run(
            ctx,
            reference,
            &loaded,
            &repo,
            &pick,
            &observed,
            &seal,
            access,
            || observed.confirm(m, reference, &loaded, &pick, true),
        )?
    };
    if report.exit_code(ctx.json) == Exit::Interrupted.code() {
        return Ok((report, Default::default()));
    }
    if ctx.run_worker.is_none() {
        observed.confirm(m, reference, &loaded, &pick, !no_work)?;
    }
    let cache_paths = std::mem::take(&mut observed.cache_paths);
    let mut receipt = observed.finish()?;
    if ctx.run_worker.is_none() {
        let (warnings, has_fifo) = settle(&mut receipt, &loaded, &repo, &cache_paths)?;
        report = worker::warnings(report, ctx.json, warnings)?;
        if has_fifo {
            // This verdict is fresh. The warm lane cannot prove its own FIFO use.
            return Ok((report, receipt));
        }
        if let Some(qualified) = qualified {
            qualified.compare(&receipt.live, &mut report);
        } else if let Some((why, job)) = unavailable.zip(job.as_ref()) {
            mypy::unavailable(&mut report, &job.unit.name, why);
        } else if let Some(job) = job.as_ref()
            && warm::mode(m) == Some(warm::Mode::Verify)
        {
            mypy::report(&loaded, &repo, job, &pick.files, &mut report);
        }
    }
    Ok((report, receipt))
}

fn settle(
    receipt: &mut worker::report::Evidence,
    loaded: &Loaded,
    repo: &Repo,
    cache_paths: &std::collections::BTreeMap<String, fastgate_lint::run::CacheWatch>,
) -> Result<(Vec<Diagnostic>, bool), Failure> {
    let has_fifo = receipt.live.publication_has_fifo().map_err(|why| {
        probe::drift(format!(
            "the native inputs could not be verified at publication. {why}"
        ))
    })?;
    if receipt.fifo == fifo::FifoProof::Opened {
        return Err(probe::drift("a native checker opened a FIFO"));
    }
    let records = std::mem::take(&mut receipt.cache);
    if has_fifo {
        if records
            .iter()
            .any(|record| matches!(record, cache::Pending::Hit(_)))
        {
            return Err(probe::drift(
                "a FIFO was found after legacy reuse chose a verdict",
            ));
        }
        return Ok((Vec::new(), true));
    }
    Ok((cache::finish(records, loaded, repo, cache_paths)?, false))
}

fn warm_window(root: &std::path::Path) -> Option<FileReceipts> {
    let receipts = FileReceipts::default();
    receipts.start_scan(root, 1).ok()?;
    receipts.legacy_can_reuse().then_some(receipts)
}

fn cache_access(
    ctx: &Ctx<'_>,
    m: &ArgMatches,
    loaded: &Loaded,
    pick: &pick::Pick,
) -> cache::Access {
    if ctx.landing
        || m.get_flag("no-cache")
        || (pick.kind == Kind::Typecheck && warm::mode(m).is_some())
    {
        return cache::Access::Disabled;
    }
    if loaded.cache_tree() == fastgate_config::global::CacheTree::Shadow {
        cache::Access::Shadow
    } else if pick
        .units
        .iter()
        .any(|unit| cache::declared(loaded, &unit.name))
    {
        cache::Access::Ordinary
    } else {
        cache::Access::Disabled
    }
}

fn cache_mode(
    ctx: &Ctx<'_>,
    kind: Kind,
    seal: &str,
    eligible: cache::Access,
    locked: bool,
) -> Result<cache::Access, Failure> {
    let Some(expected) = &ctx.run_worker else {
        return Ok(if locked {
            eligible
        } else {
            cache::Access::Disabled
        });
    };
    if expected.matches(&[seal.to_owned()]) && expected.target().is_none() {
        return Ok(cache::Access::Disabled);
    }
    if let Some(binding) = eligible.binding()
        && expected.matches(&[seal.to_owned(), binding.to_owned()])
        && expected.target().is_none()
    {
        return Ok(eligible);
    }
    Err(probe::drift(format!(
        "the {} plan or its input baseline changed while it waited for a lease",
        kind.name()
    )))
}

fn warm_outcome(
    reference: &str,
    loaded: &Loaded,
    pick: &pick::Pick,
    pass: mypy::WarmPass,
) -> Outcome {
    comparison(pick.kind, reference, Some(&pick.base), "")
        .field("root", &loaded.root)
        .field("outcome", "checked")
        .field("summary", pass.summary)
        .field("units", [pass.unit])
        .field("skipped_units", Vec::<String>::new())
        .field("warm_tool", pass.warm_tool)
        .diagnostics(loaded.warnings.iter().cloned())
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
