//! Looking a target's verified pass up before anything of it starts, its steps included.

use super::{Request, ReusedPass, TargetReport, environment, target};
use crate::language::Languages;
use crate::verdict::TargetStatus;
use crate::verdict_cache;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_workspace::config::{Config, JobId, Run, RunKind};
use std::collections::BTreeMap;
use std::path::Path;

/// The passes that some targets of the run reuse, by target, each with its skipped cases.
pub(super) type Passes = BTreeMap<String, verdict_cache::Reused>;

/// The verified passes that `targets` reuse. `above` are the steps that the `parts` target running
/// them needs. One that cannot be keyed keeps the reason in its note and runs fresh.
pub(super) fn look_up<'t>(
    req: &Request<'_>,
    targets: impl IntoIterator<Item = target::In<'t>>,
    above: &[String],
    cache: Option<&mut verdict_cache::Run<'_>>,
    done: &mut super::steps::Done,
) -> Passes {
    let Some(cache) = cache else {
        return Passes::new();
    };
    if !cache.auditing() {
        return look_up_eligible(req, targets, above, cache, done);
    }
    // Remember the whole selection before any refusal, including a project's own driver.
    let mut leaves = Vec::new();
    let targets = targets.into_iter().inspect(|t| leaves.push(t.name));
    let passes = look_up_eligible(req, targets, above, cache, done);
    cache.plan_unkeyed(leaves);
    passes
}

fn look_up_eligible<'t>(
    req: &Request<'_>,
    targets: impl IntoIterator<Item = target::In<'t>>,
    above: &[String],
    cache: &mut verdict_cache::Run<'_>,
    done: &mut super::steps::Done,
) -> Passes {
    if req.prepared.is_some_and(|job| job.failed.is_some()) {
        return Passes::new();
    }
    let mut asked = Vec::new();
    let mut consumer = None;
    let prepared = req.prepared.is_some_and(|job| job.failed.is_none());
    for t in targets {
        if !may_reuse(t.name, t.run, cache) {
            continue;
        }
        if prepared {
            // A prepared job is one whole target or one part.
            consumer = Some(t.name);
        }
        match whole_environment(
            req.config,
            req.languages,
            req.root,
            (t.name, t.run),
            t.environment(req),
        ) {
            Ok(env) => asked.push((t.name.to_owned(), env)),
            Err(why) => cache.refuse(t.name, format!("{why}, so no key can hold it")),
        }
    }
    if let (Some(name), Some(job)) = (consumer, req.prepared) {
        cache.expect_preparation(name, &job.seal);
    }
    let mut decision = cache.look_up(asked, above);
    if let (Some(name), Some(job)) = (consumer, req.prepared) {
        match cache.verify_preparation(name, decision.snapshots.get(name), &job.seal) {
            Ok(true) => cache.rest_on_prepared(name, &job.seal),
            Ok(false) => _ = decision.reused.remove(name),
            Err(_) => {
                decision.reused.remove(name);
                let first = job.passed.first().map_or(name, String::as_str);
                done.unverified(cache.blocked_preparation(name, first, &job.seal));
            }
        }
    }
    decision.reused
}

/// The target or part `name` with the environment that keys its pass, when it may reuse one.
pub(super) fn keyed(
    req: &Request<'_>,
    (index, name): (usize, &str),
    (share, slice): (&dyn crate::machine::Share, Option<&super::RunUnit>),
    cache: &verdict_cache::Run<'_>,
) -> Option<(String, BTreeMap<String, String>)> {
    let run = req.config.runs.get(name)?;
    let t = target::In {
        name,
        run,
        index,
        share,
        slice,
        dir: req.dir,
        filter: req.filter,
        part: None,
        compiler: super::BuilderCompiler::Skip,
    };
    if !may_reuse(name, run, cache) {
        return None;
    }
    let configured = t.environment(req);
    let env = keyed_environment(req.config, req.languages, req.root, (name, run), configured)?;
    Some((name.to_owned(), env))
}

/// Each target or part of the run that may reuse a pass and whose steps have all run, now that
/// `step` has, when one of them does not say what it reads. All steps of a process run before the
/// first target that needs them, because every such target needs the same ones.
pub(super) fn behind(
    req: &Request<'_>,
    (step, done): (&str, &super::steps::Done),
    place: (&dyn crate::machine::Share, Option<&super::RunUnit>),
    cache: &verdict_cache::Run<'_>,
) -> Vec<verdict_cache::Asked> {
    let passed = |name: &String| done.reports.iter().any(|s| s.passed && s.name == *name);
    needing(req, step, place, cache, |leaf, steps, above| {
        let run = &req.config.runs[leaf.run_name()];
        steps.iter().all(passed) && verdict_cache::unsaid(req.config, above, run)
    })
}

