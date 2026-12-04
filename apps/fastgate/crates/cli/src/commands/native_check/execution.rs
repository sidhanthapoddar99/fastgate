//! Standalone native execution and its optional warm-tool handoff.

use super::{Kind, cache, comparison, load_pick, outcome, pick, probe, settle, worker};
use crate::commands::run::{
    ordinary_cache::checkout_lock,
    warm::{self, mypy},
};
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use clap::ArgMatches;
use fastgate_config::Loaded;
use fastgate_lint::inputs::receipt::FileReceipts;

pub(super) fn execute(
    kind: Kind,
    ctx: &Ctx<'_>,
    m: &ArgMatches,
    reference: &str,
    base: &mut Option<String>,
) -> Result<(Outcome, worker::report::Evidence), Failure> {
    let (loaded, repo, pick) = load_pick(kind, m, reference, base)?;
    let no_work = pick.no_work(&loaded);
    let mut observed = probe::Observation::take(&loaded, &repo, &pick, !no_work)?;
    let binding = observed.binding(&loaded, &pick, reference)?;
    let eligible = cache_access(ctx, m, &loaded, &pick);
    let mut fence = (ctx.run_worker.is_none() && eligible.is_enabled() && !no_work)
        .then(|| checkout_lock(&repo.git_dir, true).ok())
        .flatten();
    let mut access = cache_mode(ctx, kind, &binding, eligible, fence.is_some())?;
    let mut lookup_report = None;
    let mut deferred = false;
    if access == cache::Access::TreeProbe && ctx.run_worker.is_none() && !no_work {
        let result = worker::run(
            ctx,
            reference,
            &loaded,
            &repo,
            &pick,
            &observed,
            &binding,
            access,
            || observed.confirm(m, reference, &loaded, &pick, true),
        )?;
        deferred = observed.defer_warm.replace(false);
        if deferred {
            drop(fence.take());
        } else {
            lookup_report = Some(result);
        }
    }
    let job = (kind == Kind::Typecheck
        && ctx.run_worker.is_none()
        && !no_work
        && lookup_report.is_none())
    .then(|| single_job(&pick, &loaded))
    .flatten();
    let warm_window = job
        .as_ref()
        .filter(|job| {
            job.unit.tool == fastgate_lint::Tool::Mypy
                && !ctx.landing
                && !m.get_flag("no-cache")
                && (loaded.cache_tree() != fastgate_config::global::CacheTree::On || deferred)
                && warm::mode(m) == Some(warm::Mode::Credit)
        })
        .and_then(|_| warm_window(&loaded.root));
    let prepared = job
        .as_ref()
        .filter(|_| warm_window.is_some())
        .map(|job| mypy::Qualified::prepare(&loaded, &repo, job, &pick.files, &binding));
    let (qualified, unavailable) = match prepared {
        Some(Ok(qualified)) => (qualified, None),
        Some(Err(reason)) => (None, Some(reason)),
        None => (None, None),
    };
    let warm_started = std::time::Instant::now();
    if let Some(qualified) = &qualified
        && let Some(pass) = qualified.try_pass()
        && observed.confirm(m, reference, &loaded, &pick, true).is_ok()
        && warm_window
            .as_ref()
            .is_some_and(FileReceipts::legacy_can_reuse)
    {
        return Ok((
            warm_outcome(reference, &loaded, &pick, pass, warm_started.elapsed()),
            Default::default(),
        ));
    }
    if deferred {
        if qualified.is_none() {
            fence = checkout_lock(&repo.git_dir, true).ok();
        }
        access = if qualified.is_some() || fence.is_some() {
            cache::Access::Tree
        } else {
            cache::Access::Disabled
        };
    }
    // Keep the checkout lock until the worker and, when present, its fresh receipt are settled.
    let _fence = fence;
    let mut report = if let Some(report) = lookup_report {
        report
    } else if no_work {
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
            &binding,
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
    let measured = observed.history.get_mut().take();
    let mut receipt = observed.finish()?;
    if ctx.run_worker.is_none() {
        let (warnings, publication_refused) = settle(&mut receipt, &loaded, &repo, &cache_paths)?;
        report = worker::warnings(report, ctx.json, warnings)?;
        if publication_refused {
            // Comparing a warm verdict requires a complete publication proof.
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
        if report.exit_code(ctx.json) == 0
            && let Some(warning) = measured.and_then(super::history::Pending::record)
        {
            report = worker::warnings(report, ctx.json, vec![warning])?;
        }
    }
    Ok((report, receipt))
}

fn single_job<'a>(pick: &'a pick::Pick, loaded: &'a Loaded) -> Option<fastgate_lint::Job<'a>> {
    let jobs = pick.jobs(loaded);
    (jobs.len() == 1).then(|| jobs.into_iter().next()).flatten()
}

fn warm_window(root: &std::path::Path) -> Option<FileReceipts> {
    let receipts = FileReceipts::default();
    receipts.start_scan(root, 1, Default::default).ok()?;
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
        || (pick.kind == Kind::Typecheck && warm::mode(m) == Some(warm::Mode::Verify))
    {
        return cache::Access::Disabled;
    }
    if loaded.cache_tree() == fastgate_config::global::CacheTree::On {
        let may_credit_warm = pick.kind == Kind::Typecheck
            && warm::mode(m) == Some(warm::Mode::Credit)
            && matches!(pick.jobs(loaded).as_slice(), [job] if job.unit.tool == fastgate_lint::Tool::Mypy && matches!(job.scope, fastgate_lint::Scope::Full));
        return if may_credit_warm {
            cache::Access::TreeProbe
        } else {
            cache::Access::Tree
        };
    }
    if pick.kind == Kind::Typecheck && warm::mode(m).is_some() {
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
    binding: &str,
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
    if expected.matches(&[binding.to_owned()]) && expected.target().is_none() {
        return Ok(cache::Access::Disabled);
    }
    if let Some(mode) = eligible.binding()
        && expected.matches(&[binding.to_owned(), mode.to_owned()])
        && expected.target().is_none()
    {
        return Ok(eligible);
    }
    if eligible == cache::Access::TreeProbe
        && cache::Access::Tree
            .binding()
            .is_some_and(|mode| expected.matches(&[binding.to_owned(), mode.to_owned()]))
        && expected.target().is_none()
    {
        return Ok(cache::Access::Tree);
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
    validate: std::time::Duration,
) -> Outcome {
    let target = pass.unit["name"].clone();
    comparison(pick.kind, reference, Some(&pick.base), "")
        .field("root", &loaded.root)
        .field("outcome", "checked")
        .field("summary", pass.summary)
        .field("units", [pass.unit])
        .field("skipped_units", Vec::<String>::new())
        .field("warm_tool", pass.warm_tool)
        .field(
            "cache",
            [serde_json::json!({
                "target": target, "decision": "hit",
                "why": "reused a warm dmypy verdict", "lane": "operational, dmypy",
                "validate_ms": u64::try_from(validate.as_millis()).unwrap_or(u64::MAX),
            })],
        )
        .diagnostics(loaded.warnings.iter().cloned())
}