/// Each target or part of the run that needs `step` and may reuse a pass, but whose own turn has
/// not come. The parts of one target are looked at together before the step, and one of them builds
/// for the others, so a Rust part counts though this process looked at it.
pub(super) fn waiting(
    req: &Request<'_>,
    step: &str,
    place: (&dyn crate::machine::Share, Option<&super::RunUnit>),
    cache: &verdict_cache::Run<'_>,
) -> Vec<verdict_cache::Asked> {
    needing(req, step, place, cache, |leaf, _, _| {
        let name = leaf.run_name();
        let part = matches!(leaf, JobId::Part { .. });
        cache.waits(name) || part && matches!(req.config.runs[name].kind, RunKind::Rust(_))
    })
}

/// Each target or part of the run that needs `step`, may reuse a pass and that `keep` keeps. It
/// gets the name, every step the target needs, and those of the `parts` target above it.
fn needing(
    req: &Request<'_>,
    step: &str,
    place: (&dyn crate::machine::Share, Option<&super::RunUnit>),
    cache: &verdict_cache::Run<'_>,
    keep: impl Fn(&JobId, &[String], &[String]) -> bool,
) -> Vec<verdict_cache::Asked> {
    let mut asked = Vec::new();
    for (index, name) in req.targets.iter().enumerate() {
        for leaf in req.config.graph.leaves(name).unwrap_or_default() {
            let name = leaf.id.run_name();
            let above = match &leaf.id {
                JobId::Part { parent, .. } => &req.config.runs[parent].needs[..],
                JobId::Target(_) => &[],
            };
            if req.part.is_none_or(|part| part == name)
                && leaf.prepares.iter().any(|needed| needed == step)
                && keep(&leaf.id, &leaf.prepares, above)
                && let Some((name, env)) = keyed(req, (index, name), place, cache)
            {
                asked.push((name, env, above.to_vec()));
            }
        }
    }
    asked
}

/// Whether the target `name` may reuse a verified pass, of all its cases or of those that the run
/// keeps to.
pub fn may_reuse(name: &str, run: &Run, cache: &verdict_cache::Run<'_>) -> bool {
    !matches!(run.kind, RunKind::Parts(_)) && cache.permits(name)
}

/// The environment the whole target `name`, which is `run`, runs with, as its pass is keyed, with
/// `configured` the lease's variables and the target's own. `None` when it cannot be keyed, so
/// the target reuses nothing.
pub fn keyed_environment(
    config: &Config,
    languages: &Languages<'_>,
    root: &Path,
    (name, run): (&str, &Run),
    configured: BTreeMap<String, String>,
) -> Option<BTreeMap<String, String>> {
    whole_environment(config, languages, root, (name, run), configured).ok()
}

fn whole_environment(
    config: &Config,
    languages: &Languages<'_>,
    root: &Path,
    (name, run): (&str, &Run),
    configured: BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut env = if config.strict_env {
        environment::strict(config, languages, root, &run.env, configured)
            .map_err(|fault| fault.cause)?
    } else {
        environment::kept(root, configured, &run.env, &config.pass_env)?
    };
    if connections_unseen(config, name, run) {
        env.retain(|name, value| !fastgate_base::env::leads_to_database(name, value));
    }
    Ok(env)
}

/// Whether no process of the target `name`, which is `run`, can see a variable that leads to a
/// database: every launch of a command or per-file target with a database is bound to its copy,
/// which takes such variables away, and no step runs before it, its own or one of a `parts` target
/// above it. A build tool or a step may read them, so other targets keep them in their key.
fn connections_unseen(config: &Config, name: &str, run: &Run) -> bool {
    run.database.is_some()
        && matches!(run.kind, RunKind::Command { .. } | RunKind::PerFile(_))
        && !config.graph.a_step_runs_before(name)
}

/// The report of `name`, which reuses a verified pass, after its log in `dir` names the run the
/// pass came from. `None` when the log cannot be written, so the target runs fresh instead.
pub fn reused_report(
    dir: &Folder,
    name: &str,
    reused: ReusedPass,
    skipped: usize,
) -> Option<TargetReport> {
    let log = format!("{name}.log");
    dir.replace(
        &log,
        format!("Reused pass from run {}\n", reused.origin).as_bytes(),
    )
    .ok()?;
    let path = dir.path().join(log);
    let chosen = reused.chosen.as_ref();
    Some(TargetReport {
        unmatched: chosen.map_or_else(Vec::new, |chosen| chosen.unmatched.clone()),
        reused: Some(reused),
        skipped,
        ..TargetReport::unmeasured(name, TargetStatus::Passed, path, "reused verdict")
    })
}
